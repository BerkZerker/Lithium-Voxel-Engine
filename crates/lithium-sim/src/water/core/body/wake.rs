//! Hand-offs with the columns on the body side (water-math §24): a snapped
//! group of column water becomes a body ([`Bodies::adopt`]), and a woken
//! part of a body leaves it for the columns ([`Bodies::wake`]).

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;

use crate::water::core::column::geom::TILE_VOX;
use crate::water::core::column::tile::{TKey, tile_of};

use super::cells::{F, both, take_out, top_y, union};
use super::flood::{
    BKey, Cells, Held, Reader, bkey, count, flood3, has, insert, lowest, minus, unbkey,
};
use super::shape;
use super::write::{self, Writes};
use super::{Bodies, Body};

/// Water a wake cleared from a body, for the columns to take.
#[derive(Debug, Clone, Default)]
pub(crate) struct Woken {
    /// The voxels cleared.
    pub(crate) cells: Cells,
    /// The layer its level was inside of and the fill each of that
    /// layer's voxels held (the others held a full voxel each).
    pub(crate) top: Option<(i32, i64)>,
    /// The fill the body gave up: what the voxels held, or less when the
    /// body held less (its volume moved since its level was written), or
    /// all it held when none of its water is left.
    pub(crate) fill: i64,
}

impl Woken {
    /// Fill the voxels held at the body's level.
    pub(crate) fn nominal(&self) -> i64 {
        let n = count(&self.cells) as i64;
        match self.top {
            Some((y, part)) => {
                let t = layer_count(&self.cells, y);
                (n - t) * F + t * part
            }
            None => n * F,
        }
    }
}

/// Voxels of `cells` in layer `y`.
fn layer_count(cells: &Cells, y: i32) -> i64 {
    cells
        .iter()
        .filter(|(k, _)| k.1 == y >> 3)
        .map(|(_, m)| super::flood::row(m, y & 7).count_ones() as i64)
        .sum()
}

/// Water placed on a body joins it when it would raise the body's level by
/// less than this (fill units: one voxel). Under a voxel the body shows the
/// rise as it is (its level moves inside its top layer or into the next),
/// and a ring and spray show the drop; the columns are for more than a body
/// can show as a level, a dam's worth.
const JOIN_RISE: i64 = F;

/// A placement that joined its body: the body, the voxel the command first
/// wrote beside its water, the placed fill and the speed of its splash
/// (mm/s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Joined {
    pub(crate) id: u32,
    pub(crate) at: IVec3,
    pub(crate) fill: i64,
    pub(crate) speed_mm_s: u32,
}

impl Body {
    /// Whether `fill` more would raise its level by less than [`JOIN_RISE`]
    /// and fit its region.
    fn takes_placed(&self, fill: i64) -> bool {
        if self.infinite || self.shape.counts.is_empty() {
            return false;
        }
        let held = self.held_voxels() as i64 * F;
        let (now, _) = self.shape.level_of(self.volume - held);
        let (after, excess) = self.shape.level_of(self.volume - held + fill);
        excess == 0 && after - now < JOIN_RISE
    }
}

impl Bodies {
    /// Judge the commands' placements beside bodies (`placed_at`), body by
    /// body in id order: the placed water connected to a body's places (the
    /// loose placed water of this tick's commands) joins the body when it
    /// would raise its level by less than [`JOIN_RISE`]: cleared from the
    /// world through the water's change source, its fill added to the
    /// body's volume (the settle's refresh or relevel moves the level). Any
    /// other placement wakes the body at its places as a command's write
    /// does. The joined, for their splash; the bricks written go to
    /// `changed`.
    pub(crate) fn join_placed(
        &mut self,
        world: &mut World,
        water: u8,
        changed: &mut Vec<IVec3>,
    ) -> Vec<Joined> {
        let at = std::mem::take(&mut self.placed_at);
        if at.is_empty() {
            return Vec::new();
        }
        let mut by_body: std::collections::BTreeMap<u32, Vec<IVec3>> = Default::default();
        for &(id, v) in &at {
            by_body.entry(id).or_default().push(v);
        }
        let cap = self.cells_cap();
        let mut joined = Vec::new();
        for (id, points) in by_body {
            // The placed water at its places, a component each.
            let mut water_in = Cells::new();
            let mut over = false;
            for &v in &points {
                if has(&water_in, v) || !has(&self.placed, v) {
                    continue;
                }
                let mut seed = Cells::new();
                insert(&mut seed, v);
                let placed = &self.placed;
                let (c, o) = flood3(&seed, cap, &mut |gb| {
                    placed.get(&bkey(gb)).copied().unwrap_or([0; 8])
                });
                over |= o;
                union(&mut water_in, &c);
            }
            let fill = count(&water_in) as i64 * F;
            let joins =
                !over && fill > 0 && self.list.get(&id).is_some_and(|b| b.takes_placed(fill));
            if !joins {
                if fill > 0 {
                    self.woken_at.extend(points.iter().map(|&v| (id, v)));
                }
                continue;
            }
            let writes: Writes = water_in.iter().map(|(k, m)| (*k, ([0; 8], *m))).collect();
            let mut none = Cells::new();
            let (_, cleared) = write::apply(world, water, &writes, &mut none, changed);
            take_out(&mut self.loose, &water_in);
            take_out(&mut self.placed, &water_in);
            let fill = cleared as i64 * F;
            self.add_fill(id, fill);
            // The splash of water falling half the placement's height
            // onto the place (its middle): v = sqrt(2 g h), mm/s.
            let at = points[0];
            let top = top_y(&water_in).unwrap_or(at.y);
            let h_mm = (top - at.y + 1).max(0) as u64 * 1000 / 32;
            joined.push(Joined {
                id,
                at,
                fill,
                speed_mm_s: (2 * 9810 * h_mm).isqrt() as u32,
            });
        }
        joined
    }

    /// A new body of the world's water voxels `owned` (just written)
    /// holding `fill`, refreshed at the next settle (where it merges with
    /// what its water touches). Returns its id.
    pub(crate) fn adopt(&mut self, owned: Cells, fill: i64) -> u32 {
        let id = self.take_id();
        let lo = lowest(&owned).unwrap_or(IVec3::ZERO);
        let mut b = Body::new(id, vec![lo], fill);
        b.written = count(&owned);
        b.owned = owned;
        self.index_body(&mut b);
        self.dirty.insert(id);
        self.list.insert(id, b);
        id
    }

    /// Set each tile of `tiles` (column tiles, all 0) to the water voxels
    /// body `id` owns in it (held water aside, which never wakes).
    pub(crate) fn tile_voxels(&self, id: u32, tiles: &mut BTreeMap<TKey, u64>) {
        let Some(b) = self.list.get(&id) else {
            return;
        };
        let held: u64 = b.shape.held.iter().map(|h| h.count).sum();
        if b.infinite {
            for (t, n) in tiles.iter_mut() {
                for (_, m) in sea_tile(b, *t) {
                    *n += m.iter().map(|w| w.count_ones() as u64).sum::<u64>();
                }
            }
        } else {
            for (k, m) in &b.owned {
                if let Some(n) = tiles.get_mut(&tile_of(unbkey(*k) * 8)) {
                    *n += m.iter().map(|w| w.count_ones() as u64).sum::<u64>();
                }
            }
        }
        if held > 0 {
            for h in &b.shape.held {
                for (k, m) in &h.cells {
                    if let Some(n) = tiles.get_mut(&tile_of(unbkey(*k) * 8)) {
                        *n = n.saturating_sub(m.iter().map(|w| w.count_ones() as u64).sum());
                    }
                }
            }
        }
    }

    /// Clear body `id`'s water in the column `tiles` from the world for the
    /// columns: its volume gives up what those voxels held at its level (a
    /// voxel of the layer the level is inside of holds the level's part of
    /// it) and their share of what its volume differs from its voxels by
    /// (water booked since its level was written). A sea gives what the
    /// voxels held and is not refreshed (the columns it wakes into link to
    /// it through its outlets, `sea.rs`). Unknown bodies never wake. The
    /// bricks written go to `changed`.
    pub(crate) fn wake(
        &mut self,
        world: &mut World,
        water: u8,
        id: u32,
        tiles: &BTreeSet<TKey>,
        changed: &mut Vec<IVec3>,
    ) -> Option<Woken> {
        let b = self.list.get_mut(&id)?;
        let mut cells = Cells::new();
        if b.infinite {
            for t in tiles {
                cells.extend(sea_tile(b, *t).map(|(k, m)| (*k, *m)));
            }
        } else {
            for (k, m) in &b.owned {
                if tiles.contains(&tile_of(unbkey(*k) * 8)) {
                    cells.insert(*k, *m);
                }
            }
        }
        // Held water (a full tube over a crest, a flooded passage above its
        // entry) stays: it is under pressure, which columns do not carry,
        // and its openings drain it as the body's outlets.
        for h in &b.shape.held {
            cells = minus(&cells, &h.cells);
        }
        if cells.is_empty() {
            return None;
        }
        let (ly, part) = (b.level.div_euclid(F) as i32, b.level.rem_euclid(F));
        let top = (part > 0).then_some((ly, part));
        // A sea's whole water is not counted (a walk of it).
        let (n_all, nominal_all) = if b.infinite {
            (0, 0)
        } else {
            let n_all = count(&b.owned) as i128;
            let n_top = top.map_or(0, |_| layer_count(&b.owned, ly)) as i128;
            (n_all, (n_all - n_top) * F as i128 + n_top * part as i128)
        };
        let writes: Writes = cells.iter().map(|(k, m)| (*k, ([0; 8], *m))).collect();
        write::apply(world, water, &writes, &mut b.owned, changed);
        b.found_in = 0;
        let cleared = minus(&cells, &b.owned);
        let mut woken = Woken {
            cells: cleared,
            top,
            fill: 0,
        };
        if b.infinite {
            // A sea's voxels are the world's water and nothing more (its
            // balance is 0): each gives a full voxel.
            let n = count(&woken.cells);
            woken.top = None;
            woken.fill = n as i64 * F;
            b.written -= n;
            #[cfg(test)]
            assert_eq!(b.written, count(&b.owned), "a sea's voxels written");
            return Some(woken);
        }
        woken.fill = if b.owned.is_empty() {
            // Nothing of it is left: all of it goes (the rounding under
            // its level too, which would stand as a layer of its own).
            b.volume.max(0)
        } else {
            let n = count(&woken.cells) as i128;
            let share = (b.volume as i128 - nominal_all) * n / n_all.max(1);
            (woken.nominal() + share as i64).clamp(0, b.volume.max(0))
        };
        b.volume -= woken.fill;
        b.written = count(&b.owned);
        b.changed.extend(woken.cells.keys().map(|k| (k.0, k.2)));
        self.dirty.insert(id);
        Some(woken)
    }

    /// Clear body `id`'s held groups whose intake [`surfaced`] from the
    /// world for the columns, which drain them (a siphon stops when its
    /// intake surfaces). Each voxel gives up a full voxel of the body's
    /// volume (held water stands full). The bricks written go to `changed`.
    ///
    /// [`surfaced`]: super::shape::surfaced
    pub(crate) fn wake_held(
        &mut self,
        world: &mut World,
        water: u8,
        id: u32,
        changed: &mut Vec<IVec3>,
    ) -> Option<Woken> {
        let b = self.list.get_mut(&id).filter(|b| !b.infinite)?;
        let mut cells = Cells::new();
        for h in b.shape.held.iter().filter(|h| h.surfaced) {
            union(&mut cells, &both(&h.cells, &b.owned));
        }
        b.shape.held.retain(|h| !h.surfaced);
        if cells.is_empty() {
            return None;
        }
        let writes: Writes = cells.iter().map(|(k, m)| (*k, ([0; 8], *m))).collect();
        write::apply(world, water, &writes, &mut b.owned, changed);
        b.found_in = 0;
        let cleared = minus(&cells, &b.owned);
        let fill = if b.owned.is_empty() {
            b.volume.max(0)
        } else {
            (count(&cleared) as i64 * F).clamp(0, b.volume.max(0))
        };
        b.volume -= fill;
        b.written = count(&b.owned);
        b.changed.extend(cleared.keys().map(|k| (k.0, k.2)));
        self.dirty.insert(id);
        Some(Woken {
            cells: cleared,
            top: None,
            fill,
        })
    }

    /// Find again, from the state now, every held group whose intake
    /// [`surfaced`], for the next wake: at the end of every tick, settle
    /// and restore, so the broken set at a tick boundary is a function of
    /// that boundary's state alone (a load, which finds every body again,
    /// finds the same set; the water outside a held group, the columns' or
    /// another body's, moves without refreshing its body). The reference
    /// level is the body's, or for a body with no free surface the water's
    /// at its intake ([`pressed`]). `cols` is where the columns hold water.
    ///
    /// [`surfaced`]: super::shape::surfaced
    /// [`pressed`]: super::shape::pressed
    pub(crate) fn find_broken(&mut self, world: &World, water: u8, cols: Held<'_>) {
        self.broken.clear();
        let mut rd = Reader::with_held(world, water, cols);
        for b in self.list.values_mut() {
            if b.infinite || b.shape.held.is_empty() {
                continue;
            }
            let no_surface = b.shape.counts.is_empty();
            for h in &mut b.shape.held {
                h.surfaced = false;
                let under = if no_surface {
                    shape::pressed(&mut rd, &b.owned, h)
                } else {
                    b.level
                };
                if shape::surfaced(&mut rd, h, under) {
                    h.surfaced = true;
                    self.broken.insert(b.id);
                }
            }
        }
    }
}

/// Sea `b`'s water bricks in column tile `t`, found by its brick columns (a
/// dig beside a sea walked all its water, 300, 000 bricks, a walk per tile
/// count and wake).
fn sea_tile(b: &Body, t: TKey) -> impl Iterator<Item = (&BKey, &[u64; 8])> {
    let per = TILE_VOX / 8;
    let cols =
        (0..per).flat_map(move |dz| (0..per).map(move |dx| (t.0 * per + dz, t.1 * per + dx)));
    let found = cols
        .filter_map(move |c| b.cols.get(&c).map(|&(y0, y1)| (c, y0, y1)))
        .flat_map(move |(c, y0, y1)| {
            (y0..=y1).filter_map(move |y| b.owned.get_key_value(&(c.0, y, c.1)))
        });
    #[cfg(test)]
    {
        let all: Vec<_> = b
            .owned
            .iter()
            .filter(|(k, _)| tile_of(unbkey(**k) * 8) == t)
            .collect();
        let mut by_cols: Vec<_> = found.clone().collect();
        by_cols.sort_unstable();
        assert_eq!(by_cols, all, "a sea's bricks in tile {t:?} by its columns");
    }
    found
}
