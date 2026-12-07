//! The cave field for one chunk, trilinearly interpolated from a grid.

use glam::IVec3;

use super::columns::ColumnGrid;
use super::deep_caves::{DeepCaves, MAX_LAYERS, SOLID};
use super::field::{CaveParams, Fields, smoothstep};

/// Grid spacing in level voxels (global multiples, like the height grid).
pub(crate) const GRID: i32 = 4;
/// Spacing of the coarse lattice of the field's slow modifiers (the
/// tunnels' width and the cheese chambers, tens of metres across), in
/// level voxels: a multiple of [`GRID`], global multiples, so any box
/// interpolates the same values.
const MODS_GRID: i32 = 4 * GRID;

/// What a built [`CaveGrid`] holds, at its grid points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaveSummary {
    /// Least region weight.
    pub region_min: f32,
    /// Greatest region weight.
    pub region_max: f32,
    /// Least field value.
    pub min: f32,
}

/// Sampled cave field for one 64^3 box, reused between boxes.
///
/// Grid points sit on global multiples of `GRID` (4 voxels), so any box (aligned
/// chunks or the unaligned boxes of tests and tools) interpolates the same
/// values at the same voxel. An aligned chunk needs 17 points per axis; an
/// unaligned box needs one more.
#[derive(Debug, Default)]
pub struct CaveGrid {
    vals: Vec<f32>,
    region: Vec<f32>,
    /// The deep floors' normalised value ([`DeepCaves::value`]).
    deep: Vec<f32>,
    deep_regions: Vec<[f32; MAX_LAYERS]>,
    /// Offset of the box min from the first grid point, `0..GRID` per axis.
    off: IVec3,
    /// Grid points per axis.
    n: usize,
    /// Grid points of the deep value along y: one more than `n`, so a
    /// voxel's upper neighbour (the box's top row included) interpolates
    /// too (cave floors for moss).
    deep_ny: usize,
    /// Least and greatest corner of each grid cell of the near-surface
    /// field and of the deep value ([`CaveGrid::build_ranges`]).
    ranges: Vec<[f32; 2]>,
    deep_ranges: Vec<[f32; 2]>,
    /// The field's slow modifiers on the coarse lattice
    /// ([`CaveGrid::build_mods`]), its first point and points per axis.
    mods: Vec<(f32, f32)>,
    mods_origin: IVec3,
    mods_n: usize,
}

impl CaveGrid {
    /// Sample the field for the 64^3 box whose min voxel is `base` (any
    /// alignment) at voxel size `vs`.
    /// Returns `None` (and samples nothing in 3D) if the box lies
    /// entirely outside cave regions, else the range of the region and
    /// the field's least value over the grid points (interpolation stays
    /// within them, so a box whose least value is at or above every
    /// threshold carves nothing).
    pub fn build(&mut self, fields: &Fields, base: IVec3, vs: f32) -> Option<CaveSummary> {
        let g0 = self.place(base);
        let n = self.n as i32;
        self.region.clear();
        for gz in 0..n {
            for gx in 0..n {
                let v = g0 + IVec3::new(gx, 0, gz) * GRID;
                let p = (v.as_vec3() + 0.5) * vs;
                self.region.push(fields.cave_region(p.x, p.z));
            }
        }
        if self.region.iter().all(|&r| r <= 0.0) {
            return None;
        }
        let region_min = self.region.iter().copied().fold(f32::INFINITY, f32::min);
        let region_max = self
            .region
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        self.vals.clear();
        let mods = fields.cave_has_mods();
        if mods {
            self.build_mods(fields, g0, vs);
        }
        for gz in 0..n {
            for gy in 0..n {
                for gx in 0..n {
                    let v = g0 + IVec3::new(gx, gy, gz) * GRID;
                    let p = (v.as_vec3() + 0.5) * vs;
                    let m = if mods {
                        self.mods_at(v)
                    } else {
                        (1.0, super::field::NO_CHEESE)
                    };
                    self.vals.push(fields.cave_with(p.x, p.y, p.z, m));
                }
            }
        }
        Some(CaveSummary {
            region_min,
            region_max,
            min: self.vals.iter().copied().fold(f32::INFINITY, f32::min),
        })
    }

    /// Sample the field's slow modifiers ([`Fields::cave_mods`]) on the
    /// coarse lattice (global multiples of [`MODS_GRID`] voxels) over the
    /// grid whose first point is `g0`.
    fn build_mods(&mut self, fields: &Fields, g0: IVec3, vs: f32) {
        let c0 = g0.div_euclid(IVec3::splat(MODS_GRID)) * MODS_GRID;
        let last = g0 + (self.n as i32 - 1) * GRID;
        let m = ((last - c0).max_element() / MODS_GRID + 2) as usize;
        self.mods_origin = c0;
        self.mods_n = m;
        self.mods.clear();
        for gz in 0..m as i32 {
            for gy in 0..m as i32 {
                for gx in 0..m as i32 {
                    let v = c0 + IVec3::new(gx, gy, gz) * MODS_GRID;
                    let p = (v.as_vec3() + 0.5) * vs;
                    self.mods.push(fields.cave_mods(p.x, p.y, p.z));
                }
            }
        }
    }

    /// The slow modifiers at grid point `v` (global voxel), interpolated
    /// from the coarse lattice.
    fn mods_at(&self, v: IVec3) -> (f32, f32) {
        let r = v - self.mods_origin;
        let (i, f) = (r / MODS_GRID, r % MODS_GRID);
        let inv = 1.0 / MODS_GRID as f32;
        let (fx, fy, fz) = (f.x as f32 * inv, f.y as f32 * inv, f.z as f32 * inv);
        let m = self.mods_n;
        let at = |dx: i32, dy: i32, dz: i32| {
            let (x, y, z) = (
                (i.x + dx) as usize,
                (i.y + dy) as usize,
                (i.z + dz) as usize,
            );
            self.mods[(z * m + y) * m + x]
        };
        let corners = [
            at(0, 0, 0),
            at(1, 0, 0),
            at(0, 1, 0),
            at(1, 1, 0),
            at(0, 0, 1),
            at(1, 0, 1),
            at(0, 1, 1),
            at(1, 1, 1),
        ];
        (
            interp(corners.map(|c| c.0), fx, fy, fz),
            interp(corners.map(|c| c.1), fx, fy, fz),
        )
    }

    /// Put the grid on the box whose min voxel is `base`; its first grid
    /// point.
    fn place(&mut self, base: IVec3) -> IVec3 {
        let g0 = base.div_euclid(IVec3::splat(GRID)) * GRID;
        self.off = base - g0;
        // Points up to the one at or past the box's last voxel.
        self.n = ((self.off.max_element() + 63) / GRID + 2) as usize;
        g0
    }

    /// Sample the deep floors' value for the 64^3 box at `base` (level
    /// voxel size `vs`) under the ground of `cols` (the box's height grid,
    /// whose lattice the cave grid shares). Returns the least value over
    /// the grid points, or `None` (nothing sampled in 3D) when no floor
    /// has a region over the box or reaches its heights.
    pub fn build_deep(
        &mut self,
        fields: &Fields,
        deep: &DeepCaves,
        cols: &ColumnGrid,
        base: IVec3,
        vs: f32,
    ) -> Option<f32> {
        let g0 = self.place(base);
        self.deep_ny = self.n + 1;
        let (n, ny) = (self.n as i32, self.deep_ny as i32);
        self.deep_regions.clear();
        let mut any = false;
        for gz in 0..n {
            for gx in 0..n {
                let v = g0 + IVec3::new(gx, 0, gz) * GRID;
                let p = (v.as_vec3() + 0.5) * vs;
                let mut r = [0.0; MAX_LAYERS];
                deep.regions(p.x, p.z, &mut r);
                any |= r.iter().any(|&w| w > 0.0);
                self.deep_regions.push(r);
            }
        }
        if !any {
            return None;
        }
        self.deep.clear();
        let mut min = SOLID;
        let cp = &fields.cave;
        for gz in 0..n {
            for gy in 0..ny {
                for gx in 0..n {
                    let v = g0 + IVec3::new(gx, gy, gz) * GRID;
                    let p = (v.as_vec3() + 0.5) * vs;
                    let h = cols.grid_height(v.x / GRID, v.z / GRID);
                    let r = &self.deep_regions[(gz * n + gx) as usize];
                    let val = deep.value(cp, &r[..deep.layers.len()], p.x, p.y, p.z, h);
                    min = min.min(val);
                    self.deep.push(val);
                }
            }
        }
        Some(min)
    }

    /// Interpolated deep value at box-local voxel `(x, y, z)` in `0..65`
    /// (after [`CaveGrid::build_deep`]): the voxel is deep cave below 1.
    #[inline(always)]
    pub fn sample_deep(&self, x: i32, y: i32, z: i32) -> f32 {
        Self::trilinear(&self.deep, self.off, self.n, self.deep_ny, x, y, z)
    }

    /// Compute the least and greatest corner of every grid cell of both
    /// fields (after [`CaveGrid::build`] and [`CaveGrid::build_deep`];
    /// a field not built this box leaves no ranges): an interpolated value
    /// stays within its cell's range, so a stage that looks for values
    /// in a band skips whole cells.
    pub fn build_ranges(&mut self, surface: bool, deep: bool) {
        fn ranges(vals: &[f32], n: usize, ny: usize, out: &mut Vec<[f32; 2]>) {
            out.clear();
            for k in 0..n - 1 {
                for j in 0..ny - 1 {
                    for i in 0..n - 1 {
                        let mut r = [f32::INFINITY, f32::NEG_INFINITY];
                        for c in 0..8 {
                            let (di, dj, dk) = (c & 1, (c >> 1) & 1, c >> 2);
                            let v = vals[((k + dk) * ny + j + dj) * n + i + di];
                            r = [r[0].min(v), r[1].max(v)];
                        }
                        out.push(r);
                    }
                }
            }
        }
        self.ranges.clear();
        self.deep_ranges.clear();
        if surface {
            ranges(&self.vals, self.n, self.n, &mut self.ranges);
        }
        if deep {
            ranges(&self.deep, self.n, self.deep_ny, &mut self.deep_ranges);
        }
    }

    /// The range of the near-surface field over the grid cell holding
    /// box-local voxel `(x, y, z)` ([`CaveGrid::build_ranges`]).
    #[inline(always)]
    pub fn cell_range(&self, x: i32, y: i32, z: i32) -> [f32; 2] {
        Self::range_at(&self.ranges, self.off, self.n - 1, self.n - 1, x, y, z)
    }

    /// The range of the deep value over the grid cell holding box-local
    /// voxel `(x, y, z)`.
    #[inline(always)]
    pub fn deep_cell_range(&self, x: i32, y: i32, z: i32) -> [f32; 2] {
        Self::range_at(
            &self.deep_ranges,
            self.off,
            self.n - 1,
            self.deep_ny - 1,
            x,
            y,
            z,
        )
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)] // reason: a grid lookup, every value distinct
    fn range_at(
        r: &[[f32; 2]],
        off: IVec3,
        m: usize,
        my: usize,
        x: i32,
        y: i32,
        z: i32,
    ) -> [f32; 2] {
        let (i, j, k) = (
            ((x + off.x) / GRID) as usize,
            ((y + off.y) / GRID) as usize,
            ((z + off.z) / GRID) as usize,
        );
        r[(k * my + j) * m + i]
    }

    /// Offset of the box's min voxel from the grid's first point, in
    /// `0..GRID` per axis: box-local voxel `v` lies in grid cell
    /// `(v + offset) / GRID`.
    pub fn offset(&self) -> IVec3 {
        self.off
    }

    /// Interpolated cave region weight at box-local column `(x, z)`.
    #[inline(always)]
    pub fn region(&self, x: i32, z: i32) -> f32 {
        let (x, z) = (x + self.off.x, z + self.off.z);
        let (gx, gz) = ((x / GRID) as usize, (z / GRID) as usize);
        let inv = 1.0 / GRID as f32;
        let (fx, fz) = ((x % GRID) as f32 * inv, (z % GRID) as f32 * inv);
        let n = self.n;
        let at = |i: usize, k: usize| self.region[(gz + k) * n + gx + i];
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        lerp(
            lerp(at(0, 0), at(1, 0), fx),
            lerp(at(0, 1), at(1, 1), fx),
            fz,
        )
    }

    /// Interpolated field at box-local voxel `(x, y, z)` in `0..64`.
    #[inline(always)]
    pub fn sample(&self, x: i32, y: i32, z: i32) -> f32 {
        Self::trilinear(&self.vals, self.off, self.n, self.n, x, y, z)
    }

    #[inline(always)]
    #[allow(clippy::too_many_arguments)] // reason: a grid lookup, every value distinct
    fn trilinear(vals: &[f32], off: IVec3, n: usize, ny: usize, x: i32, y: i32, z: i32) -> f32 {
        let (x, y, z) = (x + off.x, y + off.y, z + off.z);
        let (gx, gy, gz) = (
            (x / GRID) as usize,
            (y / GRID) as usize,
            (z / GRID) as usize,
        );
        let inv = 1.0 / GRID as f32;
        let (fx, fy, fz) = (
            (x % GRID) as f32 * inv,
            (y % GRID) as f32 * inv,
            (z % GRID) as f32 * inv,
        );
        let at = |i: usize, j: usize, k: usize| vals[((gz + k) * ny + gy + j) * n + gx + i];
        interp(
            [
                at(0, 0, 0),
                at(1, 0, 0),
                at(0, 1, 0),
                at(1, 1, 0),
                at(0, 0, 1),
                at(1, 0, 1),
                at(0, 1, 1),
                at(1, 1, 1),
            ],
            fx,
            fy,
            fz,
        )
    }
}

/// Trilinear interpolation of a grid cell's corners `c` (index `i + 2j +
/// 4k` for the corner `(i, j, k)`) at fractions `(fx, fy, fz)`: the one
/// order of operations every reader of the cave grid uses, so a value
/// interpolated anywhere has the same bits.
#[inline(always)]
pub(crate) fn interp(c: [f32; 8], fx: f32, fy: f32, fz: f32) -> f32 {
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = lerp(c[0], c[1], fx);
    let x10 = lerp(c[2], c[3], fx);
    let x01 = lerp(c[4], c[5], fx);
    let x11 = lerp(c[6], c[7], fx);
    lerp(lerp(x00, x10, fy), lerp(x01, x11, fy), fz)
}

/// Fraction of a voxel coordinate inside its grid cell, the same for any
/// box (`v.rem_euclid(GRID) / GRID`).
#[inline(always)]
pub(crate) fn cell_frac(v: i32) -> f32 {
    v.rem_euclid(GRID) as f32 * (1.0 / GRID as f32)
}

/// Depth over which an open column's caves fade in below the surface,
/// metres (a closed column's is the stage's `fade_cm`): a chamber under
/// an open hillside narrows to a mouth instead of opening its whole
/// roof.
const OPEN_FADE: f32 = 2.5;
/// Caves open only on ground at least this far over the sea level,
/// metres (fading in over another metre): a coastal cliff's caves keep
/// their roof, so no sea pours in.
const COAST: f32 = 2.0;

/// How the near-surface caves treat one column ([`CaveColumn::of`]): the
/// rock they leave over themselves, the depth they fade in over below it,
/// and the highest point they may carve (under water nearby).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaveColumn {
    /// Rock over the caves, metres: [`CaveParams::roof`] under closed
    /// ground, none where the column opens (cliffs; hillsides in an
    /// entrance region).
    pub roof: f32,
    /// Depth below the roof over which the field fades in, metres.
    pub fade_top: f32,
    /// No cave above this height, metres: a full roof under the lowest
    /// wet ground within a column, so a cave never opens beside or under
    /// standing water (a lake, a river or the sea would drain into it and
    /// wake the water simulation).
    pub cap: f32,
}

impl CaveColumn {
    /// The column at `(x, z)` metres with ground `h` and slope `slope`
    /// (rise over run), the sea at `sea`, before any water caps it.
    /// How far it opens: cliffs from slope 0.7 (full at 1.3) everywhere,
    /// and in an entrance region ([`Fields::cave_entrance`]) hillsides
    /// from the stage's `entrance_slope_permille`; never within
    /// [`COAST`] of the sea level.
    pub fn of(fields: &Fields, x: f32, z: f32, h: f32, slope: f32, sea: f32) -> Self {
        let p = &fields.cave;
        // Ground too gentle to open even at the heart of an entrance
        // region skips the region's noise.
        let e = if slope > p.entrance_slope.min(0.7) {
            fields.cave_entrance(x, z)
        } else {
            0.0
        };
        let mut open = if e > 0.0 {
            let lo = 0.7 + (p.entrance_slope - 0.7) * e;
            smoothstep(lo, lo + 0.6 - 0.3 * e, slope)
        } else {
            smoothstep(0.7, 1.3, slope)
        };
        if h < sea + COAST + 1.0 {
            open *= smoothstep(sea + COAST, sea + COAST + 1.0, h);
        }
        Self {
            roof: p.roof * (1.0 - open),
            fade_top: p.fade + (OPEN_FADE - p.fade) * open,
            cap: f32::INFINITY,
        }
    }

    /// Whether the column opens to the caves under it (its roof under
    /// half the stage's).
    pub fn is_open(&self, p: &CaveParams) -> bool {
        self.roof < 0.5 * p.roof
    }

    /// Carve threshold at world height `y` and depth below the surface
    /// `depth` (both metres) with caves at most `max_depth` metres deep:
    /// fades to zero towards the roof, the deepest caves and the floor
    /// of the band, and is zero at and above the cap.
    #[inline]
    pub fn threshold(&self, p: &CaveParams, y: f32, depth: f32, max_depth: f32) -> f32 {
        if y >= self.cap {
            return 0.0;
        }
        let r = ((depth - self.roof) / self.fade_top).clamp(0.0, 1.0);
        let d = ((max_depth - depth) / p.fade).clamp(0.0, 1.0);
        let floor = ((y - p.floor) / p.floor_fade).clamp(0.0, 1.0);
        p.threshold * r * d * floor
    }
}

/// The [`CaveColumn`]s of the 64 x 64 columns of the box whose columns
/// are `cols` (global voxel `base`, voxel size `vs`), capped under the
/// water `water` holds in and around them, into `out` (`x + z * 64`).
pub(crate) fn cave_columns(
    fields: &Fields,
    cols: &ColumnGrid,
    water: &super::water::WaterGrid,
    base: IVec3,
    vs: f32,
    out: &mut Vec<CaveColumn>,
) {
    out.clear();
    let p = &fields.cave;
    let wet = water.top_max.is_some();
    for lz in 0..64 {
        for lx in 0..64 {
            let col = cols.at(lx, lz);
            let (x, z) = (
                ((base.x + lx) as f32 + 0.5) * vs,
                ((base.z + lz) as f32 + 0.5) * vs,
            );
            let mut c = CaveColumn::of(fields, x, z, col.h, col.slope, fields.sea_level);
            if !wet {
                out.push(c);
                continue;
            }
            // The lowest wet ground of the column and its neighbours.
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let (nx, nz) = (lx + dx, lz + dz);
                    if let Some(w) = water.top(nx, nz) {
                        let g = cols.at(nx, nz).h;
                        if w > g {
                            c.cap = c.cap.min(g - p.roof);
                        }
                    }
                }
            }
            out.push(c);
        }
    }
}
