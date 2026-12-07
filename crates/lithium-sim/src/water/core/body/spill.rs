//! A body's spill excess leaving at its spill point, bounded by a closed
//! hole under it (water-math "A spill into a closed
//! hole"): a dig half woken into the columns leaves its hole's empty
//! column room under a lake's level beside its water, and the lake's
//! refresh would find a spill there and pour millions of voxels into a
//! hole of a few thousand (a geyser, then a flood). The wake takes a dig's
//! tiles whole; this keeps any spill under a body's level to what the hole
//! holds.

use glam::IVec3;

use super::cells::F;
use super::flood::{Cells, Reader, count, flood3, insert};
use super::{Bodies, Body};

impl Bodies {
    /// Body `b`'s `excess` over its spill point `at` leaves there. Under
    /// the level `stood` the body stood at, a closed hole takes no more
    /// than it holds ([`spill_room`]), once a tick; the rest stays over
    /// the cap and `b` is refreshed again next tick, the hole full by
    /// then (the core fills it between ticks).
    pub(super) fn spill(
        &mut self,
        rd: &mut Reader<'_>,
        b: &mut Body,
        at: IVec3,
        excess: i64,
        stood: i64,
    ) {
        let out = if (at.y as i64) * F >= stood {
            excess
        } else if self.again.contains(&b.id) {
            0
        } else {
            spill_room(rd, at, excess, self.cells_cap()).unwrap_or(excess)
        };
        b.volume -= out;
        b.excess = excess - out;
        if out > 0 {
            self.spills.push((at, out));
        }
        if b.excess > 0 {
            self.again.insert(b.id);
        }
    }
}

/// The fill the open voxels under spill point `at` hold (6-connected to
/// the voxel under it, all below its layer) when that is less than
/// `most`; `None` when they hold `most` or more, or the flood reaches
/// `cap` voxels (open ground past a rim: the spill runs on).
pub(super) fn spill_room(rd: &mut Reader<'_>, at: IVec3, most: i64, cap: u64) -> Option<i64> {
    let limit = (most / F).max(0) as u64 + 1;
    let mut seed = Cells::new();
    insert(&mut seed, at - IVec3::Y);
    let (room, over) = flood3(&seed, limit.min(cap), &mut |gb| {
        let n = (at.y - gb.y * 8).clamp(0, 8);
        let keep = if n == 8 {
            u64::MAX
        } else {
            (1u64 << (8 * n)) - 1
        };
        rd.brick(gb).air().map(|w| w & keep)
    });
    let fill = count(&room) as i64 * F;
    (!over && fill < most).then_some(fill)
}
