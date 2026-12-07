//! A body whose volume alone changed moves its level without being found
//! again: `Bodies::relevel`, run by the settle before its refreshes.

use super::shape::{self, Cap, Shape};
use super::{Bodies, flood};

impl Bodies {
    /// Move body `id`'s level to its volume without finding its water
    /// again, when that is all that changed and the level stays inside its
    /// layer (so no voxel changes and its shape holds; the outlets' heads
    /// follow). A body full to its cap that stays full does what a refresh
    /// would do with the excess (a body at its rim or under the columns'
    /// water, fed by them, was found again every tick): over a spill point
    /// it leaves there, sealed it is kept. `false` when it needs a refresh.
    fn relevel(&mut self, rd: &mut flood::Reader<'_>, id: u32) -> bool {
        // At a sill whose water no body owns and none waits to be found,
        // the excess waits as a refresh's [`Bodies::at_sill`] keeps it (a
        // river at such a sill was found again, 15-31 ms, in every tick
        // that fed it).
        let waits = self.excess_waits(id);
        let Some(b) = self.list.get_mut(&id) else {
            return true;
        };
        // A bed moves its level like any body (avoiding a full refresh on
        // every tick that adds fill to a shallow puddle).
        let cap = b.shape.cap;
        let keeps = waits || matches!(cap, Some(Cap::Sealed | Cap::Frontier));
        if b.infinite
            || b.join
            || b.restored
            || b.displaced != 0
            || (b.excess != 0 && !keeps)
            || b.shape.counts.is_empty()
        {
            return false;
        }
        let f = crate::water::FILL as i64;
        let held = b.shape.held_count() as i64 * f;
        let (level, excess) = b.shape.level_of(b.volume - held);
        let layer = |l: i64| (l.div_euclid(f), l.rem_euclid(f) == 0);
        if layer(level) != layer(b.level) {
            // A full top layer that starts to drain, its voxels still wet,
            // written whole either way: generated lakes stand at a
            // boundary, and the first evaporation refreshed every lake in
            // reach (45 ms at a cold start). Unless air beside its pool
            // would join the region (`shape::analyse`'s partial layer). A
            // level that rises to a boundary is refreshed: the meadow
            // pour's snapped pools, relevelled so, never came to rest.
            let wet = |l: i64| (l + f - 1).div_euclid(f);
            if b.level.rem_euclid(f) != 0
                || level >= b.level
                || wet(level) != wet(b.level)
                || side_air(rd, &b.shape, (wet(level) - 1) as i32)
            {
                return false;
            }
            // A save refreshes it in full, as a load does.
            b.patched = true;
        }
        match (excess > 0, cap) {
            (false, _) => b.excess = 0,
            (true, Some(Cap::Spill { at })) => {
                b.volume -= excess;
                b.excess = 0;
                self.spills.push((at, excess));
            }
            // Sealed, or frozen at the frontier: the excess waits.
            (true, Some(Cap::Sealed | Cap::Frontier)) => b.excess = excess,
            (true, Some(Cap::Contact { .. })) if waits => b.excess = excess,
            (true, _) => return false,
        }
        b.level = level;
        for o in &mut b.outlets {
            o.head = level - o.open.y as i64 * f - f / 2;
        }
        true
    }

    /// The settle's relevels, reading the world through `rd` (see
    /// [`Bodies::relevel`]); those it cannot move wait for a refresh.
    pub(super) fn relevel_all(&mut self, rd: &mut flood::Reader<'_>) {
        for id in std::mem::take(&mut self.levelled) {
            if !self.dirty.contains(&id) && !self.relevel(rd, id) {
                self.dirty.insert(id);
            }
        }
    }
}

/// Whether air beside the region's pool at layer `y` lies outside the
/// region there (a partial top layer's level would take it in).
fn side_air(rd: &mut flood::Reader<'_>, s: &Shape, y: i32) -> bool {
    let rows: flood::Layer = s.rows(y).iter().copied().collect();
    shape::side(&rows)
        .into_iter()
        .any(|(c, m)| m & rd.layer(c, y).0 != 0)
}
