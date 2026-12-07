//! The frame's multiplayer hooks (networking.md §3, §6): start hosting or
//! joining, take in messages and requests at the frame's start, hold the
//! steps at checkpoints and the frontier, catch a client up, do the
//! host's checkpoints right before the step they stand at, send.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use anyhow::{Result, bail};
use lithium_entity::EntitySystem;
use lithium_net::{
    Client, ClientConfig, ClientEvent, DefaultPolicy, HostKey, Server, ServerConfig,
    ServerEventKind, ServerLink,
};

use super::App;
use crate::net::{Net, resolve};

/// Most players a hosted game takes (the dedicated server's default).
const MAX_PLAYERS: usize = 32;

impl App {
    /// Host on `port`, or join `addr`; a status line.
    pub(super) fn start_net(&mut self, host: Option<u16>, join: Option<&str>) -> Result<String> {
        if self.net.is_on() {
            bail!("already networked: {}", self.net.line());
        }
        if self.scene.recorder.is_some() {
            bail!("networking and --record cannot be used together");
        }
        let name = self.args.net.name.clone();
        if let Some(port) = host {
            let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
            let public = self.args.net.public_address.clone();
            let link = if public.is_empty() {
                ServerLink::udp(addr, MAX_PLAYERS)?
            } else {
                // Secure: only invites this key made.
                let key = HostKey::load_or_create(&self.host_key_path())?;
                let link = ServerLink::udp_secure(addr, MAX_PLAYERS, public.clone(), &key)?;
                self.invites = Some((key, public));
                link
            };
            let policy = DefaultPolicy {
                allow_time: self.args.net.allow_time,
                allow_weather: self.args.net.allow_weather,
                ..Default::default()
            };
            let config = ServerConfig {
                name,
                carry: self.scene.pack.carry,
                ..Default::default()
            };
            let server = Server::with_policy(link, config, Box::new(policy));
            let msg = if self.invites.is_some() {
                format!("hosting securely on port {port}: /invite writes an invite for a player")
            } else {
                format!("hosting on port {port}: others join with --join <this machine's address>")
            };
            self.net = Net::Host(Box::new(server));
            log::info!("{msg}");
            return Ok(msg);
        }
        let Some(addr) = join else {
            bail!("host or join?");
        };
        let a = resolve(addr)?;
        let client = Client::connect(
            a,
            ClientConfig {
                name,
                ..Default::default()
            },
        )?;
        self.become_client(client);
        let msg = format!("joining {a}");
        log::info!("{msg}");
        Ok(msg)
    }

    /// Join a secure game with an invite's text (`--invite`).
    pub(super) fn join_invite(&mut self, invite: &str) -> Result<String> {
        if self.net.is_on() {
            bail!("already networked: {}", self.net.line());
        }
        if self.scene.recorder.is_some() {
            bail!("networking and --record cannot be used together");
        }
        let config = ClientConfig {
            name: self.args.net.name.clone(),
            ..Default::default()
        };
        let client = Client::connect_invite(invite, config)?;
        self.become_client(client);
        Ok("joining with the invite".into())
    }

    /// Where a secure host keeps its key: beside the saves.
    fn host_key_path(&self) -> std::path::PathBuf {
        crate::console::saves_dir(&self.save_path).join("host.key")
    }

    /// Write an invite to this secure game, valid `hours`; a status line.
    pub(super) fn write_invite(&mut self, hours: f64) -> Result<String> {
        let Some((key, public)) = &self.invites else {
            bail!("invites need a secure game: host with --public-address ADDR");
        };
        let text = key.invite(public, std::time::Duration::from_secs_f64(hours * 3600.0))?;
        let dir = crate::console::saves_dir(&self.save_path).join("invites");
        std::fs::create_dir_all(&dir)?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let path = dir.join(format!("invite-{stamp}.txt"));
        std::fs::write(&path, format!("{text}\n"))?;
        Ok(format!(
            "invite for {hours} h written to {} (send it to one player; they join with --invite)",
            path.display()
        ))
    }

    /// This game becomes the client `client`.
    fn become_client(&mut self, client: Client) {
        self.net = Net::Client(Box::new(client));
        self.edit.release();
        self.edit.history.set_remote(Some(self.outbox.clone()));
        self.scene.particles.remote = true;
        // Nothing runs here until the server's world arrives.
        self.scene.session.step_limit = Some(self.scene.world.clock.step);
    }

    /// Stop hosting or leave the server; a status line. A client keeps
    /// the world it had as a single-player world (not saved).
    pub(super) fn leave_net(&mut self) -> String {
        let scene = &mut self.scene;
        match std::mem::take(&mut self.net) {
            Net::Off => "not networked".into(),
            Net::Host(mut s) => {
                s.shutdown();
                self.invites = None;
                scene.session.step_limit = None;
                scene.world.log.stop();
                scene.world.log.take();
                scene.world.changed_chunks.disable();
                "stopped hosting".into()
            }
            Net::Client(mut c) => {
                if scene.world.is_home() {
                    c.edits.retract(&mut scene.world);
                }
                c.edits.clear();
                c.disconnect();
                c.flush();
                self.edit.history.set_remote(None);
                self.outbox.borrow_mut().clear();
                scene.particles.remote = false;
                scene.world.changed_chunks.disable();
                crate::net::into_authority(&mut scene.session);
                "left the game; this world is yours now (F5 saves it)".into()
            }
        }
    }

    /// The frame's start, the world home: messages and requests in, the
    /// steps' limit set.
    pub(super) fn net_poll(&mut self) {
        let scene = &mut self.scene;
        match &mut self.net {
            Net::Off => return,
            Net::Host(s) => {
                s.poll(scene);
                scene.session.step_limit = s.step_limit(&scene.world);
            }
            Net::Client(c) => {
                // The world's own work runs without the predicted edits.
                if scene.world.is_home() {
                    c.edits.retract(&mut scene.world);
                }
                c.poll(scene);
            }
        }
        self.net_events();
    }

    /// After the frame's steps: a client that fell behind catches up and
    /// does the checkpoints it reached.
    pub(super) fn net_after_steps(&mut self) {
        let scene = &mut self.scene;
        if let Net::Client(c) = &mut self.net
            && c.is_playing()
            && scene.world.is_home()
        {
            let n = c.catch_up(&scene.world, scene.session.step_limit);
            if n > 0 {
                scene.session.advance(&mut scene.world, n);
            }
            c.poll(scene);
            // The world's work is done: the predicted edits back on.
            c.edits.reapply(&mut scene.world);
        }
    }

    /// The client's prediction of its own player for the camera (none
    /// otherwise).
    pub(super) fn net_predict(&mut self) {
        self.player.predicted = None;
        let scene = &self.scene;
        let Net::Client(c) = &mut self.net else {
            return;
        };
        if !c.is_playing() || !scene.world.is_home() {
            return;
        }
        let target = c.prediction_target();
        let (Some(id), Some(sys)) = (c.player(), scene.session.entities_as::<EntitySystem>())
        else {
            return;
        };
        self.player.predicted = c
            .predictor
            .predict(sys, &scene.world, id, target)
            .map(|(t, p)| (p, t));
    }

    /// The local player's input: to the server (a client), else as the
    /// app always sent it.
    pub(super) fn net_send_input(&mut self, keys: &crate::fly::FlyController) {
        if let Net::Client(c) = &mut self.net {
            if c.is_playing()
                && self.scene.world.is_home()
                && let Some(input) = self.player.input(&self.scene, keys, self.walking)
            {
                c.send_input(&self.scene.world, &input);
            }
            return;
        }
        self.player.send(&mut self.scene, keys, self.walking);
    }

    /// Right before the world goes back to the simulation thread: a
    /// client's predicted edits come off it, so the world's steps run
    /// without them (the next frame with the world puts them back on,
    /// [`App::net_after_steps`]).
    pub(super) fn net_before_lend(&mut self) {
        if let Net::Client(c) = &mut self.net
            && self.scene.world.is_home()
        {
            c.edits.retract(&mut self.scene.world);
        }
    }

    /// At the end of the frame's work on the world: a host at a checkpoint does
    /// it and runs that step at once, then sends; a client sends its
    /// requests.
    pub(super) fn net_end_frame(&mut self) {
        let scene = &mut self.scene;
        match &mut self.net {
            Net::Off => return,
            Net::Host(s) => {
                if !scene.world.is_home() {
                    return;
                }
                if s.at_checkpoint(&scene.world) && scene.session.pacer.has_step() {
                    if let Err(e) = s.capture(scene) {
                        log::error!("net: checkpoint: {e}");
                    }
                    scene.session.step_limit = s.step_limit(&scene.world);
                    // Run the checkpoint's step at once: nothing else
                    // may be stamped with it.
                    if scene.session.pacer.take_step() {
                        scene.session.advance(&mut scene.world, 1);
                    }
                }
                s.send(&mut scene.world);
            }
            Net::Client(c) => {
                for r in self.outbox.borrow_mut().drain(..) {
                    if scene.world.is_home() {
                        c.request_predicted(&mut scene.world, r);
                    } else {
                        c.request(r);
                    }
                }
                c.flush();
            }
        }
        self.net_events();
    }

    /// What happened on the network, as status lines; a client's join
    /// takes over the joined world, a lost connection ends networking.
    fn net_events(&mut self) {
        let mut joined = false;
        let mut closed = None;
        match &mut self.net {
            Net::Off => {}
            Net::Host(s) => {
                for e in s.take_events() {
                    self.edit.status = match e {
                        ServerEventKind::Joined(_, n) => format!("{n} joined"),
                        ServerEventKind::Left(_, n, why) => format!("{n} left ({why})"),
                        ServerEventKind::Rejected(why) => format!("refused a player: {why}"),
                    };
                }
            }
            Net::Client(c) => {
                for e in c.take_events() {
                    match e {
                        ClientEvent::Joined => joined = true,
                        ClientEvent::Rejected(why) => {
                            self.edit.status = format!("the server refused: {why}");
                        }
                        ClientEvent::Refused(_, why) => {
                            self.edit.status = format!("refused: {why}")
                        }
                        ClientEvent::Cut { asked, applied } => {
                            crate::carry::answer(&mut self.edit, asked, applied)
                        }
                        ClientEvent::Disconnected(why) => closed = Some(why),
                    }
                }
            }
        }
        if joined {
            self.world_replaced();
            if let Net::Client(c) = &self.net {
                self.player.id = c.player();
            }
            self.edit.status = "joined".into();
        }
        if let Some(why) = closed {
            let left = self.leave_net();
            self.edit.status = format!("disconnected: {why}; {left}");
        }
    }
}
