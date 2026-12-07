//! The end of a body's refresh (see the module docs, `step.rs`): its shape
//! found, the level its volume stands at written into its region, held
//! water whose anchor dried split off, an excess merged at a sill, spilled
//! or kept, its outlets listed and its index made. A large first refresh
//! takes this step a tick after its shape (`steps.rs`).

use glam::IVec3;
use lithium_core::World;

use super::cells::{F, both, over_cap, top_y};
use super::flood::{Cells, Held, Reader, count, or_row};
use super::shape::{self, Cap, Shape};
use super::write::{self, Writes};
use super::{Bodies, Body, OUTLETS_LISTED};
use crate::water::Ledger;

impl Bodies {
    /// Bring body `b` (out of the list and the index) to `shape`, found
    /// from its water as it now is: steps 6-11 of a refresh. `frontier`
    /// and `unloaded`: its flood met the frontier, or water it owned left
    /// with its chunk.
    #[allow(clippy::too_many_arguments)] // the refresh's borrowed context
    pub(super) fn finish(
        &mut self,
        world: &mut World,
        water: u8,
        mut b: Body,
        shape: Shape,
        frontier: bool,
        unloaded: bool,
        ledger: &mut Ledger,
        changed: &mut Vec<IVec3>,
        cols: Held<'_>,
    ) {
        let held = shape.held_count() as i64 * F;
        // The level it stood at (none before its first refresh).
        let stood = if b.shape.counts.is_empty() {
            i64::MIN
        } else {
            b.level
        };
        let (mut level, excess) = shape.level_of(b.volume - held);
        if shape.counts.is_empty()
            && let Some(top) = top_y(&b.owned)
        {
            // No free surface: full to its top.
            level = (top as i64 + 1) * F;
        }
        // 7. The region's voxels to the level. Pool water over the cap (the
        //    region stopped under the body's top: it stands over its rim, as a
        //    projected or snapped group whose lake stood against open air at
        //    its edge) is no region's and no volume holds it: it goes (with
        //    the excess, at a spill or into a lower body at a sill; it stayed
        //    written while its volume left, and the body's next split took
        //    more volume than it held).
        let mut writes = Writes::new();
        let mut gone = Writes::new();
        let above = if matches!(shape.cap, Some(Cap::Spill { .. } | Cap::Contact { .. })) {
            over_cap(&b.owned, shape.cap_y(), &shape.held)
        } else {
            Cells::new()
        };
        // At a sill with an excess, it waits for the merge or goes with
        // the excess into a lower body (step 9).
        if excess == 0 || matches!(shape.cap, Some(Cap::Spill { .. })) {
            for (k, m) in &above {
                let slot = gone.entry(*k).or_insert(([0; 8], [0; 8]));
                for (s, w) in slot.1.iter_mut().zip(m) {
                    *s |= w;
                }
            }
        }
        for (i, rows) in shape.region.iter().enumerate() {
            let y = shape.y_lo + i as i32;
            let wet = (y as i64) * F < level;
            for &((bz, bx), m) in rows {
                let k = (bz, y >> 3, bx);
                let cur = b.owned.get(&k).map_or(0, |o| super::flood::row(o, y & 7));
                let want = if wet { m } else { 0 };
                let (fill, clear) = (want & !cur, m & cur & !want);
                // Rows that change nothing are skipped by `write::apply`
                // anyway (a lake's every row went into the tree).
                if fill | clear != 0 {
                    let slot = writes.entry(k).or_insert(([0; 8], [0; 8]));
                    or_row(&mut slot.0, y & 7, fill);
                    or_row(&mut slot.1, y & 7, clear);
                }
            }
        }
        // The level redraws the region (no disturbance); water over the cap
        // leaves, a real change.
        let (_, mut cleared) = write::redraw(world, water, &writes, &mut b.owned, changed);
        if !gone.is_empty() {
            cleared += write::apply(world, water, &gone, &mut b.owned, changed).1;
        }
        b.written = count(&b.owned);
        b.level = level;
        b.excess = excess;
        let restored_parts = b.restored && b.seeds.len() > 1;
        b.restored = false;
        b.join = false;
        if self.settling || !b.keeps_parts() {
            b.parts_until = i64::MIN;
        }
        if let Some(s) = shape.seed {
            // At a sill it merges at, the parts it was found from are found
            // again with the bodies it meets (the parts of an earlier merge
            // split off and met the sill again), and so while its level
            // stands at the sill it merged at.
            let parts = std::mem::replace(&mut b.seeds, vec![s]);
            if (excess > 0 && matches!(shape.cap, Some(Cap::Contact { .. })))
                || b.parts_until != i64::MIN
                || frontier
                || unloaded
                // A loader has no old ownership from which to recover
                // retained components. Keep multiple component anchors
                // on its first refresh, even if the missing gap is no
                // longer visited. A single component needs only its
                // pool seed: its lowest held water can be elsewhere.
                || restored_parts
            {
                b.seeds.extend(parts.into_iter().filter(|p| *p != s));
            }
        }
        // 8. Held water whose anchor dried and that meets none of the
        //    body's other water leaves as its own body (one that still meets
        //    it stays). Held water with air at an opening over the level (its
        //    intake surfaced) is found at the end of the tick
        //    (`Bodies::find_broken`).
        let mut shape = shape;
        let mut rd = Reader::with_held(world, water, cols);
        let mut detached = false;
        let mut kept = Vec::with_capacity(shape.held.len());
        for h in std::mem::take(&mut shape.held) {
            if h.anchor != i32::MIN
                && (h.anchor as i64) * F >= level
                && !shape::touches_rest(&b.owned, &h)
            {
                let cells = both(&h.cells, &b.owned);
                if !cells.is_empty() {
                    self.split_off(&mut b, cells);
                    detached = true;
                }
                continue;
            }
            kept.push(h);
        }
        shape.held = kept;
        b.shape = shape;
        if cleared > 0 || detached {
            self.dirty.insert(b.id);
        }
        // 9. Over the cap: merge at the sill, spill, or wait.
        if excess > 0 {
            match b.shape.cap {
                // At a sill: into a body under it, or merged with all there
                // (`sill.rs`).
                Some(Cap::Contact { .. }) => {
                    if above.is_empty() {
                        match self.sill_take_in(b) {
                            None => {
                                self.visited += rd.reads * 512;
                                return;
                            }
                            Some(back) => b = back,
                        }
                    }
                    b = self.at_sill(b, excess, ledger);
                    if b.excess == 0 && !above.is_empty() {
                        // Run into a lower body: the water over the cap
                        // went with the excess.
                        let writes: Writes =
                            above.iter().map(|(k, m)| (*k, ([0; 8], *m))).collect();
                        self.visited += rd.reads * 512;
                        drop(rd);
                        write::apply(world, water, &writes, &mut b.owned, changed);
                        rd = Reader::with_held(world, water, cols);
                        b.written = count(&b.owned);
                        self.dirty.insert(b.id);
                    }
                }
                // Over the rim: the excess leaves at the spill point and
                // falls from there through a stream, into the body or onto
                // the floor it meets after the fall time.
                Some(Cap::Spill { at }) if !b.infinite => {
                    self.spill(&mut rd, &mut b, at, excess, stood)
                }
                Some(Cap::Explored) => {
                    self.dirty.insert(b.id);
                }
                Some(Cap::Sealed) => {
                    // Full to its ceiling with no way out: water displaced
                    // by a solid edit is deleted and booked rather than
                    // overwriting solid voxels.
                    let gone = excess.min(b.displaced);
                    b.volume -= gone;
                    b.excess -= gone;
                    ledger.displaced += gone;
                }
                _ => {}
            }
        }
        b.displaced = 0;
        // 10. What it reports, unless the next round finds it again in full
        //     (a merge at a sill).
        b.full = false;
        if !self.refinds(&b) {
            let (outlets, n) = shape::outlets(&mut rd, &b.owned, &b.shape, b.level, OUTLETS_LISTED);
            b.outlets_revision = b.outlets_revision.wrapping_add(1);
            b.outlets = outlets;
            b.outlet_count = n;
        }
        self.visited += rd.reads * 512;
        b.patched = false;
        b.changed.clear();
        // 11. A body with nothing left goes.
        if b.written == 0 && b.volume <= 0 && !b.bed {
            ledger.basins += b.volume;
            return;
        }
        self.index_body(&mut b);
        self.list.insert(b.id, b);
    }
}
