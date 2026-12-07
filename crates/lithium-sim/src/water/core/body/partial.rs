//! A discovery flood carried over ticks and what changes it between them: a
//! write edits it, an unload starts it again.

use glam::IVec3;

use super::Bodies;
use super::flood::{BKey, Flood3};

/// A discovery flood carried over ticks: its seed and flood, and what its
/// reads met so far.
#[derive(Default)]
pub(crate) struct Partial {
    pub(super) seed: IVec3,
    pub(super) streamed: bool,
    pub(super) flood: Flood3,
    pub(super) pending: bool,
    pub(super) met_held: bool,
    pub(super) met: Vec<crate::state::Key>,
    pub(super) frontier: bool,
    pub(super) touched: Vec<IVec3>,
    /// Starts again after its water changed under it.
    pub(super) restarts: u32,
    /// An unload met a brick it read: it starts again.
    pub(super) stale: bool,
    /// It read a brick holding a sea's water.
    pub(super) met_sea: bool,
    /// What it reached was beside a body that is no sea when it stopped:
    /// it no longer joins seas as it goes (it would find that body again
    /// at every stop, the whole of what it reached each time).
    pub(super) mixed: bool,
    /// The bodies beside what it reached since it last joined a sea, as
    /// found at its stops, and the bricks writes met since its last stop.
    pub(super) owners: std::collections::BTreeSet<u32>,
    pub(super) recheck: Vec<BKey>,
    /// The bricks whose reads met water a body owned, held back or
    /// waiting, or a write met water after: where a body's water may lie
    /// beside what it reached ([`Bodies::halo_owners`]).
    pub(super) edge: crate::keymap::KeySet<BKey>,
}

impl std::fmt::Debug for Partial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Partial")
            .field("stale", &self.stale)
            .field("seed", &self.seed)
            .field("bricks", &self.flood.bricks())
            .field("restarts", &self.restarts)
            .finish()
    }
}

impl Bodies {
    /// Brick `k`'s voxels `gone` stopped being water (a write): a flood
    /// carried over ticks forgets them (starting it again after a dig found
    /// the seed-1 lake 12 ticks later).
    pub(super) fn edit_partial(&mut self, k: BKey, gone: &[u64; 8]) {
        if let Some(p) = &mut self.partial
            && p.flood.has_brick(k)
        {
            p.flood.remove(k, gone);
            p.edge.insert(k);
            p.recheck.push(k);
        }
    }

    /// Brick `k` left the bodies' reach: a flood carried over ticks that
    /// read it starts again.
    pub(super) fn touch_partial(&mut self, k: BKey) {
        if let Some(p) = &mut self.partial
            && p.flood.has_brick(k)
        {
            p.stale = true;
        }
    }
}
