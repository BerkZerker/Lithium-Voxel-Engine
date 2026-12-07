//! The client (networking.md §3, §6-§11): connects, answers the
//! handshake, loads the join snapshot, feeds the server's commands to its
//! session (a replay that may not pass the server's frontier), does the
//! checkpoints (settle, repairs, hash comparison), sends the player's
//! requests and keeps the local player's prediction.
//!
//! How the game around it drives it, each frame:
//!
//! 1. [`Client::poll`]: take in messages; with the world home, feed the
//!    commands and do the checkpoints the world has reached; this sets
//!    `Session::step_limit`;
//! 2. the game's steps (`Session::update`), then [`Client::catch_up`]
//!    if the world fell behind; [`Client::poll`] again is harmless;
//! 3. requests and inputs ([`Client::request`], [`Client::send_input`]),
//!    then [`Client::flush`].

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Instant;

use glam::IVec3;
use lithium_core::{ClientId, Command, CommandKind, World};
use lithium_entity::{EntityId, PlayerInput};
use renet::RenetClient;

use crate::digest::ClientHashes;
use crate::host::NetPeer;
use crate::predict::Predictor;
use crate::predict_edits::EditPredictor;
use crate::protocol::{ClientMsg, PROTOCOL_VERSION, ServerMsg};
use crate::transport::{ClientLink, LocalNet, RELIABLE};

mod checkpoints;
mod requests;

/// The client's settings (networking.md §20: provisional defaults).
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The player's name.
    pub name: String,
    /// Steps of jitter buffer beyond the round trip.
    pub jitter_steps: u64,
    /// Look-only input changes sent per second at most.
    pub look_rate_hz: f64,
    /// Most steps one catch-up runs.
    pub catch_up_steps: u32,
    /// Steps behind the wanted lag before catching up.
    pub catch_up_after: u64,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            name: "player".into(),
            jitter_steps: 2,
            look_rate_hz: 20.0,
            catch_up_steps: 120,
            catch_up_after: 12,
        }
    }
}

/// Where the client is.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientState {
    /// Waiting for the transport and the server's `Info`.
    Connecting,
    /// `Hello` sent, waiting for the answer.
    Handshaking,
    /// Receiving the join snapshot.
    Loading {
        /// Bytes received.
        have: usize,
        /// Bytes in all.
        length: usize,
    },
    /// In the stream.
    Playing,
    /// Disconnected, with why.
    Closed(String),
}

/// What happened, for the game's messages.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientEvent {
    /// The snapshot loaded: playing.
    Joined,
    /// The server refused the handshake (why).
    Rejected(String),
    /// The server refused request `seq` (why).
    Refused(u32, String),
    /// This client's cut, sent with the object serial `asked`, came back
    /// under the server's own serial (networking.md §7 item 2):
    /// `Some((serial, step))` applies at `step`, `None` was refused.
    Cut {
        asked: u64,
        applied: Option<(u64, u64)>,
    },
    /// The connection ended (why).
    Disconnected(String),
}

/// What waits in the stream for the world to reach it.
#[derive(Debug)]
enum Item {
    Commands(Vec<(u64, Command)>),
    Checkpoint {
        step: u64,
        settle: bool,
        hashes: Vec<(IVec3, u64)>,
        repairs: Vec<(IVec3, Option<Vec<u8>>)>,
    },
}

/// Counters for the overlay and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientStats {
    /// Checkpoints done.
    pub checkpoints: u64,
    /// Chunks asked for.
    pub repairs_requested: u64,
    /// Chunks installed.
    pub repairs_installed: u64,
    /// Requests refused.
    pub refused: u64,
}

/// The client (see the module docs).
pub struct Client {
    config: ClientConfig,
    renet: RenetClient,
    link: ClientLink,
    state: ClientState,
    me: ClientId,
    player: Option<EntityId>,
    snapshot: Vec<u8>,
    snapshot_step: u64,
    frontier: u64,
    items: VecDeque<Item>,
    hashes: Option<ClientHashes>,
    seq: u32,
    /// The cuts sent and not answered yet: their requests' sequence
    /// numbers and the serials they asked for.
    cuts: Vec<(u32, u64)>,
    /// The local player's prediction.
    pub predictor: Predictor,
    /// The client's predicted edits: retract them before [`Client::poll`]
    /// and the steps, reapply them after.
    pub edits: EditPredictor,
    events: Vec<ClientEvent>,
    last: Instant,
    /// The last input sent and when its look was.
    last_input: Option<(PlayerInput, Instant)>,
    stats: ClientStats,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("state", &self.state)
            .field("me", &self.me)
            .field("frontier", &self.frontier)
            .finish_non_exhaustive()
    }
}

impl Client {
    fn with_link(link: ClientLink, renet: RenetClient, config: ClientConfig) -> Self {
        Self {
            config,
            renet,
            link,
            state: ClientState::Connecting,
            me: ClientId(0),
            player: None,
            snapshot: Vec::new(),
            snapshot_step: 0,
            frontier: 0,
            items: VecDeque::new(),
            hashes: None,
            seq: 0,
            cuts: Vec::new(),
            predictor: Predictor::default(),
            edits: EditPredictor::default(),
            events: Vec::new(),
            last: Instant::now(),
            last_input: None,
            stats: ClientStats::default(),
        }
    }

    /// Connect to the server at `addr` over UDP.
    pub fn connect(addr: SocketAddr, config: ClientConfig) -> Result<Self, crate::NetError> {
        let (link, renet) = ClientLink::udp(addr)?;
        Ok(Self::with_link(link, renet, config))
    }

    /// Connect to the server of the in-memory network `net` (tests).
    /// Connect with an invite (secure): its text as the host wrote it.
    pub fn connect_invite(invite: &str, config: ClientConfig) -> Result<Self, crate::NetError> {
        let token = crate::invite::read_invite(invite)
            .map_err(|e| crate::NetError::Setup(e.to_string()))?;
        let (link, renet) = ClientLink::udp_invite(token)?;
        Ok(Self::with_link(link, renet, config))
    }

    pub fn local(net: &LocalNet, config: ClientConfig) -> Self {
        let (link, renet) = ClientLink::local(net);
        Self::with_link(link, renet, config)
    }

    /// Where the client is.
    pub fn state(&self) -> &ClientState {
        &self.state
    }

    /// Whether it is in the stream.
    pub fn is_playing(&self) -> bool {
        self.state == ClientState::Playing
    }

    /// This client's id in the stream's `origin` fields.
    pub fn me(&self) -> ClientId {
        self.me
    }

    /// The local player's entity.
    pub fn player(&self) -> Option<EntityId> {
        self.player
    }

    /// The server's frontier: steps below it may run.
    pub fn frontier(&self) -> u64 {
        self.frontier
    }

    /// Counters.
    pub fn stats(&self) -> ClientStats {
        self.stats
    }

    /// Chunks the server changed that this world does not hold yet.
    pub fn stale_chunks(&self) -> usize {
        self.hashes.as_ref().map_or(0, ClientHashes::stale)
    }

    /// What happened since the last call.
    pub fn take_events(&mut self) -> Vec<ClientEvent> {
        std::mem::take(&mut self.events)
    }

    /// The round trip in steps (at least 1).
    pub fn rtt_steps(&self) -> u64 {
        let rtt = self.renet.rtt().max(0.0);
        ((rtt * lithium_core::clock::STEPS_PER_SECOND as f64).ceil() as u64).max(1)
    }

    /// The step the local player's prediction runs to
    /// (networking-math §3): the server's frontier plus a round trip.
    pub fn prediction_target(&self) -> u64 {
        self.frontier + self.rtt_steps() + 1
    }

    fn close(&mut self, why: String) {
        if !matches!(self.state, ClientState::Closed(_)) {
            log::info!("net: disconnected: {why}");
            self.events.push(ClientEvent::Disconnected(why.clone()));
            self.state = ClientState::Closed(why);
        }
    }

    fn send(&mut self, m: &ClientMsg) {
        self.renet.send_message(RELIABLE, m.encode());
    }

    /// Take in the server's messages and, with the world home, feed the
    /// commands and do the checkpoints the world reached (module docs).
    /// `peer`'s world must be home.
    pub fn poll(&mut self, peer: &mut dyn NetPeer) {
        let now = Instant::now();
        let dt = now - self.last;
        self.last = now;
        self.link.receive(dt, &mut self.renet);
        if self.renet.is_disconnected() {
            let why = self
                .renet
                .disconnect_reason()
                .map_or_else(|| "connection closed".to_string(), |r| r.to_string());
            self.close(why);
            return;
        }
        while let Some(bytes) = self.renet.receive_message(RELIABLE) {
            match ServerMsg::decode(&bytes) {
                Ok(m) => self.message(m, peer),
                Err(e) => {
                    self.close(format!("the server sent a {e}"));
                    self.renet.disconnect();
                    return;
                }
            }
            if matches!(self.state, ClientState::Closed(_)) {
                return;
            }
        }
        if self.is_playing() {
            self.process(peer);
        }
    }

    fn message(&mut self, m: ServerMsg, peer: &mut dyn NetPeer) {
        match m {
            ServerMsg::Info {
                protocol,
                seed,
                name,
            } => {
                log::info!("net: server {name:?}, protocol {protocol}, seed {seed}");
                match peer.identity_for(seed) {
                    Ok(identity) => {
                        let hello = ClientMsg::Hello {
                            protocol: PROTOCOL_VERSION,
                            identity,
                            name: self.config.name.clone(),
                        };
                        self.send(&hello);
                        self.state = ClientState::Handshaking;
                    }
                    Err(e) => {
                        self.close(format!("cannot make the server's world: {e}"));
                        self.renet.disconnect();
                    }
                }
            }
            ServerMsg::Reject { reason } => {
                self.events.push(ClientEvent::Rejected(reason.clone()));
                self.close(format!("refused: {reason}"));
                self.renet.disconnect();
            }
            ServerMsg::Welcome {
                client,
                player,
                step,
                length,
            } => {
                self.me = client;
                self.player = (player != crate::protocol::NO_PLAYER).then_some(EntityId(player));
                self.snapshot = Vec::with_capacity(length as usize);
                self.snapshot_step = step;
                self.state = ClientState::Loading {
                    have: 0,
                    length: length as usize,
                };
                if length == 0 {
                    self.load(peer);
                }
            }
            ServerMsg::SnapshotPart { offset, bytes } => {
                let ClientState::Loading { length, .. } = self.state else {
                    return;
                };
                if offset as usize != self.snapshot.len() {
                    self.close("snapshot parts out of order".into());
                    return;
                }
                self.snapshot.extend_from_slice(&bytes);
                self.state = ClientState::Loading {
                    have: self.snapshot.len(),
                    length,
                };
                if self.snapshot.len() >= length {
                    self.load(peer);
                }
            }
            ServerMsg::Commands(entries) => {
                for (step, c) in &entries {
                    if c.origin == self.me && self.me != ClientId::LOCAL {
                        self.predictor.acked(c.seq, *step);
                        self.edits.acked(c.seq, *step);
                        if let CommandKind::Cut(cut) = &c.kind {
                            self.answer_cut(c.seq, Some((cut.serial, *step)));
                        }
                    }
                }
                self.items.push_back(Item::Commands(entries));
            }
            ServerMsg::Frontier(f) => self.frontier = self.frontier.max(f),
            ServerMsg::Checkpoint {
                step,
                settle,
                hashes,
                repairs,
            } => self.items.push_back(Item::Checkpoint {
                step,
                settle,
                hashes,
                repairs,
            }),
            ServerMsg::Refused { seq, reason } => {
                log::debug!("net: request {seq} refused: {reason}");
                self.stats.refused += 1;
                self.predictor.refused(seq);
                self.edits.refused(seq);
                self.events.push(ClientEvent::Refused(seq, reason));
                self.answer_cut(seq, None);
            }
        }
    }

    /// The snapshot is complete: load it.
    fn load(&mut self, peer: &mut dyn NetPeer) {
        let bytes = std::mem::take(&mut self.snapshot);
        // The world is replaced: no prediction is on it any more.
        self.edits.clear();
        self.cuts.clear();
        match peer.load_snapshot(&bytes) {
            Ok(()) => {
                let (world, _) = peer.parts();
                if world.clock.step != self.snapshot_step {
                    log::warn!(
                        "net: snapshot loaded at step {}, expected {}",
                        world.clock.step,
                        self.snapshot_step
                    );
                }
                self.hashes = Some(ClientHashes::from_snapshot(world));
                self.frontier = self.frontier.max(self.snapshot_step);
                self.state = ClientState::Playing;
                self.events.push(ClientEvent::Joined);
                log::info!(
                    "net: joined at step {} ({} bytes)",
                    self.snapshot_step,
                    bytes.len()
                );
            }
            Err(e) => {
                self.close(format!("loading the server's world: {e}"));
                self.renet.disconnect();
            }
        }
    }

    /// Steps to run now to catch up when the world fell more than the
    /// wanted lag behind the frontier (networking-math §3); within the
    /// session's step limit. The caller runs them (`Session::advance`).
    pub fn catch_up(&self, world: &World, limit: Option<u64>) -> u32 {
        if !self.is_playing() {
            return 0;
        }
        let want = self.rtt_steps() + self.config.jitter_steps;
        let behind = self.frontier.saturating_sub(world.clock.step);
        if behind <= want + self.config.catch_up_after {
            return 0;
        }
        let to = (self.frontier - want).min(limit.unwrap_or(u64::MAX));
        (to.saturating_sub(world.clock.step)).min(self.config.catch_up_steps as u64) as u32
    }

    /// Send what was queued.
    pub fn flush(&mut self) {
        self.link.send(&mut self.renet);
    }

    /// Leave the server.
    pub fn disconnect(&mut self) {
        self.link.close(&mut self.renet);
        self.close("left".into());
    }
}
