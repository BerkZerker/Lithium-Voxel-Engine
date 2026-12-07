//! Lithium multiplayer (docs/systems/networking.md and
//! networking-math.md).
//!
//! A server orders and validates commands and sends what a save stores;
//! clients generate terrain from the seed and run the deterministic
//! simulation themselves.
//!
//! - [`protocol`]: the messages and their bytes; [`codec`] the byte
//!   reader and writer.
//! - [`identity`]: what peers must agree on (the handshake).
//! - [`transport`]: renet over UDP or in memory.
//! - [`host`]: the traits a game implements around a server
//!   ([`NetHost`]) or a client ([`NetPeer`]).
//! - [`server`]: the server; [`policy`] what clients may do.
//! - [`client`]: the client; [`predict`] the local player's prediction.
//! - [`digest`]: chunk hashes at checkpoints; [`snapshot`] join
//!   snapshots.
//! - [`headless`]: a world without a window (the dedicated server, the
//!   tests).

pub mod client;
pub mod codec;
pub mod digest;
pub mod headless;
pub mod host;
pub mod identity;
pub mod invite;
pub mod policy;
pub mod predict;
pub mod predict_edits;
pub mod protocol;
pub mod server;
pub mod snapshot;
pub mod transport;

pub use client::{Client, ClientConfig, ClientEvent, ClientState, ClientStats};
pub use headless::{HeadlessConfig, HeadlessWorld, into_replay};
pub use host::{NetHost, NetPeer, NetWorld};
pub use identity::NetIdentity;
pub use invite::{HostKey, InviteError, read_invite};
pub use policy::{CommandPolicy, DefaultPolicy, Sender};
pub use predict_edits::EditPredictor;
pub use protocol::{ClientMsg, PROTOCOL_VERSION, Request, ServerMsg};
pub use server::{Server, ServerConfig, ServerEventKind};
pub use transport::{ClientLink, LocalNet, ServerLink};

/// The default UDP port.
pub const DEFAULT_PORT: u16 = 7700;

/// Steps between checkpoints: one second.
pub const CHECKPOINT_STEPS: u64 = 120;

/// Why networking failed.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// The transport.
    #[error(transparent)]
    Link(#[from] transport::LinkError),
    /// Making a world (content pack, generator, simulation).
    #[error("setting up the world: {0}")]
    Setup(String),
    /// Writing or reading a snapshot or save.
    #[error("snapshot: {0}")]
    Snapshot(String),
}
