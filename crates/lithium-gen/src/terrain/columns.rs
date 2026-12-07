//! Per-column terrain data for one chunk, interpolated from a coarse grid.

use glam::IVec2;

use super::field::{Fields, Strata};
use super::strata::StrataParams;

/// Height-field grid spacing in level voxels. Grid points sit on global
/// multiples of this, so neighbouring chunks interpolate identically.
pub const GRID: i32 = 4;
/// Columns evaluated around the chunk (for grass lean and slope).
pub const MARGIN: i32 = 3;
/// Columns per side including margins.
pub const SIDE: i32 = 64 + 2 * MARGIN;

/// One terrain column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    /// Surface height in metres.
    pub h: f32,
    /// Slope of the surface, rise over run.
    pub slope: f32,
    /// Materials.
    pub strata: Strata,
    /// Grass blade probability `[0, 1]` (0 where nothing grows: rock,
    /// sand, water, pits, a game's own surface).
    pub grass: f32,
    /// Patch noise `[-1, 1]`.
    pub patch: f32,
    /// The column's biome (an index of the `biomes` stage's table; 0
    /// without one).
    pub biome: u8,
    /// Flora fields (zero unless built with `flora`).
    pub flora: FloraFields,
}

/// The slowly varying fields that shape grass and ground cover (the
/// local noise, blended with the biomes' parameters by the `biomes`
/// stage).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FloraFields {
    /// Share of dry straw blades `[0, 1]`.
    pub dry: f32,
    /// Grass height noise `[0, 1]`: short meadow to tall grass.
    pub tall: f32,
    /// Shortest and tallest blade, level 0 voxels.
    pub height: (f32, f32),
    /// Flower probability per column.
    pub flowers: f32,
    /// Understorey probability on columns without a blade.
    pub understorey: f32,
    /// Forest density `[0, 1]` (shade: sparser grass, mushrooms).
    pub forest: f32,
    /// Closed stand amount `[0, 1]` (0: open; the biomes' closed stands
    /// with their litter floor).
    pub stand: f32,
    /// Mushroom density (fraction of a full forest floor's).
    pub mushrooms: f32,
    /// Reed probability per column (the shore of a biome with reeds).
    pub reeds: f32,
    /// Wind direction in xz (unit length at grid points, slightly shorter
    /// between them).
    pub wind: (f32, f32),
}

impl FloraFields {
    /// The flora of a column without a biome: a meadow of the default
    /// heights with a few flowers.
    pub const PLAIN: Self = Self {
        dry: 0.0,
        tall: 0.0,
        height: (5.0, 11.0),
        flowers: 0.03,
        understorey: 0.0,
        forest: 0.0,
        stand: 0.0,
        mushrooms: 0.0,
        reeds: 0.0,
        wind: (1.0, 0.0),
    };
}

#[derive(Debug, Clone, Copy, Default)]
struct GridSample {
    h: f32,
    grass: f32,
    patch: f32,
    tall: f32,
    forest: f32,
    wind: (f32, f32),
}

/// Columns for a chunk plus margin, reused between chunks.
#[derive(Debug, Default)]
pub struct ColumnGrid {
    /// Global voxel (x, z) of column index (0, 0) (chunk min minus margin).
    pub origin: IVec2,
    /// `SIDE * SIDE` columns, x fastest.
    pub cols: Vec<Column>,
    /// Min surface height over the grid samples (metres).
    pub h_min: f32,
    /// Max surface height over the grid samples (metres).
    pub h_max: f32,
    grid: Vec<GridSample>,
    grid_w: usize,
    grid_origin: IVec2,
}

impl ColumnGrid {
    /// Column at chunk-local `(x, z)`, which may be in `-MARGIN..64+MARGIN`.
    #[inline]
    pub fn at(&self, x: i32, z: i32) -> &Column {
        &self.cols[((z + MARGIN) * SIDE + x + MARGIN) as usize]
    }

    /// Column at chunk-local `(x, z)` for a stage that changes it (a
    /// game's surface material, a road's height).
    #[inline]
    pub fn at_mut(&mut self, x: i32, z: i32) -> &mut Column {
        &mut self.cols[((z + MARGIN) * SIDE + x + MARGIN) as usize]
    }

    /// Sample the height grid for the chunk whose min voxel column is `base`
    /// at voxel size `vs`, and set `h_min`/`h_max`. Cheap enough to run for
    /// every chunk, including ones that turn out empty or solid.
    pub fn build_heights(&mut self, fields: &Fields, base: IVec2, vs: f32) {
        self.build_heights_by(base, vs, |x, z| fields.height(x, z));
    }

    /// [`ColumnGrid::build_heights`] for level `lod`, reading the grid
    /// from `cache` when another chunk of the same column sampled it.
    pub(crate) fn build_heights_cached(
        &mut self,
        fields: &Fields,
        cache: &super::height_cache::HeightCache,
        lod: u8,
        base: IVec2,
        vs: f32,
    ) {
        let key = (lod, base.x, base.y);
        let Some(heights) = cache.get(key) else {
            self.build_heights(fields, base, vs);
            cache.put(key, self.grid.iter().map(|s| s.h).collect());
            return;
        };
        self.origin = base - IVec2::splat(MARGIN);
        let g0 = self.origin.div_euclid(IVec2::splat(GRID));
        let g1 = (self.origin + IVec2::splat(SIDE - 1)).div_euclid(IVec2::splat(GRID)) + 1;
        self.grid.clear();
        self.grid.extend(heights.iter().map(|&h| GridSample {
            h,
            ..Default::default()
        }));
        self.h_min = heights.iter().copied().fold(f32::INFINITY, f32::min);
        self.h_max = heights.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        self.grid_w = (g1.x - g0.x + 1) as usize;
        self.grid_origin = g0;
    }

    /// [`ColumnGrid::build_heights`] with the surface height in metres
    /// at `(x, z)` metres given by `height` (a game's or the `flat`
    /// stage's height field).
    pub fn build_heights_by(&mut self, base: IVec2, vs: f32, height: impl Fn(f32, f32) -> f32) {
        self.origin = base - IVec2::splat(MARGIN);
        let g0 = self.origin.div_euclid(IVec2::splat(GRID));
        let g1 = (self.origin + IVec2::splat(SIDE - 1)).div_euclid(IVec2::splat(GRID)) + 1;
        let gw = (g1.x - g0.x + 1) as usize;
        let gh = (g1.y - g0.y + 1) as usize;
        self.grid.clear();
        self.h_min = f32::INFINITY;
        self.h_max = f32::NEG_INFINITY;
        for gz in g0.y..=g1.y {
            for gx in g0.x..=g1.x {
                let x = ((gx * GRID) as f32 + 0.5) * vs;
                let z = ((gz * GRID) as f32 + 0.5) * vs;
                let h = height(x, z);
                self.h_min = self.h_min.min(h);
                self.h_max = self.h_max.max(h);
                self.grid.push(GridSample {
                    h,
                    ..Default::default()
                });
            }
        }
        debug_assert_eq!(self.grid.len(), gw * gh);
        self.grid_w = gw;
        self.grid_origin = g0;
    }

    /// The ground sampled at global grid point `(gx, gz)` (in grid
    /// units: voxel column `gx * GRID`), which must lie in the grid (the
    /// chunk's columns and margin).
    #[inline]
    pub fn grid_height(&self, gx: i32, gz: i32) -> f32 {
        let i =
            (gz - self.grid_origin.y) as usize * self.grid_w + (gx - self.grid_origin.x) as usize;
        self.grid[i].h
    }

    /// The number of grid points ([`ColumnGrid::grid_point`]).
    pub fn grid_len(&self) -> usize {
        self.grid.len()
    }

    /// Grid point `i`'s position (metres, x and z, at voxel size `vs`)
    /// and its sampled ground: for a stage that samples its own slow
    /// field on the grid and interpolates it with
    /// [`ColumnGrid::interp_grid`].
    pub fn grid_point(&self, i: usize, vs: f32) -> (f32, f32, f32) {
        let gx = self.grid_origin.x + (i % self.grid_w) as i32;
        let gz = self.grid_origin.y + (i / self.grid_w) as i32;
        (
            ((gx * GRID) as f32 + 0.5) * vs,
            ((gz * GRID) as f32 + 0.5) * vs,
            self.grid[i].h,
        )
    }

    /// The values `vals` (one per grid point) bilinearly interpolated at
    /// chunk-local column `(x, z)` (in `-MARGIN..64+MARGIN`), the same
    /// weights as the columns' own fields.
    pub fn interp_grid<const N: usize>(&self, vals: &[[f32; N]], x: i32, z: i32) -> [f32; N] {
        let (i, fx, fz) = self.cell_of(self.origin.x + x + MARGIN, self.origin.y + z + MARGIN);
        let w = self.grid_w;
        let lerp = |p: f32, q: f32, t: f32| p + (q - p) * t;
        std::array::from_fn(|k| {
            lerp(
                lerp(vals[i][k], vals[i + 1][k], fx),
                lerp(vals[i + w][k], vals[i + w + 1][k], fx),
                fz,
            )
        })
    }

    /// Complete the columns (interpolation, slope, materials by `strata`)
    /// after [`ColumnGrid::build_heights`]. Grass height and forest shade
    /// are sampled at every level (coarse levels colour their turf by the
    /// blades); `flora` also samples the wind (only levels with blades
    /// lean them).
    pub fn build_columns(&mut self, fields: &Fields, strata: &StrataParams, vs: f32, flora: bool) {
        let g0 = self.grid_origin;
        let gw = self.grid_w;
        for (i, s) in self.grid.iter_mut().enumerate() {
            let gx = g0.x + (i % gw) as i32;
            let gz = g0.y + (i / gw) as i32;
            let x = ((gx * GRID) as f32 + 0.5) * vs;
            let z = ((gz * GRID) as f32 + 0.5) * vs;
            s.grass = fields.grass_density(x, z);
            s.patch = fields.patch(x, z);
            s.tall = fields.grass_height(x, z);
            s.forest = fields.forest_patch(x, z);
            if flora {
                s.wind = fields.wind(x, z);
            }
        }
        let n = (SIDE * SIDE) as usize;
        self.cols.clear();
        self.cols.reserve(n);
        for lz in 0..SIDE {
            for lx in 0..SIDE {
                let s = self.interp(self.origin.x + lx, self.origin.y + lz);
                self.cols.push(Column {
                    h: s.h,
                    slope: 0.0,
                    strata: Strata::layered(0, 0, 0.0),
                    grass: s.grass,
                    patch: s.patch,
                    biome: 0,
                    flora: FloraFields {
                        tall: s.tall,
                        forest: 0.5 * s.forest,
                        wind: s.wind,
                        ..FloraFields::PLAIN
                    },
                });
            }
        }
        // Slope from central differences (one-sided at the border).
        for lz in 0..SIDE {
            for lx in 0..SIDE {
                let h = |x: i32, z: i32| self.cols[(z * SIDE + x) as usize].h;
                let (x0, x1) = ((lx - 1).max(0), (lx + 1).min(SIDE - 1));
                let (z0, z1) = ((lz - 1).max(0), (lz + 1).min(SIDE - 1));
                let dx = (h(x1, lz) - h(x0, lz)) / ((x1 - x0) as f32 * vs);
                let dz = (h(lx, z1) - h(lx, z0)) / ((z1 - z0) as f32 * vs);
                let slope = (dx * dx + dz * dz).sqrt();
                // How far down the column's side is exposed: a sheer face
                // shows rock bands to the foot of its lowest neighbour.
                let low = h(x0, lz).min(h(x1, lz)).min(h(lx, z0)).min(h(lx, z1));
                let c = &mut self.cols[(lz * SIDE + lx) as usize];
                c.slope = slope;
                c.strata = strata.classify(c.h, slope, c.patch, fields.sea_level);
                if c.strata.banded {
                    c.strata.sub_depth = c.strata.sub_depth.max(c.h - low + 2.0 * vs);
                }
                if !strata.is_soil(c.strata.surface) || c.strata.banded {
                    c.grass = 0.0;
                }
            }
        }
    }

    /// The grid cell holding global voxel column `(vx, vz)`: the index of
    /// its low corner and the fractions across it.
    #[inline]
    fn cell_of(&self, vx: i32, vz: i32) -> (usize, f32, f32) {
        let g = IVec2::new(vx, vz).div_euclid(IVec2::splat(GRID));
        let fx = (vx - g.x * GRID) as f32 / GRID as f32;
        let fz = (vz - g.y * GRID) as f32 / GRID as f32;
        let i = ((g.y - self.grid_origin.y) as usize) * self.grid_w
            + (g.x - self.grid_origin.x) as usize;
        (i, fx, fz)
    }

    fn interp(&self, vx: i32, vz: i32) -> GridSample {
        let (i, fx, fz) = self.cell_of(vx, vz);
        let (a, b) = (self.grid[i], self.grid[i + 1]);
        let (c, d) = (self.grid[i + self.grid_w], self.grid[i + self.grid_w + 1]);
        let lerp = |p: f32, q: f32, t: f32| p + (q - p) * t;
        let mix =
            |f: fn(&GridSample) -> f32| lerp(lerp(f(&a), f(&b), fx), lerp(f(&c), f(&d), fx), fz);
        GridSample {
            h: mix(|s| s.h),
            grass: mix(|s| s.grass),
            patch: mix(|s| s.patch),
            tall: mix(|s| s.tall),
            forest: mix(|s| s.forest),
            wind: (mix(|s| s.wind.0), mix(|s| s.wind.1)),
        }
    }
}
