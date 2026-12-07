//! The server (networking.md §3, §6-§8, §11): one code path for a listen
//! server (the app hosting) and a dedicated server (`lithium-server`). It
//! owns the transport and the clients, checks handshakes, applies client
//! requests through the command path ([`requests`]), broadcasts the
//! world's command log, and at each checkpoint corrects the players,
//! answers repairs, reports chunk hashes and sends join snapshots.
//!
//! How the game around it drives it, each frame or step, with the world
//! home:
//!
//! 1. [`Server::poll`]: take in messages, apply the clients' requests at
//!    the world's current step;
//! 2. the game's own commands and steps, with `Session::step_limit` set
//!    to [`Server::step_limit`];
//! 3. when [`Server::at_checkpoint`] and the game can run the step now:
//!    [`Server::capture`], then run that step at once (nothing else may be
//!    stamped with it);
//! 4. [`Server::send`]: broadcast the log and the frontier, send packets.

mod requests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use lithium_core::{ClientId, EditHistory, World};
use lithium_entity::{EntityId, EntitySystem, Transform};
use renet::{RenetServer, ServerEvent};

use crate::digest::ServerHashes;
use crate::host::NetHost;
use crate::identity::NetIdentity;
use crate::policy::{CommandPolicy, DefaultPolicy};
use crate::protocol::{ClientMsg, PROTOCOL_VERSION, Request, ServerMsg};
use crate::transport::{RELIABLE, ServerLink, connection_config};
use lithium_core::object::carry::CarrySettings;

/// The server's settings (networking.md §20: provisional defaults).
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The name clients see.
    pub name: String,
    /// Steps between checkpoints (a multiple of the tick period).
    pub checkpoint_steps: u64,
    /// Steps between player corrections (a multiple of
    /// `checkpoint_steps`; 0: none).
    pub correction_steps: u64,
    /// Undo history per client, bytes.
    pub history_bytes: usize,
    /// Requests a second a client may send on average.
    pub requests_per_s: f64,
    /// Requests a client may send at once.
    pub request_burst: f64,
    /// Bytes per join snapshot part.
    pub part_bytes: usize,
    /// Bytes queued for one client (a join's snapshot and tail) past
    /// which it is disconnected.
    pub max_backlog: usize,
    /// Repairs answered per client per checkpoint.
    pub repairs_per_checkpoint: usize,
    /// The pack's `[carry]` (`tools.toml`): what a client's player may
    /// carry and throw. The handshake pins the pack, so clients check the
    /// same numbers.
    pub carry: CarrySettings,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            name: "Lithium".into(),
            checkpoint_steps: crate::CHECKPOINT_STEPS,
            correction_steps: crate::CHECKPOINT_STEPS,
            history_bytes: 16 << 20,
            requests_per_s: 60.0,
            request_burst: 120.0,
            part_bytes: 64 << 10,
            max_backlog: 64 << 20,
            repairs_per_checkpoint: crate::protocol::MAX_REPAIR_REQUEST,
            carry: CarrySettings::default(),
        }
    }
}

/// Where a client is in its life.
#[derive(Debug)]
enum Phase {
    /// Connected; `Info` sent, waiting for `Hello`.
    Hello,
    /// Handshake passed; waiting for the next checkpoint's snapshot.
    Waiting,
    /// The snapshot is going out (in the outbox, behind which everything
    /// else waits).
    Joining,
    /// Receiving the stream.
    Playing,
    /// Refused: the reason is on its way; disconnected at this time if
    /// the client has not left by then.
    Closing(Instant),
}

/// One connected client.
#[derive(Debug)]
struct Slot {
    id: ClientId,
    name: String,
    phase: Phase,
    player: Option<EntityId>,
    history: EditHistory,
    tokens: f64,
    requests: VecDeque<(u32, Request)>,
    /// Messages waiting for room in the channel, in order.
    outbox: VecDeque<Vec<u8>>,
    outbox_bytes: usize,
    repairs: BTreeSet<(i32, i32, i32)>,
}

/// What happened to clients, for the game's messages.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEventKind {
    /// A client joined (its name).
    Joined(ClientId, String),
    /// A client left (its name, why).
    Left(ClientId, String, String),
    /// A client was refused (why).
    Rejected(String),
}

/// The server (see the module docs).
pub struct Server {
    config: ServerConfig,
    renet: RenetServer,
    link: ServerLink,
    policy: Box<dyn CommandPolicy>,
    slots: BTreeMap<u64, Slot>,
    next_id: u16,
    hashes: ServerHashes,
    last: Instant,
    started: bool,
    captured: Option<u64>,
    events: Vec<ServerEventKind>,
    /// The last frontier sent.
    frontier: u64,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("link", &self.link)
            .field("clients", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl Server {
    /// A server on `link` with the engine's [`DefaultPolicy`].
    pub fn new(link: ServerLink, config: ServerConfig) -> Self {
        Self::with_policy(link, config, Box::new(DefaultPolicy::default()))
    }

    /// A server on `link` whose clients' requests `policy` decides.
    pub fn with_policy(
        link: ServerLink,
        config: ServerConfig,
        policy: Box<dyn CommandPolicy>,
    ) -> Self {
        Self {
            config,
            renet: RenetServer::new(connection_config()),
            link,
            policy,
            slots: BTreeMap::new(),
            next_id: 1,
            hashes: ServerHashes::default(),
            last: Instant::now(),
            started: false,
            captured: None,
            events: Vec::new(),
            frontier: 0,
        }
    }

    /// The UDP address it listens on, if any.
    pub fn local_addr(&self) -> Option<std::net::SocketAddr> {
        self.link.local_addr()
    }

    /// The settings.
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Connected clients with their names and round trips (seconds).
    pub fn clients(&self) -> Vec<(ClientId, String, f64)> {
        self.slots
            .iter()
            .map(|(&r, s)| (s.id, s.name.clone(), self.renet.rtt(r)))
            .collect()
    }

    /// Clients playing (past their join).
    pub fn playing(&self) -> usize {
        self.slots
            .values()
            .filter(|s| matches!(s.phase, Phase::Playing))
            .count()
    }

    /// What happened to clients since the last call.
    pub fn take_events(&mut self) -> Vec<ServerEventKind> {
        std::mem::take(&mut self.events)
    }

    /// Start recording the world's log for the stream and its chunk
    /// changes for the checkpoints (once, at the first poll). Commands
    /// applied before it are part of the world every snapshot carries.
    fn start(&mut self, world: &mut World) {
        if self.started {
            return;
        }
        self.started = true;
        world.log.take();
        world.log.start();
        ServerHashes::start(world);
    }

    /// The next checkpoint not captured yet, at or after the world's
    /// step.
    pub fn next_checkpoint(&self, world: &World) -> u64 {
        let s = world.clock.step;
        let k = self.config.checkpoint_steps.max(1);
        if s.is_multiple_of(k) && self.captured != Some(s) {
            s
        } else {
            (s / k + 1) * k
        }
    }

    /// The first step the game's session may not start
    /// (`Session::step_limit`): the next checkpoint.
    pub fn step_limit(&self, world: &World) -> Option<u64> {
        Some(self.next_checkpoint(world))
    }

    /// Whether the world stands at a checkpoint not captured yet.
    pub fn at_checkpoint(&self, world: &World) -> bool {
        self.next_checkpoint(world) == world.clock.step
    }

    /// Take in what the clients sent and apply their requests at the
    /// world's current step (the world must be home).
    pub fn poll(&mut self, host: &mut dyn NetHost) {
        let now = Instant::now();
        let dt = now - self.last;
        self.last = now;
        let dt_s = dt.as_secs_f64().min(1.0);
        self.link.receive(dt, &mut self.renet);
        let identity = host.identity();
        let seed = host.seed();
        {
            let (world, _) = host.parts();
            self.start(world);
        }
        while let Some(e) = self.renet.get_event() {
            match e {
                ServerEvent::ClientConnected { client_id } => self.connected(client_id, seed),
                ServerEvent::ClientDisconnected { client_id, reason } => {
                    self.disconnected(host, client_id, &reason.to_string());
                }
            }
        }
        let closing: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.phase, Phase::Closing(t) if t <= now))
            .map(|(&r, _)| r)
            .collect();
        for r in closing {
            self.drop_client(r, "handshake refused");
        }
        let ids: Vec<u64> = self.slots.keys().copied().collect();
        for r in ids {
            while let Some(bytes) = self.renet.receive_message(r, RELIABLE) {
                match ClientMsg::decode(&bytes) {
                    Ok(m) => self.message(r, m, &identity),
                    Err(e) => {
                        log::warn!("net: client {r}: {e}");
                        self.drop_client(r, &format!("sent a {e}"));
                    }
                }
            }
        }
        let (world, session) = host.parts();
        self.apply_requests(world, session, dt_s);
    }

    fn connected(&mut self, r: u64, seed: u64) {
        let id = ClientId(self.next_id);
        self.next_id = self.next_id.wrapping_add(1).max(1);
        log::info!("net: client {r} connected as {}", id.0);
        self.slots.insert(
            r,
            Slot {
                id,
                name: String::new(),
                phase: Phase::Hello,
                player: None,
                history: EditHistory::new(self.config.history_bytes),
                tokens: self.config.request_burst,
                requests: VecDeque::new(),
                outbox: VecDeque::new(),
                outbox_bytes: 0,
                repairs: BTreeSet::new(),
            },
        );
        let info = ServerMsg::Info {
            protocol: PROTOCOL_VERSION,
            seed,
            name: self.config.name.clone(),
        };
        self.push(r, info.encode());
    }

    fn disconnected(&mut self, host: &mut dyn NetHost, r: u64, why: &str) {
        let Some(slot) = self.slots.remove(&r) else {
            return;
        };
        log::info!("net: {} ({}) left: {why}", slot.name, slot.id.0);
        if let Some(p) = slot.player {
            let (world, session) = host.parts();
            if let Some(sys) = session.entities_as_mut::<EntitySystem>()
                && let Err(e) = sys.despawn(world, p)
            {
                log::warn!("net: removing {}'s player: {e}", slot.name);
            }
        }
        if !matches!(slot.phase, Phase::Hello | Phase::Closing(_)) {
            self.events
                .push(ServerEventKind::Left(slot.id, slot.name, why.into()));
        }
    }

    /// Disconnect client `r` with `reason`.
    fn drop_client(&mut self, r: u64, reason: &str) {
        log::info!("net: disconnecting client {r}: {reason}");
        self.renet.disconnect(r);
    }

    fn message(&mut self, r: u64, m: ClientMsg, identity: &NetIdentity) {
        let Some(slot) = self.slots.get_mut(&r) else {
            return;
        };
        match (m, &slot.phase) {
            (
                ClientMsg::Hello {
                    protocol,
                    identity: theirs,
                    name,
                },
                Phase::Hello,
            ) => {
                let why = if protocol != PROTOCOL_VERSION {
                    Some(format!(
                        "protocol {protocol}, the server speaks {PROTOCOL_VERSION}"
                    ))
                } else {
                    theirs.mismatch(identity)
                };
                slot.name = name.chars().take(32).collect();
                match why {
                    Some(reason) => {
                        log::info!("net: refusing {}: {reason}", slot.name);
                        self.events.push(ServerEventKind::Rejected(reason.clone()));
                        slot.phase = Phase::Closing(Instant::now() + Duration::from_secs(2));
                        let msg = ServerMsg::Reject { reason }.encode();
                        self.push(r, msg);
                    }
                    None => slot.phase = Phase::Waiting,
                }
            }
            (ClientMsg::Request { seq, request }, Phase::Playing | Phase::Joining) => {
                if slot.requests.len() >= 1024 {
                    let msg = ServerMsg::Refused {
                        seq,
                        reason: "too many requests waiting".into(),
                    };
                    self.push(r, msg.encode());
                } else {
                    slot.requests.push_back((seq, request));
                }
            }
            (ClientMsg::NeedRepair { coords, .. }, Phase::Playing) => {
                for c in coords {
                    if slot.repairs.len() < 1024 {
                        slot.repairs.insert((c.z, c.y, c.x));
                    }
                }
            }
            (m, phase) => {
                log::debug!("net: client {r}: {m:?} while {phase:?}, ignored");
            }
        }
    }

    /// Queue `msg` for client `r` behind what waits for it.
    fn push(&mut self, r: u64, msg: Vec<u8>) {
        let Some(slot) = self.slots.get_mut(&r) else {
            return;
        };
        slot.outbox_bytes += msg.len();
        slot.outbox.push_back(msg);
        if slot.outbox_bytes > self.config.max_backlog {
            self.drop_client(r, "fell too far behind");
        }
    }

    /// Hand client `r`'s waiting messages to renet as the channel has
    /// room.
    fn flush(&mut self, r: u64) {
        let Some(slot) = self.slots.get_mut(&r) else {
            return;
        };
        while let Some(m) = slot.outbox.front() {
            if !self.renet.can_send_message(r, RELIABLE, m.len()) {
                break;
            }
            let m = slot.outbox.pop_front().expect("checked above");
            slot.outbox_bytes -= m.len();
            self.renet.send_message(r, RELIABLE, m);
        }
        if slot.outbox.is_empty() && matches!(slot.phase, Phase::Joining) {
            slot.phase = Phase::Playing;
            self.events
                .push(ServerEventKind::Joined(slot.id, slot.name.clone()));
        }
    }

    /// Send `msg` to every client in the stream (playing, or joining
    /// behind its snapshot).
    fn broadcast(&mut self, msg: &[u8]) {
        let rs: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.phase, Phase::Playing | Phase::Joining))
            .map(|(&r, _)| r)
            .collect();
        for r in rs {
            self.push(r, msg.to_vec());
        }
    }

    /// Broadcast the commands the world applied since the last call.
    fn broadcast_log(&mut self, world: &mut World) {
        if world.log.is_empty() {
            return;
        }
        let entries = world.log.take();
        let msg = ServerMsg::Commands(entries).encode();
        self.broadcast(&msg);
    }

    /// At a checkpoint ([`Server::at_checkpoint`]; module docs, step 3):
    /// spawn the waiting joiners' players, correct every player, let the
    /// host save, settle water if anyone joins, send each playing client
    /// its checkpoint (repairs and hashes) and each joiner the snapshot.
    /// The caller runs the checkpoint's step right after.
    pub fn capture(&mut self, host: &mut dyn NetHost) -> Result<(), crate::NetError> {
        let identity = host.identity();
        let seed = host.seed();
        let spawn = host.spawn_point();
        let step = host.parts().0.clock.step;
        let joiners: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.phase, Phase::Waiting))
            .map(|(&r, _)| r)
            .collect();
        {
            let (world, session) = host.parts();
            debug_assert!(
                self.at_checkpoint(world),
                "capture invariant: at a checkpoint"
            );
            if let Some(sys) = session.entities_as_mut::<EntitySystem>() {
                for &r in &joiners {
                    let at = Transform {
                        position: spawn,
                        yaw: 0.0,
                    };
                    match sys.spawn_player(world, at) {
                        Ok(id) => {
                            if let Some(s) = self.slots.get_mut(&r) {
                                s.player = Some(id);
                            }
                        }
                        Err(e) => log::warn!("net: spawning a joiner's player: {e}"),
                    }
                }
                let every = self.config.correction_steps;
                if every > 0 && step.is_multiple_of(every) {
                    let ids: Vec<EntityId> = sys.entities.players().collect();
                    for id in ids {
                        if let Some(kind) = sys.correction(world, id)
                            && let Err(e) = world.issue(kind)
                        {
                            log::debug!("net: correcting player {}: {e}", id.0);
                        }
                    }
                }
            }
        }
        // A save or a join: every peer rebuilds its simulation as a load
        // of this checkpoint would, the save and the snapshot written
        // from that.
        let settle = host.save_due(step) || !joiners.is_empty();
        if settle {
            let (world, session) = host.parts();
            crate::snapshot::settle(world, session);
        }
        host.at_checkpoint(step);
        let (world, session) = host.parts();
        // Everything stamped `step` so far goes before the checkpoint
        // (and into the snapshot, not the joiners' tails).
        self.broadcast_log(world);
        let hashes = self.hashes.take(world);
        let playing: Vec<u64> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.phase, Phase::Playing))
            .map(|(&r, _)| r)
            .collect();
        for r in playing {
            let repairs = self.repairs_for(r, world);
            let msg = ServerMsg::Checkpoint {
                step,
                settle,
                hashes: hashes.clone(),
                repairs,
            };
            self.push(r, msg.encode());
        }
        if !joiners.is_empty() {
            let bytes = crate::snapshot::write_snapshot(world, session, seed, &identity, spawn)
                .map_err(|e| crate::NetError::Snapshot(e.to_string()))?;
            for r in joiners {
                let Some(slot) = self.slots.get_mut(&r) else {
                    continue;
                };
                slot.phase = Phase::Joining;
                let welcome = ServerMsg::Welcome {
                    client: slot.id,
                    player: slot.player.map_or(crate::protocol::NO_PLAYER, |p| p.0),
                    step,
                    length: bytes.len() as u32,
                };
                self.push(r, welcome.encode());
                for (i, part) in bytes.chunks(self.config.part_bytes.max(1)).enumerate() {
                    let msg = ServerMsg::SnapshotPart {
                        offset: (i * self.config.part_bytes) as u32,
                        bytes: part.to_vec(),
                    };
                    self.push(r, msg.encode());
                }
            }
        }
        self.captured = Some(step);
        Ok(())
    }

    /// Client `r`'s repairs answered at this checkpoint (at most
    /// `repairs_per_checkpoint`; the rest wait).
    fn repairs_for(&mut self, r: u64, world: &World) -> Vec<(glam::IVec3, Option<Vec<u8>>)> {
        let Some(slot) = self.slots.get_mut(&r) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while out.len() < self.config.repairs_per_checkpoint {
            let Some((z, y, x)) = slot.repairs.pop_first() else {
                break;
            };
            let c = glam::IVec3::new(x, y, z);
            match world.chunk_record(c) {
                Ok(record) => out.push((c, record)),
                Err(e) => log::warn!("net: chunk {c} for a repair: {e}"),
            }
        }
        out
    }

    /// Broadcast the world's new commands and the frontier, and send
    /// every client's packets (module docs, step 4).
    pub fn send(&mut self, world: &mut World) {
        self.start(world);
        self.broadcast_log(world);
        let f = world.clock.step;
        if f != self.frontier {
            self.frontier = f;
            self.broadcast(&ServerMsg::Frontier(f).encode());
        }
        let rs: Vec<u64> = self.slots.keys().copied().collect();
        for r in rs {
            self.flush(r);
        }
        self.link.send(&mut self.renet);
    }

    /// Disconnect everyone (the server is closing).
    pub fn shutdown(&mut self) {
        self.renet.disconnect_all();
        self.link.send(&mut self.renet);
    }

    /// How long since the last poll (the caller's pacing).
    pub fn since_poll(&self) -> Duration {
        self.last.elapsed()
    }
}
