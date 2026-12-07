//! Voronoi fracture cells for brittle rock (`destruction-math.md`
//! §3a): a jittered grid in integer voxel coordinates, hashed with the
//! world's fracture seed. Every grid cell of edge `s` voxels holds one
//! feature point; a voxel belongs to the cell of its nearest point
//! (`F1`), and lies on a cell wall when the second nearest (`F2`) is
//! almost as near: `F2² − F1² ≤ s` in integer squared distances, a wall
//! about one voxel thick. No floats, so every machine agrees, and nothing
//! is stored: the same field answers every event.
//!
//! The fill pays for this once per storage brick ([`CellCache`]: the
//! feature points around the brick, then 27 candidates per voxel); the
//! brute-force test calls [`cell_at`], which works from scratch.

use glam::IVec3;

use crate::hash::hash3;

/// Salt of the feature-point hash.
const SALT: u32 = 0xF4AC_7C31;
/// Smallest and largest cell edge in voxels.
const MIN_CELL: i32 = 2;
const MAX_CELL: i32 = 64;
/// Grid cells per axis a storage brick's cache holds at most: the cells
/// its 8 voxels span at the smallest edge, plus one on each side.
const SPAN: usize = 8 / MIN_CELL as usize + 1 + 2;

/// Cell edge in voxels for `cell_m` metres (0: no fracture).
pub fn cell_voxels(cell_m: f32) -> u16 {
    if cell_m.is_nan() || cell_m <= 0.0 {
        return 0;
    }
    ((cell_m as f64 * 16.0).round() as i32).clamp(MIN_CELL, MAX_CELL) as u16
}

/// The feature point of grid cell `g` (edge `s`), a global voxel inside
/// it.
#[inline]
fn feature(seed: u32, s: i32, g: IVec3) -> IVec3 {
    let h = hash3(seed ^ SALT, g.x, g.y, g.z);
    let s = s as u32;
    g * s as i32
        + IVec3::new(
            (h % s) as i32,
            ((h >> 11) % s) as i32,
            ((h >> 22) % s) as i32,
        )
}

#[inline]
fn d2(a: IVec3, b: IVec3) -> i64 {
    let d = (a - b).as_i64vec3();
    d.x * d.x + d.y * d.y + d.z * d.z
}

/// Where a voxel lies in the fracture field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellHit {
    /// The grid cell whose point is nearest (ties: the first in z, y, x
    /// order of the 27 neighbours): the voxel's cell.
    pub cell: IVec3,
    /// `F2² − F1²`, at least 0.
    pub gap: i64,
}

impl CellHit {
    /// Whether the voxel is on a cell wall (edge `s`).
    #[inline]
    pub fn on_wall(&self, s: u16) -> bool {
        self.gap <= s as i64
    }
}

/// The 27 grid neighbours in a fixed order (z, then y, then x).
const NEIGHBOURS: [IVec3; 27] = {
    let mut out = [IVec3::ZERO; 27];
    let mut i = 0;
    let mut z = -1;
    while z <= 1 {
        let mut y = -1;
        while y <= 1 {
            let mut x = -1;
            while x <= 1 {
                out[i] = IVec3::new(x, y, z);
                i += 1;
                x += 1;
            }
            y += 1;
        }
        z += 1;
    }
    out
};

/// Fold one candidate into the running `(F1 cell, F1², F2²)` (the
/// cache's loop does the same in `i32`).
#[inline]
fn fold(best: &mut (IVec3, i64, i64), cell: IVec3, d: i64) {
    if d < best.1 {
        best.2 = best.1;
        best.1 = d;
        best.0 = cell;
    } else if d < best.2 {
        best.2 = d;
    }
}

/// The cell of global voxel `v` for edge `s` and `seed`, from scratch.
pub fn cell_at(seed: u32, s: u16, v: IVec3) -> CellHit {
    let s = s as i32;
    let g = v.div_euclid(IVec3::splat(s));
    let mut best = (g, i64::MAX, i64::MAX);
    for n in NEIGHBOURS {
        let c = g + n;
        fold(&mut best, c, d2(v, feature(seed, s, c)));
    }
    CellHit {
        cell: best.0,
        gap: best.2 - best.1,
    }
}

/// The fracture cells of one storage brick, all 512 voxels computed at
/// once from the feature points around it (reused scratch: no heap
/// allocation per brick or voxel).
#[derive(Debug, Clone)]
pub struct CellCache {
    seed: u32,
    s: i32,
    /// Grid cell of point index 0.
    gmin: IVec3,
    /// Global voxel of the brick's min corner the cache was built for.
    base: IVec3,
    valid: bool,
    /// Feature points relative to `base`, by axis.
    px: [i32; SPAN * SPAN * SPAN],
    py: [i32; SPAN * SPAN * SPAN],
    pz: [i32; SPAN * SPAN * SPAN],
    /// Per voxel (`x + y*8 + z*64`): point index of its cell and
    /// `F2² − F1²`.
    cell: [u16; 512],
    gap: [i32; 512],
}

impl Default for CellCache {
    fn default() -> Self {
        Self {
            seed: 0,
            s: 0,
            gmin: IVec3::ZERO,
            base: IVec3::ZERO,
            valid: false,
            px: [0; SPAN * SPAN * SPAN],
            py: [0; SPAN * SPAN * SPAN],
            pz: [0; SPAN * SPAN * SPAN],
            cell: [0; 512],
            gap: [0; 512],
        }
    }
}

/// [`NEIGHBOURS`] as offsets of a point index.
const NEIGHBOUR_INDEX: [i32; 27] = {
    let mut out = [0; 27];
    let mut i = 0;
    while i < 27 {
        let n = NEIGHBOURS[i];
        out[i] = n.x + SPAN as i32 * (n.y + SPAN as i32 * n.z);
        i += 1;
    }
    out
};

impl CellCache {
    /// Make the cache answer for the storage brick at global voxel `base`
    /// (its min corner), edge `s` and `seed` (a no-op when it already
    /// does).
    pub fn prepare(&mut self, seed: u32, s: u16, base: IVec3) {
        let s = s as i32;
        if self.valid && self.seed == seed && self.s == s && self.base == base {
            return;
        }
        self.seed = seed;
        self.s = s;
        self.base = base;
        self.valid = true;
        let edge = IVec3::splat(s);
        self.gmin = base.div_euclid(edge) - 1;
        let gmax = (base + 7).div_euclid(edge) + 1;
        let span = gmax - self.gmin + 1;
        debug_assert!(span.cmple(IVec3::splat(SPAN as i32)).all());
        for z in 0..span.z {
            for y in 0..span.y {
                for x in 0..span.x {
                    let k = Self::index(IVec3::new(x, y, z));
                    let p = feature(seed, s, self.gmin + IVec3::new(x, y, z)) - base;
                    (self.px[k], self.py[k], self.pz[k]) = (p.x, p.y, p.z);
                }
            }
        }
        // Each voxel's grid cell, per axis.
        let grid = |a: i32, gmin: i32| -> [i32; 8] {
            std::array::from_fn(|l| (a + l as i32).div_euclid(s) - gmin)
        };
        let (gx, gy, gz) = (
            grid(base.x, self.gmin.x),
            grid(base.y, self.gmin.y),
            grid(base.z, self.gmin.z),
        );
        for (z, &cz) in gz.iter().enumerate() {
            for (y, &cy) in gy.iter().enumerate() {
                for (x, &cx) in gx.iter().enumerate() {
                    let g = cx + SPAN as i32 * (cy + SPAN as i32 * cz);
                    let (mut k1, mut d1, mut d2) = (0u16, i32::MAX, i32::MAX);
                    for off in NEIGHBOUR_INDEX {
                        let k = (g + off) as usize;
                        let dx = self.px[k] - x as i32;
                        let dy = self.py[k] - y as i32;
                        let dz = self.pz[k] - z as i32;
                        let d = dx * dx + dy * dy + dz * dz;
                        if d < d1 {
                            d2 = d1;
                            d1 = d;
                            k1 = k as u16;
                        } else if d < d2 {
                            d2 = d;
                        }
                    }
                    let i = x + 8 * y + 64 * z;
                    self.cell[i] = k1;
                    self.gap[i] = d2 - d1;
                }
            }
        }
    }

    #[inline]
    fn index(l: IVec3) -> usize {
        l.x as usize + SPAN * (l.y as usize + SPAN * l.z as usize)
    }

    /// The cell of global voxel `v`, which must lie in the prepared
    /// brick. Equals [`cell_at`] for the same seed and edge.
    #[inline]
    pub fn at(&self, v: IVec3) -> CellHit {
        let l = v - self.base;
        let i = (l.x + 8 * l.y + 64 * l.z) as usize;
        let k = self.cell[i] as i32;
        let span = SPAN as i32;
        CellHit {
            cell: self.gmin + IVec3::new(k % span, (k / span) % span, k / (span * span)),
            gap: self.gap[i] as i64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_agrees_with_the_slow_path() {
        let mut cache = CellCache::default();
        for (seed, s) in [(1u32, 2u16), (7, 5), (99, 8), (3, 13)] {
            for base in [
                IVec3::ZERO,
                IVec3::new(-8, 16, -40),
                IVec3::new(120, -64, 8),
            ] {
                cache.prepare(seed, s, base);
                for i in 0..512 {
                    let v = base + crate::consts::brick_coord(i).as_ivec3();
                    assert_eq!(cache.at(v), cell_at(seed, s, v), "seed {seed} s {s} {v}");
                }
            }
        }
    }

    #[test]
    fn cells_are_about_their_size_and_walls_a_minority() {
        let s = 5;
        let mut cells = std::collections::BTreeSet::new();
        let mut walls = 0;
        let n = 40;
        for z in 0..n {
            for y in 0..n {
                for x in 0..n {
                    let h = cell_at(11, s, IVec3::new(x, y, z));
                    cells.insert((h.cell.x, h.cell.y, h.cell.z));
                    walls += h.on_wall(s) as u32;
                }
            }
        }
        let per_cell = (n * n * n) as f64 / cells.len() as f64;
        assert!(
            (60.0..200.0).contains(&per_cell),
            "{per_cell} voxels per cell"
        );
        let share = walls as f64 / (n * n * n) as f64;
        assert!((0.1..0.7).contains(&share), "wall share {share}");
    }

    #[test]
    fn cell_sizes_from_metres() {
        assert_eq!(cell_voxels(0.0), 0);
        assert_eq!(cell_voxels(-1.0), 0);
        assert_eq!(cell_voxels(f32::NAN), 0);
        assert_eq!(cell_voxels(0.3), 5);
        assert_eq!(cell_voxels(0.01), 2);
        assert_eq!(cell_voxels(100.0), 64);
    }
}
