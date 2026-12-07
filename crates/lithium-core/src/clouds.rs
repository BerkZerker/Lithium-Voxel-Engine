//! The cloud field (three-dimensional, `docs/systems/sky.md`, sky-math
//! §2): which cloud cells hold cloud, as an integer function of the cell
//! and the world tick.
//!
//! The clouds are drawn as a render-side voxel volume (2 m cells by
//! default, a layer from about 120 m up to 256 m above it that the camera
//! can fly into), but where they are is decided here, with integers only,
//! so that every machine agrees on them. The renderer evaluates the same function on the GPU (the WGSL
//! twin in `cloud_field.wgsl`, checked equal by an ignored GPU
//! test).
//!
//! - **Noise.** [`CloudField::noise`]: hashed lattice values (one
//!   lowbias32 round, a byte each) at two periods in cells, bilinear in
//!   integers, the coarse octave weighted twice the fine one.
//! - **Density.** [`CloudField::density`]: the noise above the coverage
//!   threshold, doubled, 0 to 255; 0 is clear sky. It is the column's base
//!   density: where rain is heaviest.
//! - **Column.** [`CloudField::column`]: the cells of a column from the
//!   layer's base upward, a bit each (up to [`MAX_HEIGHT_CELLS`]). A
//!   cumulus profile: a dome whose height grows with the base density
//!   and with a slow per-cloud height scale (flat bases, tall dense
//!   cores, clouds of different heights), eaten at its sides and top by
//!   two octaves of hashed 3D value noise (lumpy, stepped silhouettes).
//! - **Drift.** [`CloudDrift`]: the field moves with the quantised
//!   prevailing wind by a whole number of micrometres per tick, so the
//!   cell a world position falls in at tick `t` is a pure function of
//!   `t` ([`CloudDrift::cloud_cell`]).

use crate::wind::PrevailingWind;

/// Salt of the coarse octave's lattice.
const SALT_COARSE: u32 = 0x2F6B_1C4D;
/// Salt of the fine octave's lattice.
const SALT_FINE: u32 = 0x7A31_9E05;
/// Salt of the per-cloud height scale's lattice.
const SALT_HEIGHT: u32 = 0x5C1E_83A7;
/// Salts of the two 3D erosion octaves' lattices.
const SALT_EROSION: [u32; 2] = [0x13D7_6B29, 0x6E45_F08B];
/// Salt of the base-lift octave.
const SALT_BASE: u32 = 0x3B9F_47D1;
/// Simulation ticks per second (`clock::STEPS_PER_SECOND /
/// clock::STEPS_PER_TICK`).
const TICKS_PER_SECOND: i64 =
    crate::clock::STEPS_PER_SECOND as i64 / crate::clock::STEPS_PER_TICK as i64;
/// Micrometres per quarter metre.
const UM_PER_QUARTER_M: i64 = 250_000;
/// Longest 2D lattice period, cells.
pub const MAX_PERIOD_CELLS: u32 = 1024;
/// Longest 3D erosion lattice period, cells.
pub const MAX_EROSION_PERIOD_CELLS: u32 = 16;
/// Most cells a column holds (the bits of [`CloudColumn`]).
pub const MAX_HEIGHT_CELLS: u32 = 128;
/// The erosion noise below which it adds cloud past the dome (lumps)
/// instead of eating it, of 255.
const BULGE: i32 = 64;
/// The smallest per-cloud height scale, of 255: the lowest clouds stand
/// three-eighths as tall as the tallest.
const HEIGHT_SCALE_MIN: u32 = 96;

/// The cells of one column, bit `k` the cell `k` cells above the layer's
/// base (WGSL twin: a `vec4<u32>`, word `k / 32`).
pub type CloudColumn = u128;

/// One lowbias32 round of `h` (WGSL twin: `cloud_mix`).
#[inline]
fn mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    h
}

/// A lattice value in `0..=255`: one lowbias32 round of the seed and the
/// coordinates (WGSL twin: `cloud_lattice` in `cloud_field.wgsl`).
#[inline]
pub fn lattice(seed: u32, x: i32, z: i32) -> u32 {
    mix(seed ^ (x as u32).wrapping_mul(0x9E37_79B1) ^ (z as u32).wrapping_mul(0x85EB_CA77)) >> 24
}

/// A 3D lattice value in `0..=255` (WGSL twin: `cloud_lattice3`).
#[inline]
pub fn lattice3(seed: u32, x: i32, y: i32, z: i32) -> u32 {
    mix(seed
        ^ (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0xC2B2_AE3D)
        ^ (z as u32).wrapping_mul(0x85EB_CA77))
        >> 24
}

/// The smoothstep weight of fraction `f` of `p` in 1/256: `t = 256 f / p`
/// (floored), `t^2 (768 - 2t) / 65536` (WGSL twin: `cloud_smooth`).
#[inline]
fn smooth(f: u32, p: u32) -> u32 {
    let t = f * 256 / p;
    t * t * (768 - 2 * t) / 65536
}

/// One octave of integer value noise in `0..=255` at cell `c`: lattice
/// points every `period` cells, smoothstep-interpolated between them
/// with integer weights in 1/256 (rounded domes, not the pointed peaks
/// of bilinear noise; WGSL twin: `cloud_octave`).
#[inline]
pub fn octave(seed: u32, c: [i32; 2], period: u32) -> u32 {
    let p = period.clamp(1, MAX_PERIOD_CELLS) as i32;
    let (ix, fx) = (c[0].div_euclid(p), c[0].rem_euclid(p) as u32);
    let (iz, fz) = (c[1].div_euclid(p), c[1].rem_euclid(p) as u32);
    let p = p as u32;
    let (wx, wz) = (smooth(fx, p), smooth(fz, p));
    let v = |dx: i32, dz: i32| lattice(seed, ix.wrapping_add(dx), iz.wrapping_add(dz));
    let a = v(0, 0) * (256 - wx) + v(1, 0) * wx;
    let b = v(0, 1) * (256 - wx) + v(1, 1) * wx;
    (a * (256 - wz) + b * wz) / 65536
}

/// One octave of 3D value noise along a column: for column `c` and
/// period `period`, the noise of cell `k` (`0..=255`) is
/// [`ColumnOctave::at`]. The bilinear sums in x and z at each lattice
/// level are taken once per column (WGSL twin: `cloud_octave3_level` and
/// the column loop in `cloud_column`).
struct ColumnOctave {
    seed: u32,
    ix: i32,
    iz: i32,
    fx: u32,
    fz: u32,
    p: u32,
}

impl ColumnOctave {
    fn new(seed: u32, c: [i32; 2], period: u32) -> Self {
        let p = period.clamp(1, MAX_EROSION_PERIOD_CELLS) as i32;
        Self {
            seed,
            ix: c[0].div_euclid(p),
            iz: c[1].div_euclid(p),
            fx: c[0].rem_euclid(p) as u32,
            fz: c[1].rem_euclid(p) as u32,
            p: p as u32,
        }
    }

    /// The bilinear sum (times `p^2`) at lattice level `j`.
    fn level(&self, j: i32) -> u32 {
        let (p, fx, fz) = (self.p, self.fx, self.fz);
        let v = |dx: i32, dz: i32| {
            lattice3(
                self.seed,
                self.ix.wrapping_add(dx),
                j,
                self.iz.wrapping_add(dz),
            )
        };
        let a = v(0, 0) * (p - fx) + v(1, 0) * fx;
        let b = v(0, 1) * (p - fx) + v(1, 1) * fx;
        a * (p - fz) + b * fz
    }

    /// The noise at cell `k` of the column, `0..=255`: trilinear, one
    /// division at the end.
    fn at(&self, k: u32) -> u32 {
        let p = self.p;
        let j = (k / p) as i32;
        let fy = k % p;
        (self.level(j) * (p - fy) + self.level(j + 1) * fy) / (p * p * p)
    }
}

/// The cloud field of a world: what [`CloudField::column`] needs, all
/// integers (WGSL twin: the `CloudFrame` fields of the same names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CloudField {
    /// Seed of the lattices.
    pub seed: u32,
    /// Coverage, 0 (clear) to 255 (overcast): the noise must exceed
    /// `255 - coverage` for a column to hold cloud.
    pub coverage: u32,
    /// Lattice periods in cells: coarse (the cloud banks, and the
    /// per-cloud height scale) and fine (their ragged edges).
    pub periods: [u32; 2],
    /// Tallest column, cells (at most [`MAX_HEIGHT_CELLS`]).
    pub height_cells: u32,
    /// How strongly the 3D noise eats the profile, 0 to 255.
    pub erosion: u32,
    /// Lattice periods of the two 3D erosion octaves, cells (the coarse
    /// counts three times).
    pub erosion_periods: [u32; 2],
    /// Most cells a column's base is lifted: thin columns (a cloud's
    /// edges) by up to all of it, dense cores by a third at most, by a
    /// noise on the fine period, so the underside is a lumpy lens instead
    /// of one flat plate.
    pub base_lift: u32,
}

impl CloudField {
    /// The field of `seed` with `coverage` and `erosion` in `0..=1`
    /// (rounded to 1/255).
    pub fn new(
        seed: u32,
        coverage: f32,
        periods: [u32; 2],
        height_cells: u32,
        erosion: f32,
        erosion_periods: [u32; 2],
    ) -> Self {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        Self {
            seed,
            coverage: byte(coverage),
            periods: periods.map(|p| p.clamp(1, MAX_PERIOD_CELLS)),
            height_cells: height_cells.clamp(1, MAX_HEIGHT_CELLS),
            erosion: byte(erosion),
            erosion_periods: erosion_periods.map(|p| p.clamp(1, MAX_EROSION_PERIOD_CELLS)),
            base_lift: 0,
        }
    }

    /// The same field with bases lifted by up to `cells`
    /// ([`CloudField::base_lift`], at most [`MAX_HEIGHT_CELLS`]).
    pub fn with_base_lift(mut self, cells: u32) -> Self {
        self.base_lift = cells.min(MAX_HEIGHT_CELLS);
        self
    }

    /// Cells cleared at the base of cloud column `c` with base density
    /// `d`: `base_lift (2 (255 - d) + n) / 765`, `n` the fine-period
    /// octave (WGSL twin: `cloud_base_lift`).
    pub fn lift_cells(&self, c: [i32; 2], d: u32) -> u32 {
        if self.base_lift == 0 {
            return 0;
        }
        let n = octave(self.seed ^ SALT_BASE, c, self.periods[1]);
        self.base_lift * (2 * (255 - d.min(255)) + n) / 765
    }

    /// The noise at cloud column `c`, `0..=255`: the coarse octave twice,
    /// the fine once, over three.
    pub fn noise(&self, c: [i32; 2]) -> u32 {
        let coarse = octave(self.seed ^ SALT_COARSE, c, self.periods[0]);
        let fine = octave(self.seed ^ SALT_FINE, c, self.periods[1]);
        (2 * coarse + fine) / 3
    }

    /// Base density of cloud column `c`, `0..=255` (0: clear):
    /// `clamp(2 (noise + coverage - 255), 0, 255)`. Where it is high the
    /// column is tall and rain heaviest.
    pub fn density(&self, c: [i32; 2]) -> u8 {
        let n = self.noise(c) as i32 + self.coverage.min(255) as i32 - 255;
        (2 * n).clamp(0, 255) as u8
    }

    /// The height the dome of column `c` can reach, cells: the tallest
    /// column scaled by a slow per-cloud factor (three-eighths to all of it).
    pub fn reach_cells(&self, c: [i32; 2]) -> u32 {
        let o = octave(self.seed ^ SALT_HEIGHT, c, self.periods[0]);
        let scale = HEIGHT_SCALE_MIN + o * (255 - HEIGHT_SCALE_MIN) / 255;
        (self.height_cells.clamp(1, MAX_HEIGHT_CELLS) * scale).div_ceil(255)
    }

    /// The cells of cloud column `c` (bit `k`: `k` cells above the base).
    ///
    /// With the base density `p` and reach `r` cells, the dome leaves
    /// `q = p - 255 (2k + 1)^2 /
    /// (2r)^2` (integer division) at cell `k`. The two 3D octaves (the
    /// coarse three times, over four) give `E` in `0..=255`, and the cell
    /// holds cloud while `255^2 q > erosion (E - BULGE) p`: where little
    /// of the column's density is left (its top, the short columns at a
    /// cloud's sides) the noise eats cells, and where it is low it adds
    /// lumps past the dome; dense cores stand.
    pub fn column(&self, c: [i32; 2]) -> CloudColumn {
        let d = self.density(c) as i32;
        if d == 0 {
            return 0;
        }
        let r = self.reach_cells(c) as i32;
        let span = 4 * r * r;
        let coarse = ColumnOctave::new(self.seed ^ SALT_EROSION[0], c, self.erosion_periods[0]);
        let fine = ColumnOctave::new(self.seed ^ SALT_EROSION[1], c, self.erosion_periods[1]);
        let erosion = self.erosion as i32;
        let lift = self.lift_cells(c, d as u32) as i32;
        let mut mask: CloudColumn = 0;
        for k in 0..MAX_HEIGHT_CELLS as i32 {
            let q = (d * span - 255 * (2 * k + 1) * (2 * k + 1)) / span;
            if q <= -d {
                // No lump reaches past this (the dome only falls).
                break;
            }
            let ku = k as u32;
            let e = (3 * coarse.at(ku) + fine.at(ku)) as i32 / 4;
            if k >= lift && 65025 * q > erosion * (e - BULGE) * d {
                mask |= 1 << k;
            }
        }
        mask
    }

    /// Whether cloud cell `k` of column `c` holds cloud.
    pub fn cell(&self, c: [i32; 2], k: u32) -> bool {
        k < MAX_HEIGHT_CELLS && self.column(c) >> k & 1 != 0
    }
}

/// How the cloud field moves: micrometres per tick along x and z, from
/// the quantised prevailing wind (integers only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CloudDrift {
    /// Drift per tick, micrometres (x, z).
    pub per_tick_um: [i64; 2],
    /// Cell edge, micrometres.
    pub cell_um: i64,
}

impl CloudDrift {
    /// The drift of a field of `cell_m` cells blown by `wind` at
    /// `factor_permille` / 1000 of its speed (`wind_factor` in
    /// `sky.toml`; the wind aloft is stronger).
    pub fn new(wind: PrevailingWind, factor_permille: u32, cell_m: f32) -> Self {
        let (cx, cz) = wind.dir_q16();
        let um_per_tick = wind.speed_q as i64 * UM_PER_QUARTER_M * factor_permille as i64;
        // speed (um/s) * factor / 1000 * dir / 65536 / ticks per second.
        let div = 1000 * 65536 * TICKS_PER_SECOND;
        Self {
            per_tick_um: [
                (um_per_tick * cx).div_euclid(div),
                (um_per_tick * cz).div_euclid(div),
            ],
            cell_um: ((cell_m.max(0.25) as f64) * 1.0e6).round() as i64,
        }
    }

    /// The field's offset at `tick`, micrometres.
    pub fn at_tick(&self, tick: u64) -> [i64; 2] {
        let t = tick.min(i64::MAX as u64) as i64;
        self.per_tick_um.map(|v| v.wrapping_mul(t))
    }

    /// The field's offset at `tick` in whole cells (floor).
    pub fn cells_at_tick(&self, tick: u64) -> [i64; 2] {
        let cell = self.cell_um.max(1);
        self.at_tick(tick).map(|v| v.div_euclid(cell))
    }

    /// The cloud cell a world cell (`floor(x / cell)`, `floor(z / cell)`)
    /// lies under at `tick`: the world cell less the drift, wrapping like
    /// the GPU's 32-bit integers.
    pub fn cloud_cell(&self, world_cell: [i64; 2], tick: u64) -> [i32; 2] {
        let d = self.cells_at_tick(tick);
        [
            world_cell[0].wrapping_sub(d[0]) as i32,
            world_cell[1].wrapping_sub(d[1]) as i32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(coverage: f32) -> CloudField {
        CloudField::new(1, coverage, [128, 24], 128, 0.6, [8, 2])
    }

    #[test]
    fn octaves_are_integer_smoothstep_and_hit_the_lattice() {
        let s = 77;
        for (x, z) in [(0, 0), (32, -64), (-32, 96)] {
            assert_eq!(octave(s, [x, z], 32), lattice(s, x / 32, z / 32));
        }
        // Halfway between two lattice points: their mean (the smoothstep
        // weight of a half is a half).
        assert_eq!(smooth(16, 32), 128);
        let a = lattice(s, 0, 0);
        let b = lattice(s, 1, 0);
        assert_eq!(octave(s, [16, 0], 32), (a * 128 + b * 128) * 256 / 65536);
        // Flat at the lattice points: a cell off one barely moves.
        assert!(smooth(1, 32) < 2 && smooth(31, 32) > 254);
        // Negative cells use the lattice point below (floor).
        assert_eq!(octave(s, [-1, 0], 32), {
            let (a, b) = (lattice(s, -1, 0), lattice(s, 0, 0));
            let w = smooth(31, 32);
            (a * (256 - w) + b * w) * 256 / 65536
        });
    }

    #[test]
    fn the_column_octave_is_trilinear_noise() {
        // At lattice points it is the lattice; between, the weighted mean
        // (one floor at the end).
        let (s, p) = (9, 3);
        for c in [[0, 0], [3, -6], [-3, 9]] {
            let o = ColumnOctave::new(s, c, p);
            for j in 0..4 {
                let want = lattice3(s, c[0].div_euclid(3), j, c[1].div_euclid(3));
                assert_eq!(o.at(3 * j as u32), want);
            }
        }
        let o = ColumnOctave::new(s, [1, 0], p);
        let (a, b) = (lattice3(s, 0, 0, 0), lattice3(s, 1, 0, 0));
        let (c, d) = (lattice3(s, 0, 1, 0), lattice3(s, 1, 1, 0));
        let want = ((a * 2 + b) * 3 * 2 + (c * 2 + d) * 3) / 27;
        assert_eq!(o.at(1), want);
    }

    #[test]
    fn coverage_scales_the_cloudy_share() {
        let share = |f: &CloudField| {
            let mut n = 0;
            for z in -128..128 {
                for x in -128..128 {
                    n += (f.column([x * 2, z * 2]) != 0) as u32;
                }
            }
            n as f32 / 65536.0
        };
        assert_eq!(share(&field(0.0)), 0.0);
        assert!(share(&field(1.0)) > 0.9);
        let (a, b, c) = (share(&field(0.4)), share(&field(0.5)), share(&field(0.6)));
        assert!(a < b && b < c, "{a} {b} {c}");
        assert!((0.1..0.6).contains(&b), "{b}");
    }

    /// Statistics of the cumulus columns over a patch of sky: heights,
    /// bases and gaps.
    #[test]
    fn columns_are_cumulus_flat_based_varied_and_eroded() {
        let f = field(0.45);
        let mut tops = Vec::new();
        let (mut based, mut gaps, mut cloudy) = (0, 0, 0);
        for z in 0..512 {
            for x in 0..512 {
                let m = f.column([x * 2, z * 2]);
                if m == 0 {
                    continue;
                }
                cloudy += 1;
                let top = 128 - m.leading_zeros();
                tops.push(top);
                based += (m & 1) as u32;
                // A hole below the top: the erosion ate a cell inside.
                gaps += (m.count_ones() < top) as u32;
                assert!(top <= 128);
            }
        }
        tops.sort_unstable();
        let p = |q: usize| tops[tops.len() * q / 100];
        // Columns of many heights, the tallest above 120 m of 2 m cells.
        eprintln!(
            "tops p10 {} p50 {} p90 {} p99 {}",
            p(10),
            p(50),
            p(90),
            p(99)
        );
        assert!(
            p(10) < p(50) / 2 && p(99) > 60,
            "{} {} {}",
            p(10),
            p(50),
            p(99)
        );
        assert!(p(99) <= 128);
        // Most stand on the base (flat bottoms); the erosion leaves holes
        // in some (lumpy sides and tops), not in all.
        assert!(based * 10 > cloudy * 7, "{based} of {cloudy}");
        assert!(
            gaps * 40 > cloudy && gaps * 2 < cloudy,
            "{gaps} of {cloudy}"
        );
        // The cell query agrees with the mask.
        let m = f.column([100, 37]);
        assert!((0..128).all(|k| f.cell([100, 37], k) == (m >> k & 1 != 0)));
    }

    #[test]
    fn lifted_bases_rise_most_at_thin_edges() {
        let flat = field(0.7);
        let lifted = flat.with_base_lift(12);
        let (mut thin, mut dense) = (Vec::new(), Vec::new());
        for i in 0..4000 {
            let c = [(i % 80) * 7, (i / 80) * 9];
            let d = flat.density(c) as u32;
            if d == 0 {
                continue;
            }
            let lift = lifted.lift_cells(c, d);
            assert!(
                lift <= 12 && (d < 255 || lift <= 4),
                "{c:?}: {d} lifts {lift}"
            );
            // The lifted column is the flat one with its lowest cells
            // cleared.
            let mask = flat.column(c) & !((1u128 << lift) - 1);
            assert_eq!(lifted.column(c), mask, "{c:?}");
            if d < 64 {
                thin.push(lift);
            } else if d > 160 {
                dense.push(lift);
            }
        }
        let mean = |v: &[u32]| v.iter().sum::<u32>() as f32 / v.len().max(1) as f32;
        assert!(!thin.is_empty() && !dense.is_empty());
        assert!(mean(&thin) > mean(&dense) + 3.0, "{thin:?} {dense:?}");
    }

    #[test]
    fn the_drift_follows_the_prevailing_wind_tick_by_tick() {
        // +x at 3 m/s (12 quarter metres), the wind factor 1: 0.15 m a tick.
        let w = PrevailingWind {
            sector: 0,
            speed_q: 12,
        };
        let d = CloudDrift::new(w, 1000, 4.0);
        assert_eq!(d.per_tick_um, [150_000, 0]);
        assert_eq!(d.at_tick(20), [3_000_000, 0]);
        // A 4 m cell moves on every 26.7 ticks.
        assert_eq!(d.cells_at_tick(26), [0, 0]);
        assert_eq!(d.cells_at_tick(27), [1, 0]);
        assert_eq!(d.cloud_cell([5, -3], 27), [4, -3]);
        // Towards +z (sector 4) at half the factor; west (sector 8).
        let s = CloudDrift::new(PrevailingWind { sector: 4, ..w }, 500, 4.0);
        assert_eq!(s.per_tick_um, [0, 75_000]);
        let west = CloudDrift::new(PrevailingWind { sector: 8, ..w }, 1000, 4.0);
        assert_eq!(west.per_tick_um, [-150_000, 0]);
        assert_eq!(west.cells_at_tick(1), [-1, 0]);
    }
}
