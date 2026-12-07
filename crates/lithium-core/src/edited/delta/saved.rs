//! The save side of a delta (`crate::save`): building one from a save's
//! record, its payload per brick for writing, renumbering its materials,
//! and what it alone says about a voxel (checking a record's structure
//! pages).

use std::sync::Arc;

use super::{ChunkDelta, DeltaBase, DeltaBrick, DeltaVoxels, bit};
use crate::consts::BRICK_VOXELS;
use crate::packed::{ChunkKind, PackedChunk};

impl DeltaVoxels {
    /// The payload bytes of entry `b`: a sparse brick's mask (64 bytes)
    /// and values, a full brick's 512 materials; empty otherwise.
    pub(crate) fn entry_bytes(&self, b: DeltaBrick) -> &[u8] {
        match b {
            DeltaBrick::Empty | DeltaBrick::Uniform(_) => &[],
            DeltaBrick::Sparse(at) => {
                let at = at as usize;
                let n: usize = self.payload[at..at + 64]
                    .iter()
                    .map(|b| b.count_ones() as usize)
                    .sum();
                &self.payload[at..at + 64 + n]
            }
            DeltaBrick::Full(at) => &self.payload[at as usize..at as usize + BRICK_VOXELS],
        }
    }

    /// Material of voxel `v` of brick `i` where the delta alone says it
    /// (`None` where it is the generator's).
    pub(super) fn known_material(&self, i: usize, v: usize) -> Option<u8> {
        if !bit(&self.touched, i) {
            return (self.base == DeltaBase::Air).then_some(0);
        }
        let rank = (0..i >> 6)
            .map(|w| self.touched[w].count_ones() as usize)
            .sum::<usize>()
            + (self.touched[i >> 6] & ((1u64 << (i & 63)) - 1)).count_ones() as usize;
        match self.bricks[rank] {
            DeltaBrick::Empty => Some(0),
            DeltaBrick::Uniform(m) => Some(m),
            DeltaBrick::Full(at) => Some(self.payload[at as usize + v]),
            DeltaBrick::Sparse(at) => {
                let at = at as usize;
                let word = &self.payload[at + (v >> 6) * 8..at + (v >> 6) * 8 + 8];
                let w = u64::from_le_bytes(word.try_into().expect("8 bytes"));
                if (w >> (v & 63)) & 1 == 0 {
                    return (self.base == DeltaBase::Air).then_some(0);
                }
                let k = self.payload[at..at + (v >> 6) * 8]
                    .iter()
                    .map(|b| b.count_ones() as usize)
                    .sum::<usize>()
                    + (w & ((1u64 << (v & 63)) - 1)).count_ones() as usize;
                Some(self.payload[at + 64 + k])
            }
        }
    }
}

impl ChunkDelta {
    /// A delta read from a save (`crate::save`): `bricks` in
    /// mask order, their payload offsets into `payload`, and the restored
    /// chunk's hash, kind and mixed brick count as written. Errs when the
    /// entries do not match the mask or the payload.
    pub(crate) fn from_saved(
        base: DeltaBase,
        touched: [u64; 8],
        bricks: Vec<DeltaBrick>,
        payload: Vec<u8>,
        hash: u64,
        kind: ChunkKind,
        mixed: u32,
    ) -> Result<ChunkDelta, String> {
        let n: usize = touched.iter().map(|w| w.count_ones() as usize).sum();
        if bricks.len() != n {
            return Err(format!(
                "{} brick entries for {n} touched bricks",
                bricks.len()
            ));
        }
        let voxels = DeltaVoxels {
            base,
            touched,
            bricks,
            payload,
            exact: true,
        };
        let mut end = 0;
        for &b in &voxels.bricks {
            let (at, len) = match b {
                DeltaBrick::Sparse(at) if at as usize + 64 <= voxels.payload.len() => {
                    (at as usize, voxels.entry_bytes(b).len())
                }
                DeltaBrick::Sparse(_) => return Err("sparse brick past the payload".into()),
                DeltaBrick::Full(at) => (at as usize, BRICK_VOXELS),
                _ => continue,
            };
            if at != end || at + len > voxels.payload.len() {
                return Err("brick payloads out of order".into());
            }
            end = at + len;
        }
        if end != voxels.payload.len() {
            return Err("payload longer than its bricks".into());
        }
        Ok(ChunkDelta {
            voxels: Arc::new(voxels),
            hash,
            hash_stale: false,
            kind,
            mixed,
            structure: Vec::new(),
            sim: None,
        })
    }

    /// Map the delta's materials through `map` (a save's ids to this
    /// world's). A delta against air gets its hash again here; one against
    /// the generator's chunk is marked stale (its hash covers the
    /// generator's voxels too).
    pub(crate) fn remap(&mut self, map: &[u8; 256]) {
        let v = Arc::make_mut(&mut self.voxels);
        for b in &mut v.bricks {
            match b {
                DeltaBrick::Uniform(m) => *m = map[*m as usize],
                DeltaBrick::Sparse(at) => {
                    let at = *at as usize;
                    let n: usize = v.payload[at..at + 64]
                        .iter()
                        .map(|b| b.count_ones() as usize)
                        .sum();
                    for x in &mut v.payload[at + 64..at + 64 + n] {
                        *x = map[*x as usize];
                    }
                }
                DeltaBrick::Full(at) => {
                    let at = *at as usize;
                    for x in &mut v.payload[at..at + BRICK_VOXELS] {
                        *x = map[*x as usize];
                    }
                }
                DeltaBrick::Empty => {}
            }
        }
        if let ChunkKind::Uniform(m) = &mut self.kind {
            *m = map[*m as usize];
        }
        if self.voxels.base == DeltaBase::Air {
            let mut out = PackedChunk::empty();
            self.apply(&mut out);
            self.hash = crate::state_hash::packed_hash(&out);
        } else {
            self.hash_stale = true;
        }
    }
}
