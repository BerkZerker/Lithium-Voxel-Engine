//! The columns' side of parking (`core/park.rs`): the chunks their
//! moving water is in, the water of chunks outside the window taken out
//! to park, and the tiles of chunks that loaded since they were built
//! rebuilt (they read those chunks as walls).

use glam::IVec3;

use super::geom::TILE_VOX;
use super::tile::voxel;
use super::{Columns, F};
use crate::state::Key;

/// Level 0 chunk side, voxels.
const CHUNK: i32 = 64;

impl Columns {
    /// Push the chunk (z, y, x) of every wet span's floor and water top
    /// of every tile not frozen (baked flows are steady and hold nothing)
    /// that `keep` takes onto `out`, in tile order, a tile's chunks once
    /// (the caller sorts).
    pub(crate) fn moving_chunks(&self, keep: impl Fn(Key) -> bool, out: &mut Vec<Key>) {
        for (k, t) in self.tiles.iter().filter(|(_, t)| !t.frozen) {
            let (cz, cx) = (
                (k.0 * TILE_VOX).div_euclid(CHUNK),
                (k.1 * TILE_VOX).div_euclid(CHUNK),
            );
            let first = out.len();
            for s in t.cells.iter().flatten().filter(|s| s.volume > 0) {
                let lo = s.floor.div_euclid(CHUNK);
                let top = ((s.level - 1).div_euclid(F) as i32).max(s.floor);
                let hi = top.div_euclid(CHUNK);
                for cy in lo..=hi {
                    let c = (cz, cy, cx);
                    if !out[first..].contains(&c) && keep(c) {
                        out.push(c);
                    }
                }
            }
        }
    }

    /// The frozen tiles with a wet span in a chunk `out` takes (frozen
    /// columns the window left), in key order.
    pub(crate) fn frozen_out(&self, out: impl Fn(Key) -> bool) -> Vec<super::tile::TKey> {
        self.tiles
            .iter()
            .filter(|(_, t)| t.frozen)
            .filter(|(k, t)| {
                let (cz, cx) = (
                    (k.0 * TILE_VOX).div_euclid(CHUNK),
                    (k.1 * TILE_VOX).div_euclid(CHUNK),
                );
                t.cells.iter().flatten().filter(|s| s.volume > 0).any(|s| {
                    let top = ((s.level - 1).div_euclid(F) as i32).max(s.floor);
                    (s.floor.div_euclid(CHUNK)..=top.div_euclid(CHUNK)).any(|cy| out((cz, cy, cx)))
                })
            })
            .map(|(k, _)| *k)
            .collect()
    }

    /// Take every wet span whose floor lies in a chunk `parks` names out
    /// of the columns (tiles not frozen, in key order): `(voxel, fill)`
    /// per span go to `out`, the voxel the lowest open voxel of its floor
    /// layer (sub-column bit order).
    pub(crate) fn park_spans(&mut self, parks: impl Fn(Key) -> bool, out: &mut Vec<(IVec3, i64)>) {
        let first = out.len();
        for (k, t) in self.tiles.iter().filter(|(_, t)| !t.frozen) {
            let (cz, cx) = (
                (k.0 * TILE_VOX).div_euclid(CHUNK),
                (k.1 * TILE_VOX).div_euclid(CHUNK),
            );
            for (c, spans) in t.cells.iter().enumerate() {
                for s in spans.iter().filter(|s| s.volume > 0) {
                    let Some(&m) = s.masks.first() else {
                        // A coarse span has no voxels of its own.
                        continue;
                    };
                    if m == 0 || !parks((cz, s.floor.div_euclid(CHUNK), cx)) {
                        continue;
                    }
                    let v = voxel(*k, c as u8, m.trailing_zeros(), s.floor);
                    out.push((v, s.volume));
                }
            }
        }
        for e in &mut out[first..] {
            e.1 = self.drain(e.0, e.1);
        }
    }

    /// Mark the tiles built while a chunk they read was not loaded, and
    /// that chunk is loaded now, for a rebuild (they read it as a wall:
    /// the streamer had not brought it yet, or it was outside the
    /// window). Only those tiles look at the world.
    pub(crate) fn touch_loaded(&mut self, world: &lithium_core::World) {
        let mut loaded: Vec<IVec3> = Vec::new();
        for (k, inputs) in &self.geometry_inputs {
            inputs.newly_loaded(world, *k, &mut loaded);
        }
        loaded.sort_unstable_by_key(|c| (c.z, c.y, c.x));
        loaded.dedup();
        for c in loaded {
            self.touch_chunk(c);
        }
    }

    /// Mark the tiles over level 0 chunk `c` for a rebuild.
    fn touch_chunk(&mut self, c: IVec3) {
        let base = c * 8;
        let mut bricks = [IVec3::ZERO; 32];
        let mut i = 0;
        for by in 0..8 {
            for (bx, bz) in [(0, 0), (4, 0), (0, 4), (4, 4)] {
                bricks[i] = base + IVec3::new(bx, by, bz);
                i += 1;
            }
        }
        self.touch(bricks);
    }
}
