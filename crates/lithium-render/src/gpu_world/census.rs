//! Whether the GPU mirror holds translucent voxels: the renderer binds the
//! `TRACE_TRANSLUCENT` pipeline variants only then, so a world without
//! translucent materials renders the same bytes at the same cost (as the
//! object variants).
//!
//! Counted as the uploads happen: a bit per brick slot whose voxels hold
//! a translucent material, per chunk slot the uniform translucent brick
//! references, per level the uniform translucent chunks in its table. A
//! slot keeps its count until it is uploaded again, so a freed slot
//! counts until reused (conservative: the variant may stay bound a little
//! longer, never too short). A palette change that touches the
//! translucent set marks everything stale until the next full upload.

use lithium_core::brick::BrickMaterials;
use lithium_core::refs::BrickRefKind;
use lithium_core::{Brick, ChunkData, refs::ChunkRefKind};

/// The ids of `mats` when known; debug builds check them against `b`
/// (a write path that kept a stale summary would show here).
pub(super) fn known_ids<'a>(b: &Brick, mats: &'a BrickMaterials) -> Option<&'a [u8]> {
    let ids = mats.ids()?;
    debug_assert_eq!(
        Some(ids),
        BrickMaterials::of(&b.voxels).ids(),
        "brick materials invariant: the summary matches the voxels"
    );
    Some(ids)
}

/// See the module docs.
#[derive(Debug, Default)]
pub(super) struct TranslucentCensus {
    /// Per material: translucent.
    lut: Vec<bool>,
    /// The palette has a translucent material at all (no scans without).
    any_material: bool,
    /// The palette changed under the counts.
    stale: bool,
    bricks: Vec<u64>,
    brick_count: u32,
    chunks: Vec<u16>,
    chunk_total: u32,
    levels: Vec<u32>,
}

impl TranslucentCensus {
    /// Take the palette's translucent set (`MaterialRegistry::
    /// translucent_set`). Returns whether it changed after uploads had
    /// been counted: the caller recounts the bricks; the chunk and table
    /// counts stay stale (conservative) until the next full upload.
    pub(super) fn set_palette(&mut self, set: [u64; 4]) -> bool {
        let lut: Vec<bool> = (0..256)
            .map(|m| (set[m >> 6] >> (m & 63)) & 1 != 0)
            .collect();
        if lut != self.lut {
            let counted = !self.lut.is_empty();
            self.stale = counted;
            self.lut = lut;
            self.any_material = set != [0; 4];
            return counted;
        }
        false
    }

    /// Forget every count (before a full upload).
    pub(super) fn clear(&mut self) {
        self.bricks.clear();
        self.brick_count = 0;
        self.chunks.clear();
        self.chunk_total = 0;
        self.levels.clear();
        self.stale = false;
    }

    /// Bricks `first..` were uploaded with `data`, whose materials are
    /// `mats` (scanned where unknown).
    pub(super) fn bricks(&mut self, first: u32, data: &[Brick], mats: &[BrickMaterials]) {
        if !self.any_material && self.brick_count == 0 {
            return;
        }
        let end = first as usize + data.len();
        if self.bricks.len() * 64 < end {
            self.bricks.resize(end.div_ceil(64), 0);
        }
        for (i, (b, mats)) in data.iter().zip(mats).enumerate() {
            let slot = first as usize + i;
            let has = self.any_material
                && match known_ids(b, mats) {
                    Some(ids) => ids.iter().any(|&m| self.lut[m as usize]),
                    None => b.voxels.iter().any(|&m| self.lut[m as usize]),
                };
            let (w, bit) = (slot >> 6, 1u64 << (slot & 63));
            let had = self.bricks[w] & bit != 0;
            if has != had {
                self.bricks[w] ^= bit;
                if has {
                    self.brick_count += 1;
                } else {
                    self.brick_count -= 1;
                }
            }
        }
    }

    /// Chunks `first..` were uploaded with `data`.
    pub(super) fn chunks(&mut self, first: u32, data: &[ChunkData]) {
        if !self.any_material && self.chunk_total == 0 {
            return;
        }
        let end = first as usize + data.len();
        if self.chunks.len() < end {
            self.chunks.resize(end, 0);
        }
        for (i, c) in data.iter().enumerate() {
            let n = if self.any_material {
                c.bricks
                    .iter()
                    .filter(
                        |r| matches!(r.kind(), BrickRefKind::Uniform(m) if self.lut[m as usize]),
                    )
                    .count() as u16
            } else {
                0
            };
            let old = std::mem::replace(&mut self.chunks[first as usize + i], n);
            self.chunk_total = self.chunk_total + n as u32 - old as u32;
        }
    }

    /// Level `li`'s table was written as the GPU entries `entries` (the
    /// traced box only: chunks of a simulation margin are masked).
    pub(super) fn table_entries(&mut self, li: usize, entries: &[u32]) {
        if self.levels.len() <= li {
            self.levels.resize(li + 1, 0);
        }
        self.levels[li] = if self.any_material {
            entries
                .iter()
                .filter(|&&e| {
                    matches!(super::chunk_ref_of_gpu_entry(e).kind(),
                        ChunkRefKind::Uniform(m) if self.lut[m as usize])
                })
                .count() as u32
        } else {
            0
        };
    }

    /// One entry of level `li`'s table changed from GPU entry `old` to
    /// `new` (an incremental table write; [`TranslucentCensus::table`]
    /// counted the level before). Masked and distance-carrying entries
    /// stand for no uniform chunk, as their CPU references do not.
    pub(super) fn table_entry(&mut self, li: usize, old: u32, new: u32) {
        if !self.any_material {
            return;
        }
        let counts = |e: u32| {
            matches!(super::chunk_ref_of_gpu_entry(e).kind(),
                ChunkRefKind::Uniform(m) if self.lut[m as usize])
        };
        let (was, is) = (counts(old), counts(new));
        if was != is {
            let n = &mut self.levels[li];
            *n = *n + is as u32 - was as u32;
        }
    }

    /// Uniform translucent chunks counted per level's table (tests).
    #[cfg(test)]
    pub(super) fn level_counts(&self) -> &[u32] {
        &self.levels
    }

    /// The translucent material set as `WorldUniform::translucent` words.
    pub(super) fn mask(&self) -> [u32; 8] {
        let mut m = [0u32; 8];
        for (i, &t) in self.lut.iter().enumerate() {
            m[i >> 5] |= (t as u32) << (i & 31);
        }
        m
    }

    /// Brick slots counted as holding a translucent voxel.
    pub(super) fn brick_count(&self) -> u32 {
        self.brick_count
    }

    /// Whether the mirror (may) hold a translucent voxel.
    pub(super) fn any(&self) -> bool {
        (self.stale && self.any_material)
            || self.brick_count > 0
            || self.chunk_total > 0
            || self.levels.iter().any(|&n| n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::{BrickRef, ChunkRef};

    #[test]
    fn counts_follow_uploads() {
        let mut c = TranslucentCensus::default();
        c.set_palette([1 << 7, 0, 0, 0]);
        assert!(!c.any());
        let mut b = Brick::EMPTY;
        b.set(1, 2, 3, 7);
        // One summary known (the workers'), one scanned.
        let known = BrickMaterials::of(&Brick::filled(1).voxels);
        c.bricks(
            10,
            &[Brick::filled(1), b],
            &[known, BrickMaterials::UNKNOWN],
        );
        assert!(c.any());
        c.bricks(11, &[Brick::filled(2)], &[BrickMaterials::UNKNOWN]);
        assert!(!c.any());
        let mut chunk = ChunkData::EMPTY;
        chunk.set_brick(5, BrickRef::uniform(7));
        c.chunks(3, &[chunk]);
        assert!(c.any());
        c.chunks(3, &[ChunkData::EMPTY]);
        assert!(!c.any());
        c.table_entries(2, &[ChunkRef::uniform(7).0, ChunkRef::EMPTY.0]);
        assert!(c.any());
        c.table_entries(2, &[ChunkRef::uniform(1).0]);
        assert!(!c.any());
        // A palette change under the counts: stale until a full upload.
        c.set_palette([1 << 9, 0, 0, 0]);
        assert!(c.any());
        c.clear();
        assert!(!c.any());
        c.set_palette([0; 4]);
        c.bricks(0, &[b], &[BrickMaterials::of(&b.voxels)]);
        assert!(!c.any());
    }
}
