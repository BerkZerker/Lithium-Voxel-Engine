//! Brick-granular edit propagation (§4.5): after a brush edit, rebuild
//! only the coarse bricks above the level 0 bricks that changed instead
//! of whole coarse chunks. A radius 2 m sphere touches about 500 level 0
//! bricks, about 125 level 1 bricks and a few dozen above; rebuilding the
//! ~8 whole coarse chunks around it (4k bricks, all re-uploaded) cost 3 ms.

use glam::IVec3;
use rayon::prelude::*;

use crate::brick::{Brick, BrickEdit};
use crate::consts::brick_index_v;
use crate::edit::ChunkRange;
use crate::lod::octant;
use crate::refs::{BrickRef, BrickRefKind, ChunkRef, ChunkRefKind};
use crate::world::{World, WorldError};

/// What propagation wrote since the world was made: the counter the
/// offscreen bench reads per tick. Presentation bookkeeping, never state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PropagationStats {
    /// Coarse bricks propagation wrote. Each is marked for GPU upload and
    /// noted as a changed brick (the light store and the radiance cache
    /// forget it), as every window write is.
    pub coarse_written: u64,
}

/// Propagation's reused buffer and its counters (`World::propagation`).
#[derive(Debug, Clone, Default)]
pub(crate) struct PropagationScratch {
    /// The per-level coarse brick list of `propagate_changed_from`.
    coarse: Vec<IVec3>,
    /// A level's rebuilt coarse bricks that changed, computed in parallel
    /// before they are written in order.
    rebuilt: Vec<Option<Rebuilt>>,
    stats: PropagationStats,
}

/// Fewest coarse bricks of a level computed in parallel (below, the
/// pool's start costs more than it saves).
const PARALLEL_MIN: usize = 64;

/// A coarse brick rebuilt from the level below: its chunk and the
/// rewrite.
#[derive(Debug, Clone)]
pub(crate) struct Rebuilt {
    chunk: IVec3,
    edit: BrickEdit,
}

/// Where the coarse brick `gb` (global brick coord at `level`) gets its
/// data from, if it can be rebuilt brick by brick.
pub(crate) enum CoarseSource {
    /// The fine chunk is unloaded or outside the fine window: leave it.
    Skip,
    /// The coarse chunk is outside its window: nothing to write at this
    /// level.
    Outside,
    /// The coarse chunk itself is unloaded in a world without a chunk
    /// base: rebuild it whole from its fine children (if they are
    /// loaded). Nothing else could ever make it show the edit.
    WholeChunk(IVec3),
    /// The coarse chunk itself is unloaded in a world with a chunk base:
    /// leave it; the streamer derives it from level 0 when it loads, so
    /// its content does not depend on what was loaded when the edit
    /// happened.
    Derived(IVec3),
    /// Rebuild the brick from fine chunk `fine_chunk`.
    Brick {
        /// Coarse chunk coordinate.
        chunk: IVec3,
        /// Fine chunk holding the 2x2x2 source bricks.
        fine_chunk: IVec3,
    },
}

/// The coarse brick ranges above a level 0 brick range, one per coarser
/// level (`ranges[i]` is level `i + 1`).
pub(crate) fn coarse_brick_ranges(
    bmin: IVec3,
    bmax: IVec3,
    levels: usize,
) -> impl Iterator<Item = (usize, ChunkRange)> {
    (1..levels).map(move |l| {
        (
            l,
            ChunkRange {
                min: bmin >> l as i32,
                max: bmax >> l as i32,
            },
        )
    })
}

impl World {
    /// Classify coarse brick `gb` at `level` (>= 1) for propagation.
    pub(crate) fn coarse_source(&self, level: usize, gb: IVec3) -> CoarseSource {
        self.coarse_source_if(level, gb, false)
    }

    /// [`World::coarse_source`], treating an unloaded fine chunk inside its
    /// window as loaded when `fine_will_load` (it is about to be rebuilt
    /// whole by the same propagation, so the brick above it will be
    /// rebuilt too: what the undo snapshot must foresee).
    pub(crate) fn coarse_source_if(
        &self,
        level: usize,
        gb: IVec3,
        fine_will_load: bool,
    ) -> CoarseSource {
        let chunk = gb >> 3;
        let coarse = &self.levels[level];
        if !coarse.contains(chunk) {
            return CoarseSource::Outside;
        }
        let fine = &self.levels[level - 1];
        let fine_chunk = gb >> 2;
        if !fine.contains(fine_chunk)
            || (fine.chunk_ref(fine_chunk) == ChunkRef::UNLOADED && !fine_will_load)
        {
            return CoarseSource::Skip;
        }
        if coarse.chunk_ref(chunk) == ChunkRef::UNLOADED {
            return if self.edited.has_chunk_base() {
                CoarseSource::Derived(chunk)
            } else {
                CoarseSource::WholeChunk(chunk)
            };
        }
        CoarseSource::Brick { chunk, fine_chunk }
    }

    /// Rebuild, at every coarser level, the bricks above level 0 global
    /// brick coords `bmin..=bmax` (any-rule, like
    /// [`World::downsample_region`]); see [`World::propagate_changed`].
    pub fn propagate_bricks(&mut self, bmin: IVec3, bmax: IVec3) -> Result<(), WorldError> {
        let all = ChunkRange {
            min: bmin,
            max: bmax,
        };
        self.propagate_changed(all.iter().collect())
    }

    /// Rebuild the coarse bricks above the level 0 bricks `changed`
    /// (global brick coords), level by level, continuing upwards only
    /// from coarse bricks that changed in turn. Unchanged bricks are not
    /// rewritten. A coarse chunk that is itself unloaded is left to the
    /// streamer, which derives it by the same rule when it loads; in a
    /// world without a chunk base it is rebuilt whole when its fine
    /// children are loaded.
    ///
    /// Rebuilt coarse bricks are the any-rule downsample of the finer
    /// level, which differs slightly from what the generator produces at
    /// that level (e.g. grass blades), so rebuilding only what changed
    /// keeps that seam to the brush's footprint.
    pub fn propagate_changed(&mut self, mut changed: Vec<IVec3>) -> Result<(), WorldError> {
        self.propagate_changed_from(0, &mut changed)
    }

    /// [`World::propagate_changed`] with the caller's buffer, which is
    /// used as scratch and left empty (the simulation's tick reuses it:
    /// no allocation per change).
    pub fn propagate_changed_in(&mut self, changed: &mut Vec<IVec3>) -> Result<(), WorldError> {
        let r = self.propagate_changed_from(0, changed);
        changed.clear();
        r
    }

    /// [`World::propagate_changed`] from the bricks `changed` (global
    /// brick coords) of level `from`, into the levels above it.
    pub fn propagate_changed_from(
        &mut self,
        from: usize,
        changed: &mut Vec<IVec3>,
    ) -> Result<(), WorldError> {
        let mut coarse = std::mem::take(&mut self.propagation.coarse);
        let mut rebuilt = std::mem::take(&mut self.propagation.rebuilt);
        let r = self.propagate_levels(from, changed, &mut coarse, &mut rebuilt);
        coarse.clear();
        rebuilt.clear();
        self.propagation.coarse = coarse;
        self.propagation.rebuilt = rebuilt;
        r
    }

    /// The counters of what propagation wrote.
    pub fn propagation_stats(&self) -> PropagationStats {
        self.propagation.stats
    }

    /// The 8 bricks of fine chunk `fine_chunk` (at `fine_level`) under
    /// coarse brick `gb`, in octant order: [`World::brick_ref`] of each,
    /// with the chunk looked up once instead of eight times.
    #[inline]
    fn fine_refs(&self, fine_level: usize, fine_chunk: IVec3, gb: IVec3) -> [BrickRef; 8] {
        let base = ((gb * 2) & 7).as_uvec3();
        let index = |s: usize| brick_index_v(base + octant(s as u32));
        match self.chunk_ref(fine_level, fine_chunk).kind() {
            ChunkRefKind::Pool(ci) => {
                let bricks = &self.chunk_data(ci).bricks;
                std::array::from_fn(|s| bricks[index(s)])
            }
            ChunkRefKind::Uniform(m) => [BrickRef::uniform(m); 8],
            ChunkRefKind::Empty | ChunkRefKind::Unloaded => [BrickRef::EMPTY; 8],
        }
    }

    /// Coarse brick `gb` of `level` rebuilt from its fine bricks; `None`
    /// when it is not rebuilt brick by brick or does not change. A read of
    /// the world only.
    fn rebuilt_brick(&self, level: usize, gb: IVec3) -> Option<Rebuilt> {
        let CoarseSource::Brick { chunk, fine_chunk } = self.coarse_source(level, gb) else {
            return None;
        };
        let refs = self.fine_refs(level - 1, fine_chunk, gb);
        let mut new = Brick::EMPTY;
        match self.coarse_brick(&refs, &mut new).kind() {
            BrickRefKind::Empty => new = Brick::EMPTY,
            BrickRefKind::Uniform(m) => new = Brick::filled(m),
            BrickRefKind::Pool(_) => {}
        }
        let bi = brick_index_v((gb & 7).as_uvec3());
        let old = self.expand_brick(self.brick_ref(level, chunk, bi));
        BrickEdit::of(old, new).map(|edit| Rebuilt { chunk, edit })
    }

    fn propagate_levels(
        &mut self,
        from: usize,
        changed: &mut Vec<IVec3>,
        coarse: &mut Vec<IVec3>,
        rebuilt: &mut Vec<Option<Rebuilt>>,
    ) -> Result<(), WorldError> {
        let mut last_whole = None;
        for level in from + 1..self.levels.len() {
            coarse.clear();
            coarse.extend(changed.iter().map(|&g| g >> 1));
            coarse.sort_unstable_by_key(|v| (v.z, v.y, v.x));
            coarse.dedup();
            changed.clear();
            // Many bricks and no coarse chunk to rebuild whole (that
            // writes the level while it is classified): every brick
            // computed in parallel from the level below, which this
            // level's writes leave alone, then written in order (a fire's
            // 3,600 changed bricks a tick took 4 ms on one thread).
            let parallel = coarse.len() >= PARALLEL_MIN
                && !coarse.iter().any(|&gb| {
                    matches!(self.coarse_source(level, gb), CoarseSource::WholeChunk(_))
                });
            if parallel {
                let world = &*self;
                coarse
                    .par_iter()
                    .map(|&gb| world.rebuilt_brick(level, gb))
                    .collect_into_vec(rebuilt);
                for (&gb, r) in coarse.iter().zip(rebuilt.iter()) {
                    let Some(r) = r else {
                        continue;
                    };
                    let bi = brick_index_v((gb & 7).as_uvec3());
                    self.store_edited_brick(level, r.chunk, bi, &r.edit)?;
                    changed.push(gb);
                    self.propagation.stats.coarse_written += 1;
                }
                continue;
            }
            for &gb in coarse.iter() {
                match self.coarse_source(level, gb) {
                    CoarseSource::Skip | CoarseSource::Derived(_) | CoarseSource::Outside => {}
                    CoarseSource::WholeChunk(c) => {
                        if last_whole != Some((level, c)) {
                            last_whole = Some((level, c));
                            self.downsample_region(level - 1, c * 2, c * 2 + 1)?;
                        }
                        changed.push(gb);
                    }
                    CoarseSource::Brick { chunk, fine_chunk } => {
                        let refs = self.fine_refs(level - 1, fine_chunk, gb);
                        let mut b = Brick::EMPTY;
                        match self.coarse_brick(&refs, &mut b).kind() {
                            BrickRefKind::Empty => b = Brick::EMPTY,
                            BrickRefKind::Uniform(m) => b = Brick::filled(m),
                            BrickRefKind::Pool(_) => {}
                        }
                        let bi = brick_index_v((gb & 7).as_uvec3());
                        if self.edit_brick(level, chunk, bi, |dst| *dst = b)? {
                            changed.push(gb);
                            self.propagation.stats.coarse_written += 1;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::testutil::Rng;
    use crate::testutil::mat::{DIRT, GRASS, STONE};
    use crate::{Edit, PackedChunk};
    use glam::{DVec3, UVec3, Vec3};

    fn world() -> World {
        let levels = (0..3)
            .map(|_| LevelConfig {
                dims: UVec3::splat(4),
                max_trace_distance: f32::INFINITY,
            })
            .collect();
        crate::testutil::world(WorldConfig::from_levels(levels))
    }

    /// Random terrain at level 0, downsampled to the coarser levels.
    fn terrain(seed: u64) -> World {
        let mut w = world();
        let mut rng = Rng(seed);
        for li in 0..3 {
            let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
            for c in coords {
                let p = if c.y < 0 {
                    PackedChunk::uniform(STONE)
                } else {
                    PackedChunk::empty()
                };
                w.insert_packed(li, c, &p).unwrap();
            }
        }
        for _ in 0..3000 {
            let v = IVec3::new(
                rng.below(256) as i32 - 128,
                rng.below(20) as i32 - 4,
                rng.below(256) as i32 - 128,
            );
            let m = [0, DIRT, GRASS][rng.below(3) as usize];
            w.set_voxel(0, v, m).unwrap();
        }
        w.propagate_edit(ChunkRange {
            min: IVec3::splat(-2),
            max: IVec3::splat(1),
        })
        .unwrap();
        w
    }

    #[test]
    fn brick_propagation_matches_whole_chunk_rebuild() {
        let edits = [
            Edit::Sphere {
                center: DVec3::new(0.7, 0.3, -1.1),
                radius: 2.0,
                material: 0,
            },
            Edit::Cylinder {
                center: DVec3::new(-1.0, 0.8, 1.5),
                axis: Vec3::Y,
                radius: 1.2,
                half_height: 1.0,
                material: DIRT,
            },
            Edit::Box {
                min: DVec3::new(2.0, -1.0, 2.0),
                max: DVec3::new(3.3, 0.6, 7.9),
                material: 0,
            },
        ];
        let mut a = terrain(11);
        let mut b = a.clone();
        for e in &edits {
            a.apply_edit_propagated(e).unwrap().unwrap();
            let r = b.apply_edit(e).unwrap().unwrap();
            b.propagate_edit(r).unwrap();
        }
        for li in 0..3 {
            for z in -128..128 {
                for y in -16..32 {
                    for x in -128..128 {
                        let v = IVec3::new(x, y, z);
                        assert_eq!(a.get_voxel(li, v), b.get_voxel(li, v), "L{li} {v}");
                    }
                }
            }
        }
        assert_eq!(a.bricks.used(), b.bricks.used());
    }
}
