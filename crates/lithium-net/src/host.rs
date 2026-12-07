//! What the server and the client need from the game around them
//! (networking.md §3, §17): the world and its session, and the few things
//! only the game knows (its identity, where players appear, how to load
//! a world). The app's `Scene` and [`crate::headless::HeadlessWorld`]
//! implement them; a game with its own loop implements them too.

use glam::DVec3;
use lithium_core::{Session, World};

use crate::identity::NetIdentity;

/// A world and the session that steps it.
pub trait NetWorld {
    /// The world (at home) and its session.
    fn parts(&mut self) -> (&mut World, &mut Session);
}

/// The game around a server.
pub trait NetHost: NetWorld {
    /// This world's identity (the handshake compares clients' with it).
    fn identity(&self) -> NetIdentity;
    /// The world's seed (the client generates from it).
    fn seed(&self) -> u64;
    /// Where a joining player's feet are put.
    fn spawn_point(&mut self) -> DVec3;
    /// Whether [`NetHost::at_checkpoint`] will save at checkpoint
    /// `step` (every peer then settles its water once, before the save:
    /// `lithium_sim::Simulation::save_data_once`). Default: no.
    fn save_due(&self, _step: u64) -> bool {
        false
    }
    /// Called at every checkpoint before its digests, while nothing is
    /// stamped with the checkpoint's step any more: the place to save
    /// when [`NetHost::save_due`] said so; returns whether one was
    /// written. Default: nothing.
    fn at_checkpoint(&mut self, _step: u64) -> bool {
        false
    }
}

/// The game around a client.
pub trait NetPeer: NetWorld {
    /// This game's identity for a world of `seed` (compared by the
    /// server); an error when the game cannot make that world.
    fn identity_for(&mut self, seed: u64) -> Result<NetIdentity, String>;
    /// Replace the world with the server's snapshot (a save file's bytes,
    /// read with `SaveLayout::Content`), its generator switched to the
    /// save's seed, its session turned into a replay that starts at the
    /// snapshot's step.
    fn load_snapshot(&mut self, bytes: &[u8]) -> Result<(), String>;
}
