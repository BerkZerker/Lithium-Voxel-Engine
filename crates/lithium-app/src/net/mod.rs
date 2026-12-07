//! Multiplayer in the reference client (networking.md §3): `--host` makes
//! this game's world a server others join, `--join` makes it a client of
//! one (a listen server or `lithium-server`). The frame's hooks are in
//! `app/net.rs`; here are the flags, the state and the pieces the tools
//! use ([`Authority`]), the scene's server and client traits
//! (`scene.rs`) and the remote players' figures (`avatars.rs`).

use std::net::{SocketAddr, ToSocketAddrs};

use anyhow::{Context as _, Result, bail};
use clap::Args;
use lithium_net::{Client, DEFAULT_PORT, Server};

mod authority;
pub(crate) mod avatars;
mod scene;

pub(crate) use authority::{Authority, Outbox};

/// Multiplayer flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct NetArgs {
    /// Host a game others can join on this UDP port (`--host` alone:
    /// 7700): this game's world is the server's.
    #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "7700")]
    pub host: Option<u16>,
    /// Join the game at ADDRESS (`host` or `host:port`; port 7700 when
    /// left out): a listen server or `lithium-server`.
    #[arg(long, value_name = "ADDRESS", conflicts_with = "host")]
    pub join: Option<String>,
    /// The name other players see.
    #[arg(long, value_name = "NAME", default_value = "player")]
    pub name: String,
    /// When hosting: let other players set the time of day.
    #[arg(long)]
    pub allow_time: bool,
    /// When hosting: let other players set the weather (`/weather`).
    #[arg(long)]
    pub allow_weather: bool,
    /// When hosting: secure connections only, joined with invites
    /// (`/invite`) naming this address, where players reach this machine
    /// (the router's public address with the port forwarded, or a LAN
    /// address); repeatable.
    #[arg(long, value_name = "ADDR", requires = "host")]
    pub public_address: Vec<SocketAddr>,
    /// Join a secure game with the invite file its host made (`/invite`).
    #[arg(long, value_name = "PATH", conflicts_with_all = ["host", "join"])]
    pub invite: Option<std::path::PathBuf>,
}

/// What this game is on the network.
#[derive(Debug, Default)]
pub(crate) enum Net {
    /// Single player.
    #[default]
    Off,
    /// Hosting: its world is the server's.
    Host(Box<Server>),
    /// A client of a server.
    Client(Box<Client>),
}

impl Net {
    /// Whether networking is on.
    pub(crate) fn is_on(&self) -> bool {
        !matches!(self, Net::Off)
    }

    /// The client, when joined to a server.
    pub(crate) fn client(&mut self) -> Option<&mut Client> {
        match self {
            Net::Client(c) => Some(c),
            _ => None,
        }
    }

    /// One status line: what this game is, with whom.
    pub(crate) fn line(&self) -> String {
        match self {
            Net::Off => "single player".into(),
            Net::Host(s) => {
                let players = s.clients();
                let names: Vec<String> = players
                    .iter()
                    .map(|(_, n, rtt)| format!("{n} {:.0} ms", rtt * 1000.0))
                    .collect();
                format!(
                    "hosting on {} ({} joined{}{})",
                    s.local_addr().map_or_else(String::new, |a| a.to_string()),
                    s.playing(),
                    if names.is_empty() { "" } else { ": " },
                    names.join(", ")
                )
            }
            Net::Client(c) => {
                let s = c.stats();
                format!(
                    "joined: {:?}, round trip {} steps, {} chunks repaired, {} waiting to load",
                    c.state(),
                    c.rtt_steps(),
                    s.repairs_installed,
                    c.stale_chunks()
                )
            }
        }
    }
}

/// Turn a client's replay session back into an authority session that
/// keeps its simulation, players and pacing (leaving a server: the world
/// becomes single player).
pub(crate) fn into_authority(session: &mut lithium_core::Session) {
    if !session.is_replay() {
        return;
    }
    let mut a = lithium_core::Session::new(session.physics.settings);
    a.ticks = session.ticks.take();
    a.entities = session.entities.take();
    a.hash_steps = session.hash_steps;
    a.pacer = session.pacer.clone();
    *session = a;
}

/// The socket address of `addr` (`host` or `host:port`).
pub(crate) fn resolve(addr: &str) -> Result<SocketAddr> {
    let with_port = match addr.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() && (!h.contains(':') || h.ends_with(']')) => {
            addr.to_string()
        }
        // A bare IPv6 address.
        _ if addr.contains(':') => format!("[{addr}]:{DEFAULT_PORT}"),
        _ => format!("{addr}:{DEFAULT_PORT}"),
    };
    let mut found = with_port
        .to_socket_addrs()
        .with_context(|| format!("finding {addr}"))?
        .collect::<Vec<_>>();
    found.sort_by_key(|a| !a.is_ipv4());
    match found.first() {
        Some(a) => Ok(*a),
        None => bail!("{addr} has no address"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_take_the_default_port() {
        assert_eq!(resolve("127.0.0.1").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve("127.0.0.1:9000").unwrap().port(), 9000);
        assert_eq!(resolve("localhost").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve("::1").unwrap().port(), DEFAULT_PORT);
        assert_eq!(resolve("[::1]:9001").unwrap().port(), 9001);
        assert!(resolve("no such host.invalid").is_err());
    }
}
