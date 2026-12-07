//! The transport (networking.md §4): renet's channels over UDP with
//! netcode.io, or over an in-memory link for tests. Only this module
//! names renet, so a game can add another link (Steam, WebTransport)
//! without touching the server or the client.
//!
//! Nothing here starts a thread: the game loop polls the link once a
//! frame or step.

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use renet::{ChannelConfig, ConnectionConfig, RenetClient, RenetServer, SendType};
use renet_netcode::{
    ClientAuthentication, NetcodeClientTransport, NetcodeServerTransport, ServerAuthentication,
    ServerConfig,
};

use crate::protocol::PROTOCOL_VERSION;

/// The reliable ordered channel: every message of the protocol.
pub const RELIABLE: u8 = 0;
/// The unreliable channel, reserved for object and player snapshots
/// (readiness §11).
pub const UNRELIABLE: u8 = 1;
/// Bytes a reliable channel may hold unacknowledged before renet
/// disconnects the peer; a join snapshot is sent in parts within it.
pub const RELIABLE_MEMORY: usize = 256 << 20;
/// Bytes each side may send per update (renet's budget; at 120 updates a
/// second, 7.7 MB/s).
pub const BYTES_PER_UPDATE: u64 = 64 << 10;

/// Why a link could not be set up or failed.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// A socket error.
    #[error("network: {0}")]
    Io(#[from] std::io::Error),
    /// A netcode error.
    #[error("connection: {0}")]
    Netcode(String),
}

/// renet's connection settings for both sides.
pub fn connection_config() -> ConnectionConfig {
    let channels = || {
        vec![
            ChannelConfig {
                channel_id: RELIABLE,
                max_memory_usage_bytes: RELIABLE_MEMORY,
                send_type: SendType::ReliableOrdered {
                    resend_time: Duration::from_millis(300),
                },
            },
            ChannelConfig {
                channel_id: UNRELIABLE,
                max_memory_usage_bytes: 1 << 20,
                send_type: SendType::Unreliable,
            },
        ]
    };
    ConnectionConfig {
        available_bytes_per_tick: BYTES_PER_UPDATE,
        server_channels_config: channels(),
        client_channels_config: channels(),
    }
}

/// netcode's protocol id: the protocol version hashed with the engine's,
/// so builds that cannot talk never connect.
pub fn protocol_id() -> u64 {
    let mut h = lithium_core::hash::StableHasher::new();
    h.write_bytes(b"lithium");
    h.write_u32(PROTOCOL_VERSION);
    h.write_bytes(env!("CARGO_PKG_VERSION").as_bytes());
    h.finish()
}

/// Seconds of silence before an unsecured connection drops (netcode's own is 15).
const UNSECURE_TIMEOUT_SECONDS: i32 = 120;

pub(crate) fn now() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// One in-memory connection: the packets each way.
#[derive(Debug, Default)]
struct Pipe {
    id: u64,
    to_server: VecDeque<Vec<u8>>,
    to_client: VecDeque<Vec<u8>>,
    /// The server knows it.
    accepted: bool,
    /// The client closed it.
    closed: bool,
}

/// An in-memory network: a server and any number of clients in one
/// process, exchanging renet's packets without sockets (tests).
#[derive(Debug, Clone, Default)]
pub struct LocalNet {
    pipes: Arc<Mutex<Vec<Pipe>>>,
}

impl LocalNet {
    /// A new, empty network.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Pipe>> {
        self.pipes
            .lock()
            .expect("local net: no thread panics while holding it")
    }
}

/// How a server reaches its clients.
pub enum ServerLink {
    /// UDP with netcode.io.
    Udp(Box<NetcodeServerTransport>),
    /// In memory ([`LocalNet`]).
    Local(LocalNet),
}

impl std::fmt::Debug for ServerLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerLink::Udp(_) => f.write_str("ServerLink::Udp"),
            ServerLink::Local(_) => f.write_str("ServerLink::Local"),
        }
    }
}

impl ServerLink {
    /// Listen on `addr` (UDP; port 0 picks one) for at most
    /// `max_clients`, unsecured.
    pub fn udp(addr: SocketAddr, max_clients: usize) -> Result<Self, LinkError> {
        let socket = UdpSocket::bind(addr)?;
        let public = socket.local_addr()?;
        let config = ServerConfig {
            current_time: now(),
            max_clients: max_clients.clamp(1, 1024),
            protocol_id: protocol_id(),
            public_addresses: vec![public],
            authentication: ServerAuthentication::Unsecure,
        };
        Ok(ServerLink::Udp(Box::new(NetcodeServerTransport::new(
            config, socket,
        )?)))
    }

    /// Listen on `addr` like [`ServerLink::udp`], accepting only connect
    /// tokens made with `key` for one of `public` (the addresses invites
    /// name: `crate::invite`).
    pub fn udp_secure(
        addr: SocketAddr,
        max_clients: usize,
        public: Vec<SocketAddr>,
        key: &crate::invite::HostKey,
    ) -> Result<Self, LinkError> {
        let socket = UdpSocket::bind(addr)?;
        let mut public_addresses = public;
        public_addresses.push(socket.local_addr()?);
        let config = ServerConfig {
            current_time: now(),
            max_clients: max_clients.clamp(1, 1024),
            protocol_id: protocol_id(),
            public_addresses,
            authentication: ServerAuthentication::Secure { private_key: key.0 },
        };
        Ok(ServerLink::Udp(Box::new(NetcodeServerTransport::new(
            config, socket,
        )?)))
    }

    /// The UDP address the server listens on (`None` in memory).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        match self {
            ServerLink::Udp(t) => t.addresses().first().copied(),
            ServerLink::Local(_) => None,
        }
    }

    /// Take in what arrived since the last call, `dt` later.
    pub(crate) fn receive(&mut self, dt: Duration, server: &mut RenetServer) {
        server.update(dt);
        match self {
            ServerLink::Udp(t) => {
                if let Err(e) = t.update(dt, server) {
                    log::warn!("network: {e}");
                }
            }
            ServerLink::Local(net) => {
                let mut pipes = net.lock();
                for p in pipes.iter_mut() {
                    if p.closed {
                        continue;
                    }
                    if !p.accepted {
                        server.add_connection(p.id);
                        p.accepted = true;
                    }
                    while let Some(packet) = p.to_server.pop_front() {
                        if server.process_packet_from(&packet, p.id).is_err() {
                            break;
                        }
                    }
                }
                for p in pipes.iter_mut().filter(|p| p.closed && p.accepted) {
                    p.accepted = false;
                    server.remove_connection(p.id);
                }
            }
        }
    }

    /// Send what the server queued.
    pub(crate) fn send(&mut self, server: &mut RenetServer) {
        match self {
            ServerLink::Udp(t) => t.send_packets(server),
            ServerLink::Local(net) => {
                let mut pipes = net.lock();
                for p in pipes.iter_mut().filter(|p| p.accepted && !p.closed) {
                    if let Ok(packets) = server.get_packets_to_send(p.id) {
                        p.to_client.extend(packets);
                    }
                }
            }
        }
    }
}

/// How a client reaches its server.
pub enum ClientLink {
    /// UDP with netcode.io.
    Udp(Box<NetcodeClientTransport>),
    /// In memory: the pipe's id in a [`LocalNet`].
    Local(LocalNet, u64),
}

impl std::fmt::Debug for ClientLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientLink::Udp(_) => f.write_str("ClientLink::Udp"),
            ClientLink::Local(_, id) => write!(f, "ClientLink::Local({id})"),
        }
    }
}

/// A client id for netcode: the time and the process, mixed (only needs
/// to differ between the clients connected at once).
pub(crate) fn fresh_client_id() -> u64 {
    let mut h = lithium_core::hash::StableHasher::new();
    h.write_u64(now().as_nanos() as u64);
    h.write_u32(std::process::id());
    h.finish()
}

/// The token an unsecured client logs in with: renet's
/// `ClientAuthentication::Unsecure` makes one that drops the link after
/// 15 s of silence, and the join's world load keeps a slow machine quiet
/// for longer; this is the same token (the zero key an unsecured server
/// opens tokens with) with [`UNSECURE_TIMEOUT_SECONDS`].
fn unsecure_connect_token(
    server: SocketAddr,
    client_id: u64,
) -> Result<renet_netcode::ConnectToken, LinkError> {
    renet_netcode::ConnectToken::generate(
        now(),
        protocol_id(),
        300,
        client_id,
        UNSECURE_TIMEOUT_SECONDS,
        vec![server],
        None,
        &[0; renet_netcode::NETCODE_KEY_BYTES],
    )
    .map_err(|e| LinkError::Netcode(e.to_string()))
}

impl ClientLink {
    /// Connect to `server` over UDP (unsecured).
    pub fn udp(server: SocketAddr) -> Result<(Self, RenetClient), LinkError> {
        let bind: SocketAddr = if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        }
        .parse()
        .expect("a literal socket address");
        let socket = UdpSocket::bind(bind)?;
        let auth = ClientAuthentication::Secure {
            connect_token: unsecure_connect_token(server, fresh_client_id())?,
        };
        let t = NetcodeClientTransport::new(now(), auth, socket)
            .map_err(|e| LinkError::Netcode(e.to_string()))?;
        Ok((
            ClientLink::Udp(Box::new(t)),
            RenetClient::new(connection_config()),
        ))
    }

    /// Connect over UDP with an invite's connect token (secure) to the
    /// first address it names.
    pub fn udp_invite(
        token: renet_netcode::ConnectToken,
    ) -> Result<(Self, RenetClient), LinkError> {
        let server = crate::invite::invite_address(&token)
            .ok_or_else(|| LinkError::Netcode("the invite names no address".into()))?;
        let bind: SocketAddr = if server.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        }
        .parse()
        .expect("a literal socket address");
        let socket = UdpSocket::bind(bind)?;
        let auth = ClientAuthentication::Secure {
            connect_token: token,
        };
        let t = NetcodeClientTransport::new(now(), auth, socket)
            .map_err(|e| LinkError::Netcode(e.to_string()))?;
        Ok((
            ClientLink::Udp(Box::new(t)),
            RenetClient::new(connection_config()),
        ))
    }

    /// Connect to the server of `net` in memory.
    pub fn local(net: &LocalNet) -> (Self, RenetClient) {
        let mut pipes = net.lock();
        let id = pipes.iter().map(|p| p.id).max().unwrap_or(0) + 1;
        pipes.push(Pipe {
            id,
            ..Default::default()
        });
        let mut client = RenetClient::new(connection_config());
        client.set_connected();
        (ClientLink::Local(net.clone(), id), client)
    }

    /// Take in what arrived since the last call, `dt` later.
    pub(crate) fn receive(&mut self, dt: Duration, client: &mut RenetClient) {
        client.update(dt);
        match self {
            ClientLink::Udp(t) => {
                if let Err(e) = t.update(dt, client) {
                    log::debug!("network: {e}");
                }
            }
            ClientLink::Local(net, id) => {
                let mut pipes = net.lock();
                if let Some(p) = pipes.iter_mut().find(|p| p.id == *id) {
                    while let Some(packet) = p.to_client.pop_front() {
                        client.process_packet(&packet);
                    }
                }
            }
        }
    }

    /// Send what the client queued.
    pub(crate) fn send(&mut self, client: &mut RenetClient) {
        match self {
            ClientLink::Udp(t) => {
                if let Err(e) = t.send_packets(client) {
                    log::debug!("network: {e}");
                }
            }
            ClientLink::Local(net, id) => {
                let mut pipes = net.lock();
                if let Some(p) = pipes.iter_mut().find(|p| p.id == *id) {
                    p.to_server.extend(client.get_packets_to_send());
                }
            }
        }
    }

    /// Close the connection (the server sees a disconnect).
    pub(crate) fn close(&mut self, client: &mut RenetClient) {
        client.disconnect();
        match self {
            ClientLink::Udp(t) => t.disconnect(),
            ClientLink::Local(net, id) => {
                if let Some(p) = net.lock().iter_mut().find(|p| p.id == *id) {
                    p.closed = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unsecured join outlives netcode's 15 s default silence.
    #[test]
    fn an_unsecured_login_survives_a_long_world_load() {
        let server: SocketAddr = "127.0.0.1:5000".parse().expect("a literal socket address");
        let token = unsecure_connect_token(server, 7).expect("a token for one address");
        assert!(token.timeout_seconds > 15);
        assert_eq!(token.timeout_seconds, UNSECURE_TIMEOUT_SECONDS);
        assert_eq!(token.protocol_id, protocol_id());
        assert_eq!(token.server_addresses[0], Some(server));
    }
}
