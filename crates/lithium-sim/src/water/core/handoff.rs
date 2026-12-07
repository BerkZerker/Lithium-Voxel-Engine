//! The core's hand-offs between bodies and columns (water-math §24 and
//! §26): quiet column groups snap into bodies, and bodies wake into the
//! columns where commands, impacts or piled-up column water touch them, or
//! where held water's intake surfaced.

use glam::IVec3;
use lithium_core::World;

use super::fall::impulse::Splash;
use super::{WaterCore, body, column};

/// Body voxels a tick's wakes turn into column water at most, past the
/// tiles of the places themselves (which wake whatever they hold): 131,072
/// voxels, 32 m³. The rest of a wake waits for the next ticks, nearest the
/// players first, so a large body woken at once (a sea drained through a
/// hole, a deep lake struck by a blast) leaves for the columns tile by
/// tile.
pub const WAKE_PER_TICK: u64 = 1 << 17;

impl WaterCore {
    /// The column groups ready to snap (every wet one when `all`) become
    /// bodies: their voxels written through the water's change source,
    /// their fill the new bodies' volumes. Whether any snapped.
    pub(super) fn snap(&mut self, world: &mut World, changed: &mut Vec<IVec3>, all: bool) -> bool {
        let Some(p) = self.fluids.of(self.liquid).map(|f| f.params) else {
            return false;
        };
        // Keep actual intake provenance across the prepared step. A fall
        // with positive water queued to this tile is physical input too.
        let feeding = self
            .feeding
            .iter()
            .copied()
            .chain(self.streams.list.values().filter_map(|stream| {
                if !stream.ring.iter().any(|&(_, fill, _)| fill > 0) {
                    return None;
                }
                match stream.arc.hit {
                    Some(super::fall::arc::Hit::Open(v)) => Some(v),
                    _ => None,
                }
            }));
        let snaps = self.columns.take_snaps(
            world,
            self.liquid,
            &p,
            &self.bodies,
            feeding,
            all,
            &mut self.ledger,
        );
        let any = !snaps.is_empty();
        for s in snaps {
            if let Some(id) = s.into {
                // A sheet too thin for a voxel joins its body.
                if !self.bodies.add_fill(id, s.fill) {
                    self.ledger.sea += s.fill;
                }
                continue;
            }
            let writes: body::write::Writes =
                s.cells.iter().map(|(k, m)| (*k, (*m, [0; 8]))).collect();
            let mut owned = body::flood::Cells::new();
            let mark = changed.len();
            body::write::apply(world, self.liquid, &writes, &mut owned, changed);
            self.columns.touch(changed[mark..].iter().copied());
            if owned.is_empty() {
                self.ledger.displaced += s.fill;
                continue;
            }
            self.bodies.adopt(owned, s.fill);
            self.columns.stats.snapped += 1;
        }
        any
    }

    /// Wake the bodies the journal's commands touched and those column
    /// water piled against: their water in the tiles around each place goes
    /// back to the columns, as does held water whose intake surfaced. A
    /// tick wakes at most [`WAKE_PER_TICK`] body voxels (the tiles nearest
    /// the players first, the first whatever it holds); the tiles past it
    /// wait in `Columns::wakes` for the next ticks, so a sea drained
    /// through a hole wakes a few tiles a tick.
    pub(super) fn wake(&mut self, world: &mut World, changed: &mut Vec<IVec3>) {
        let reach = self
            .fluids
            .of(self.liquid)
            .map_or(1, |f| f.params.wake_tiles) as i32;
        // Water placed on a body that it barely raises joins it: a splash
        // shows the drop instead of a wake.
        for j in self.bodies.join_placed(world, self.liquid, changed) {
            self.columns.splashes.push(Splash {
                at: j.at,
                fill: j.fill,
                speed_mm_s: j.speed_mm_s,
            });
        }
        // Held water whose intake surfaced drains as columns.
        for id in std::mem::take(&mut self.bodies.broken) {
            let Some(w) = self.bodies.wake_held(world, self.liquid, id, changed) else {
                continue;
            };
            let lost = self
                .columns
                .take_in(world, self.liquid, &self.bodies, &w, &mut self.ledger);
            self.ledger.displaced += lost;
            self.columns.stats.woken += 1;
            self.columns.stats.woken_voxels += super::body::flood::count(&w.cells);
        }
        // The tiles to wake: the columns' (within reach of their places
        // already) and those within reach of the commands' places.
        let mut at: std::collections::BTreeSet<(u32, column::tile::TKey)> =
            std::mem::take(&mut self.columns.wakes)
                .into_iter()
                .collect();
        // The tiles of the places themselves (a dig's every changed brick
        // beside the body) wake whole in this tick, whatever the budget.
        let mut placed = std::collections::BTreeSet::new();
        for (id, v) in std::mem::take(&mut self.bodies.woken_at) {
            let k = column::tile::tile_of(v);
            placed.insert((id, k));
            for dz in -reach..=reach {
                for dx in -reach..=reach {
                    at.insert((id, (k.0 + dz, k.1 + dx)));
                }
            }
        }
        if at.is_empty() {
            return;
        }
        // The body voxels in each, the places' tiles first, then nearest
        // the players (then id and key order), up to the budget.
        let mut voxels: std::collections::BTreeMap<u32, std::collections::BTreeMap<_, u64>> =
            Default::default();
        for &(id, k) in &at {
            voxels.entry(id).or_default().insert(k, 0);
        }
        for (id, tiles) in voxels.iter_mut() {
            self.bodies.tile_voxels(*id, tiles);
        }
        let mut order: Vec<(bool, i64, u32, column::tile::TKey, u64)> = voxels
            .iter()
            .flat_map(|(&id, tiles)| {
                tiles
                    .iter()
                    .filter(|&(_, &n)| n > 0)
                    .map(move |(&k, &n)| (id, k, n))
            })
            .map(|(id, k, n)| {
                let d = super::budget::tile_dist2(k, &self.anchors);
                (!placed.contains(&(id, k)), d, id, k, n)
            })
            .collect();
        order.sort_unstable();
        let mut by_body: std::collections::BTreeMap<u32, std::collections::BTreeSet<_>> =
            Default::default();
        let mut spent = 0u64;
        for (later, _, id, k, n) in order {
            if later && spent > 0 && spent + n > WAKE_PER_TICK {
                self.columns.wakes.push((id, k));
                continue;
            }
            spent += n;
            by_body.entry(id).or_default().insert(k);
        }
        self.columns.wakes.sort_unstable();
        for (id, tiles) in by_body {
            let Some(w) = self.bodies.wake(world, self.liquid, id, &tiles, changed) else {
                continue;
            };
            let lost = self
                .columns
                .take_in(world, self.liquid, &self.bodies, &w, &mut self.ledger);
            self.ledger.displaced += lost;
            self.columns.stats.woken += 1;
            self.columns.stats.woken_voxels += super::body::flood::count(&w.cells);
        }
    }
}
