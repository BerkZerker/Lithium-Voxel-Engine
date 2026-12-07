//! The burning lights listed for the flames and merged level by level
//! (see the parent module): a pure function of the light list's burning
//! lights, the fire tables and the height, run on the main thread for a
//! small fire and on a worker for a big one.

use super::{FLAME_LEVELS, FlameLight, SmokeSource, TOP_FACE};
use crate::lights::GpuLight;

/// One listing's output and scratch, kept between listings.
#[derive(Debug, Default)]
pub(super) struct Listing {
    /// [`super::Flames::lights`] as listed.
    pub(super) lights: Vec<FlameLight>,
    /// [`super::Flames::sources`] as listed.
    pub(super) sources: Vec<SmokeSource>,
    /// The level 0 lights and their sort keys (scratch).
    level0: Vec<FlameLight>,
    keys: Vec<u64>,
    spare: Vec<u64>,
}

impl Listing {
    /// List the burning lights of `lights` and merge them level by level.
    pub(super) fn list(
        &mut self,
        lights: &[GpuLight],
        fire: &[bool; 256],
        dim: &[bool; 256],
        height: u32,
    ) {
        self.level0.clear();
        for l in lights {
            let m = l.material() as usize;
            if !fire[m] || l.faces() & TOP_FACE == 0 {
                continue;
            }
            let tall = if dim[m] { height.div_ceil(2) } else { height };
            let f = FlameLight {
                voxel: l.voxel,
                tall: tall as u16,
                level: 0,
            };
            self.level0.push(f);
        }
        self.sort();
        // The sort keeps every cell's lights together at every level, so
        // a level merges runs of the one below.
        let mut start = 0;
        for level in 1..FLAME_LEVELS {
            let end = self.lights.len();
            for i in start..end {
                let f = self.lights[i];
                let c = cell(f.voxel, level);
                let merged = self.lights.len() > end;
                match self.lights.last_mut() {
                    Some(m) if merged && cell(m.voxel, level) == c => {
                        m.voxel[1] = m.voxel[1].max(f.voxel[1]);
                        m.tall = m.tall.max(f.tall);
                    }
                    _ => self.lights.push(FlameLight {
                        voxel: [c[0] << level, f.voxel[1], c[2] << level],
                        tall: f.tall,
                        level: level as u16,
                    }),
                }
            }
            start = end;
        }
        // One smoke source a coarsest cell: its highest burning voxel
        // (the merged light's) and its burning lights (a run of level 0).
        self.sources.clear();
        let level0 = &self.lights[..self.level0.len()];
        let mut i = 0;
        for f in &self.lights[start..] {
            let c = cell(f.voxel, FLAME_LEVELS - 1);
            let first = i;
            while i < level0.len() && cell(level0[i].voxel, FLAME_LEVELS - 1) == c {
                i += 1;
            }
            self.sources.push(SmokeSource {
                voxel: f.voxel,
                burning: (i - first) as u32,
            });
        }
    }

    /// [`Listing::level0`] into [`Listing::lights`] by coarsest cell, then
    /// in Morton order within it: a radix sort of keys relative to the
    /// fire's lowest coarsest cell, each with the light's index in its
    /// low bits (a fire too wide for that sorts the full key).
    fn sort(&mut self) {
        let top = FLAME_LEVELS - 1;
        let lo = self
            .level0
            .iter()
            .fold([i32::MAX; 3], |m, f| {
                std::array::from_fn(|a| m[a].min(f.voxel[a]))
            })
            .map(|a| a >> top);
        let span = self.level0.iter().fold([0u32; 3], |m, f| {
            let c = cell(f.voxel, top);
            std::array::from_fn(|a| m[a].max(c[a].abs_diff(lo[a])))
        });
        let bits = span.map(|s| u32::BITS - s.leading_zeros());
        let index_bits = usize::BITS - self.level0.len().leading_zeros();
        let key_bits = bits.iter().sum::<u32>() + 3 * top;
        self.lights.clear();
        if key_bits + index_bits > u64::BITS {
            self.level0.sort_unstable_by_key(|f| sort_key(f.voxel));
            self.lights.extend_from_slice(&self.level0);
            return;
        }
        self.keys.clear();
        self.keys
            .extend(self.level0.iter().enumerate().map(|(i, f)| {
                let c = cell(f.voxel, top);
                let mut k = 0u64;
                for a in 0..3 {
                    k = k << bits[a] | c[a].abs_diff(lo[a]) as u64;
                }
                (k << (3 * top) | morton(f.voxel)) << index_bits | i as u64
            }));
        radix_sort(
            &mut self.keys,
            &mut self.spare,
            index_bits,
            index_bits + key_bits,
        );
        let mask = (1u64 << index_bits) - 1;
        let level0 = &self.level0;
        self.lights
            .extend(self.keys.iter().map(|k| level0[(k & mask) as usize]));
    }
}

/// Sorts `v` by its bits `lo..hi` (least significant digit first,
/// stable), through `spare`.
fn radix_sort(v: &mut Vec<u64>, spare: &mut Vec<u64>, lo: u32, hi: u32) {
    const DIGIT: u32 = 11;
    let mask = (1u64 << DIGIT) - 1;
    let mut counts = [0usize; 1 << DIGIT];
    let mut shift = lo;
    while shift < hi {
        counts.fill(0);
        for k in v.iter() {
            counts[(k >> shift & mask) as usize] += 1;
        }
        let mut at = 0;
        for c in &mut counts {
            (*c, at) = (at, at + *c);
        }
        spare.resize(v.len(), 0);
        for &k in v.iter() {
            let d = (k >> shift & mask) as usize;
            spare[counts[d]] = k;
            counts[d] += 1;
        }
        std::mem::swap(v, spare);
        shift += DIGIT;
    }
}

/// The Morton code of `v`'s bits below the coarsest cell.
fn morton(v: [i32; 3]) -> u64 {
    let mut m = 0u64;
    for b in 0..FLAME_LEVELS - 1 {
        for (a, x) in v.iter().enumerate() {
            m |= ((*x as u64 >> b) & 1) << (3 * b + a as u32);
        }
    }
    m
}

/// The cell of `level` holding voxel `v`.
pub(super) fn cell(v: [i32; 3], level: u32) -> [i32; 3] {
    v.map(|a| a >> level)
}

/// Orders level 0 voxels by their coarsest cell (x, then y, then z),
/// then in Morton order within it, so every cell of every level is one
/// run.
fn sort_key(v: [i32; 3]) -> u128 {
    let c = cell(v, FLAME_LEVELS - 1).map(|a| (a as u32 ^ 1 << 31) as u128);
    c[0] << 96 | c[1] << 64 | c[2] << 32 | morton(v) as u128
}
