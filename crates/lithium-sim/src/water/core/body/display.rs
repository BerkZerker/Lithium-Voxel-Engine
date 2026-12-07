//! A body's partial top layer as the world's display levels (water.md
//! "Bodies"): a body whose level stands inside a layer writes that layer
//! whole as `WATER` (the voxels follow `y * FILL < level`), and the share
//! of the layer its level reaches is the top voxels' display level in
//! `World::water_levels`, which the renderer cuts the surface at and
//! buoyancy counts as submerged.
//!
//! Derived from the bodies at the end of each tick, never saved or hashed
//! (presentation): a body's levels are written again only when what they
//! show changed (its top layer, the level's byte, its voxels or its index),
//! and a brick's page is built from every body in it, so bodies sharing a
//! brick never overwrite each other.

use std::collections::BTreeSet;

use lithium_core::World;
use lithium_core::consts::BRICK_VOXELS;

use super::flood::{BKey, row, unbkey};
use super::{Bodies, Body};

/// What a body's display levels were written for, and where.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shown {
    key: Option<Key>,
    bricks: Vec<BKey>,
}

/// (top layer, level byte, voxels, index revision).
type Key = (i32, u8, u64, u64);

/// Body `b`'s partial top layer and its level byte (`q / 256` of a
/// voxel, `1..=255`); `None` when its level stands at a layer's top (its
/// top voxels are full) or it is a sea.
pub(crate) fn top_level(b: &Body) -> Option<(i32, u8)> {
    let f = crate::water::FILL as i64;
    let r = b.level.rem_euclid(f);
    if b.infinite || r == 0 || b.written == 0 {
        return None;
    }
    let q = (r * 256 / f).clamp(1, 255) as u8;
    Some((b.level.div_euclid(f) as i32, q))
}

/// The bricks of body `b`'s top layer at `y`: its water voxels in its
/// region's rows there (held water stays full).
fn top_bricks(b: &Body, y: i32, out: &mut Vec<BKey>) {
    for &((bz, bx), m) in b.shape.rows(y) {
        let k = (bz, y >> 3, bx);
        if b.owned.get(&k).is_some_and(|o| row(o, y & 7) & m != 0) {
            out.push(k);
        }
    }
}

impl Bodies {
    /// Write the display levels of the bodies whose top layer changed
    /// since the last call, and clear those of bodies gone or now full
    /// to a layer's top. Work is per changed body's top layer: a lake at
    /// rest costs a comparison.
    pub(crate) fn show_levels(&mut self, world: &mut World) {
        let mut redo: BTreeSet<BKey> = BTreeSet::new();
        // Bodies gone (merged, dried, split away).
        let list = &self.list;
        self.shown.retain(|id, s| {
            let keep = list.contains_key(id);
            if !keep {
                redo.extend(s.bricks.iter().copied());
            }
            keep
        });
        let mut bricks = Vec::new();
        for b in self.list.values() {
            let top = top_level(b);
            let key = top.map(|(y, q)| (y, q, b.written, b.rev));
            let shown = self.shown.get(&b.id);
            if shown.is_some_and(|s| s.key == key) || (shown.is_none() && key.is_none()) {
                continue;
            }
            bricks.clear();
            if let Some((y, _)) = top {
                top_bricks(b, y, &mut bricks);
            }
            redo.extend(bricks.iter().copied());
            let s = self.shown.entry(b.id).or_default();
            redo.extend(s.bricks.iter().copied());
            s.key = key;
            s.bricks.clone_from(&bricks);
            if key.is_none() {
                self.shown.remove(&b.id);
            }
        }
        let mut page = [0u8; BRICK_VOXELS];
        for k in redo {
            page.fill(0);
            for id in self.index.get(&k).into_iter().flatten() {
                let Some(b) = self.list.get(id) else { continue };
                let Some((y, q)) = top_level(b) else { continue };
                if y >> 3 != k.1 {
                    continue;
                }
                let Some(o) = b.owned.get(&k) else { continue };
                let region = b
                    .shape
                    .rows(y)
                    .iter()
                    .find(|(c, _)| *c == (k.0, k.2))
                    .map_or(0, |r| r.1);
                let mut bits = row(o, y & 7) & region;
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    // Row bit `x + 8 z` to brick index `x + 8 y + 64 z`.
                    let (x, z) = (i & 7, i >> 3);
                    page[x + 8 * (y & 7) as usize + 64 * z] = q;
                }
            }
            world.set_water_levels(unbkey(k), &page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::{F, T, v, water};
    use lithium_core::materials::AIR;

    /// A pond 16 x 16 voxels, full to `y = -4`.
    fn pond() -> T {
        T::new(
            &[
                (v(-8, -12, -8), v(8, 0, 8), AIR),
                (v(-8, -12, -8), v(8, -4, 8), water()),
            ],
            2,
        )
    }

    #[test]
    fn a_partial_top_layer_shows_its_level_and_a_full_one_none() {
        let mut t = pond();
        t.tick();
        t.tick();
        let id = t.core.body_at(v(0, -6, 0)).expect("the pond").id();
        assert!(t.w.water_levels.is_empty(), "full to a layer's top");
        // Rain: three quarters of a layer over its 256 voxels.
        let add = 256 * F * 3 / 4;
        t.tick_after(|_, core| {
            assert!(core.add_fill(id, add));
            core.ledger_mut().commands -= add;
        });
        t.tick();
        let b = t.core.body(id).expect("the pond");
        assert_eq!(b.level(), -4 * F + 3 * F / 4);
        for p in [v(-8, -4, -8), v(0, -4, 0), v(7, -4, 7)] {
            assert_eq!(t.w.get_voxel(0, p), water(), "the layer written whole");
            assert_eq!(t.w.water_levels.level(p), 192, "three quarters at {p}");
        }
        assert_eq!(t.w.water_levels.level(v(0, -5, 0)), 0, "under it full");
        // The rest of the layer: full again, no level shown.
        let add = 256 * F / 4;
        t.tick_after(|_, core| {
            assert!(core.add_fill(id, add));
            core.ledger_mut().commands -= add;
        });
        t.tick();
        assert_eq!(t.core.body(id).expect("the pond").level(), -3 * F);
        assert_eq!(t.w.water_levels.level(v(0, -4, 0)), 0);
        assert!(t.w.water_levels.is_empty(), "the pages cleared");
    }
}
