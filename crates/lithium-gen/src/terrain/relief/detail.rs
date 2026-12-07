//! Terrain detail (`[stage.detail]` of the `relief` stage): the metre-
//! to-tens-of-metres texture on top of the large forms, so ground that
//! sweeps at the scale of hundreds of metres is bumpy up close.
//!
//! - A **domain-warped fBm** from `wavelength_m` down to about a metre,
//!   each octave shaped between billows (rounded hummocks with creases
//!   between them: level, worn ground) and ridges (sharp crests, rounded
//!   troughs: steep, rugged, low-erosion ground).
//! - Its **amplitude** grows with the slope and on mountains, follows an
//!   erosion profile and the biome's `roughness_permille`, and fades on
//!   valley floors and at the shoreline.
//! - **Gullies** on steep ground: rills running straight downhill, one
//!   in most cells of a jittered grid, each turned to the local fall
//!   line, rounded across and tapering at its ends.
//! - **Outcrops**: rounded knobs with steep sides on a jittered cell
//!   grid, tall on slopes (where their faces turn to rock) and low
//!   boulders on level ground.
//!
//! The slope comes from the ground without detail on a fixed 8 m lattice,
//! memoised per thread (the cache never changes a result), so the detail
//! is a pure function of `(x, z)`: it agrees across chunk borders and
//! between levels of detail.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};

use serde::{Deserialize, Serialize};

use super::super::field::smoothstep;
use super::super::scars::hash_profile;
use crate::hash::{hash_u32, hash2};
use crate::math::noise::{gradient2, worley_point};
use crate::math::profile::{Profile, ProfilePoints};

/// Spacing of the slope lattice, metres.
const SLOPE_CELL: f32 = 8.0;
/// Slots of the per-thread lattice memo.
const SLOTS: usize = 4096;
/// The mean of `|n|` for gradient noise `n` (measured): centres the
/// billowed and ridged octaves on zero.
const ABS_MEAN: f32 = 0.24;
/// Scales a billowed octave's spread to the plain octave's.
const SHAPE_GAIN: f32 = 1.6;
/// Share of the rill grid's cells that hold a rill, in 256ths.
const RILL_CHANCE: u32 = 180;

static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// A lattice node's memo key: `(detail id, ground id, i, k)`.
type NodeKey = (u32, u32, i32, i32);

thread_local! {
    /// Lattice heights of [`Detail::slope`], direct-mapped:
    /// `(key, height)`.
    static NODES: RefCell<Vec<(NodeKey, f32)>> =
        RefCell::new(vec![((0, 0, 0, 0), 0.0); SLOTS]);
}

/// Parameters of the terrain detail. Lengths in metres or centimetres,
/// shares and slopes (rise over run) in per mille.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DetailConfig {
    /// Wavelength of the largest octave, metres (0: no detail).
    pub wavelength_m: u32,
    /// Octaves, each half the wavelength of the one before.
    pub octaves: u32,
    /// Each octave's amplitude over the one before on level ground, per
    /// mille (500 keeps the slopes of every octave alike; more is
    /// rougher up close: metre hummocks on a meadow).
    pub gain_permille: u32,
    /// The same on steep ground (less: a slope's bumps stay broad, so
    /// its rock and soil do not speckle).
    pub steep_gain_permille: u32,
    /// Wavelength of the domain warp, metres.
    pub warp_wavelength_m: u32,
    /// How far the warp moves a point, centimetres.
    pub warp_cm: u32,
    /// The largest octave's amplitude on level ground, centimetres.
    pub flat_cm: u32,
    /// Amplitude added on steep ground, centimetres.
    pub steep_cm: u32,
    /// Amplitude added on mountains (the relief's mountain mask),
    /// centimetres.
    pub mountain_cm: u32,
    /// The slope over which the ground counts from level to steep.
    pub slope_permille: [u32; 2],
    /// The amplitude factor by erosion: `[[erosion permille, factor
    /// permille], ...]` (empty: 1 everywhere).
    pub erosion: ProfilePoints,
    /// How much of the detail a valley floor smooths away, per mille.
    pub valley_permille: u32,
    /// Height above and below the sea level over which the detail fades
    /// out at the shoreline (no puddles of sea water on a beach),
    /// centimetres.
    pub shore_cm: u32,
    /// Size of a gully's cell, metres (0: none): a gully is 1-2 cells
    /// long and 0.3-0.6 of one wide.
    pub gully_spacing_m: u32,
    /// Depth of the deepest gully on steep ground, centimetres.
    pub gully_cm: u32,
    /// Size of an outcrop's cell, metres (0: none).
    pub outcrop_cell_m: u32,
    /// Share of the cells that hold an outcrop, per mille.
    pub outcrop_permille: u32,
    /// The tallest outcrop on steep ground, centimetres.
    pub outcrop_cm: u32,
    /// The widest outcrop's radius, centimetres.
    pub outcrop_radius_cm: u32,
    /// An outcrop's height on level ground, per mille of its height on
    /// steep ground (low boulders in a meadow).
    pub outcrop_flat_permille: u32,
}

impl DetailConfig {
    /// No detail (the engine's default; a pack sets `wavelength_m`),
    /// with the rest of a gentle default ready.
    pub const OFF: Self = Self {
        wavelength_m: 0,
        octaves: 6,
        gain_permille: 600,
        steep_gain_permille: 450,
        warp_wavelength_m: 60,
        warp_cm: 800,
        flat_cm: 40,
        steep_cm: 200,
        mountain_cm: 150,
        slope_permille: [150, 900],
        erosion: ProfilePoints::NONE,
        valley_permille: 700,
        shore_cm: 250,
        gully_spacing_m: 0,
        gully_cm: 80,
        outcrop_cell_m: 0,
        outcrop_permille: 300,
        outcrop_cm: 140,
        outcrop_radius_cm: 220,
        outcrop_flat_permille: 150,
    };

    /// Whether it makes any detail.
    pub fn is_on(&self) -> bool {
        self.wavelength_m > 0
    }

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.wavelength_m,
            self.octaves,
            self.gain_permille,
            self.steep_gain_permille,
            self.warp_wavelength_m,
            self.warp_cm,
            self.flat_cm,
            self.steep_cm,
            self.mountain_cm,
            self.slope_permille[0],
            self.slope_permille[1],
        ] {
            h.write_u32(v);
        }
        hash_profile(h, &self.erosion);
        for v in [
            self.valley_permille,
            self.shore_cm,
            self.gully_spacing_m,
            self.gully_cm,
            self.outcrop_cell_m,
            self.outcrop_permille,
            self.outcrop_cm,
            self.outcrop_radius_cm,
            self.outcrop_flat_permille,
        ] {
            h.write_u32(v);
        }
    }

    /// Why the parameters cannot make detail, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        self.erosion.check()?;
        if self.slope_permille[0] >= self.slope_permille[1] {
            return Err("detail: slope_permille must rise".into());
        }
        if self.outcrop_cell_m > 0 && 2 * self.outcrop_radius_cm > 100 * self.outcrop_cell_m {
            return Err("detail: an outcrop must fit in its cell".into());
        }
        Ok(())
    }

    /// The most the detail can raise the ground, metres (bounds for
    /// features that search the height range).
    pub fn max_m(&self) -> f32 {
        if !self.is_on() {
            return 0.0;
        }
        let g = self.gain_permille.max(self.steep_gain_permille) as f32 / 1000.0;
        let (mut sum, mut amp) = (0.0, 1.0);
        for _ in 0..self.octaves {
            sum += amp;
            amp *= g;
        }
        let erosion = Profile::of(&self.erosion, 1.0, 0.001, 1.0).max().max(1.0);
        // Times 2 for the roughest biome (`roughness_permille` 2000).
        let a = (self.flat_cm + self.steep_cm + self.mountain_cm) as f32 * erosion * 2.0 * 2.0;
        (a * sum * SHAPE_GAIN + self.gully_cm as f32 + self.outcrop_cm as f32) / 100.0
    }
}

impl Default for DetailConfig {
    fn default() -> Self {
        Self::OFF
    }
}

/// What the detail at one point depends on besides its position.
#[derive(Debug, Clone, Copy)]
pub struct DetailInput {
    /// The ground without detail, metres.
    pub ground: f32,
    /// The sea level, metres.
    pub sea: f32,
    /// The relief's mountain mask.
    pub mountain: f32,
    /// The relief's valley weight.
    pub valley: f32,
    /// The erosion field.
    pub erosion: f32,
    /// The biomes' roughness (their `roughness_permille` blended).
    pub rough: f32,
}

/// [`DetailConfig`] resolved for one seed.
#[derive(Debug, Clone)]
pub struct Detail {
    id: u32,
    seed: u32,
    inv_wavelength: f32,
    octaves: u32,
    gain: (f32, f32),
    inv_warp: f32,
    warp: f32,
    flat: f32,
    steep: f32,
    mountain: f32,
    slope: (f32, f32),
    erosion: Profile,
    valley: f32,
    shore: f32,
    inv_gully: f32,
    gully: f32,
    outcrop_cell: f32,
    outcrop_chance: f32,
    outcrop: f32,
    outcrop_r: f32,
    outcrop_flat: f32,
}

impl Detail {
    /// The detail of `c` under noise seed `seed`.
    pub fn new(c: &DetailConfig, seed: u32) -> Self {
        let pm = |v: u32| v as f32 / 1000.0;
        let cm = |v: u32| v as f32 / 100.0;
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            seed,
            inv_wavelength: if c.is_on() {
                1.0 / c.wavelength_m as f32
            } else {
                0.0
            },
            octaves: c.octaves.clamp(1, 10),
            gain: (
                pm(c.gain_permille).clamp(0.05, 0.95),
                pm(c.steep_gain_permille).clamp(0.05, 0.95),
            ),
            inv_warp: 1.0 / c.warp_wavelength_m.max(1) as f32,
            warp: cm(c.warp_cm),
            flat: cm(c.flat_cm),
            steep: cm(c.steep_cm),
            mountain: cm(c.mountain_cm),
            slope: (pm(c.slope_permille[0]), pm(c.slope_permille[1])),
            erosion: Profile::of(&c.erosion, 0.001, 0.001, 1.0),
            valley: pm(c.valley_permille),
            shore: cm(c.shore_cm).max(0.01),
            inv_gully: 1.0 / c.gully_spacing_m.max(1) as f32,
            gully: if c.gully_spacing_m > 0 {
                cm(c.gully_cm)
            } else {
                0.0
            },
            outcrop_cell: c.outcrop_cell_m as f32,
            outcrop_chance: pm(c.outcrop_permille),
            outcrop: if c.outcrop_cell_m > 0 {
                cm(c.outcrop_cm)
            } else {
                0.0
            },
            outcrop_r: cm(c.outcrop_radius_cm).max(0.1),
            outcrop_flat: pm(c.outcrop_flat_permille),
        }
    }

    /// Whether it makes any detail.
    #[inline]
    pub fn is_on(&self) -> bool {
        self.inv_wavelength > 0.0
    }

    /// The height the detail adds at `(x, z)`, metres. `ground` is the
    /// ground without detail (what the slope is measured on) and
    /// `ground_id` names it for the memo (one id per ground function).
    pub fn at(
        &self,
        x: f32,
        z: f32,
        i: &DetailInput,
        ground_id: u32,
        ground: &dyn Fn(f32, f32) -> f32,
    ) -> f32 {
        if !self.is_on() || i.rough <= 0.0 {
            return 0.0;
        }
        let (gx, gz) = self.slope(ground_id, x, z, ground);
        let g = (gx * gx + gz * gz).sqrt();
        let steep = smoothstep(self.slope.0, self.slope.1, g);
        let scale = i.rough
            * self.erosion.at(i.erosion)
            * smoothstep(0.0, self.shore, (i.ground - i.sea).abs())
            * (1.0 - self.valley * i.valley * (1.0 - steep));
        if scale <= 0.0 {
            return 0.0;
        }
        // Billows on level, worn ground, ridges on steep, rugged ground.
        let t = (-0.7 + 1.7 * steep.max(i.mountain) - 0.5 * i.erosion).clamp(-1.0, 1.0);
        let a = self.flat + self.steep * steep + self.mountain * i.mountain;
        let tex = self.texture(x, z, t, self.gain.0 + (self.gain.1 - self.gain.0) * steep);
        let mut h = a * tex;
        if self.gully > 0.0 && steep > 0.0 && g > 1e-3 {
            h -= self.gully * steep * self.gullies(x, z, gx / g, gz / g);
        }
        if self.outcrop > 0.0 {
            let k = self.outcrop_flat + (1.0 - self.outcrop_flat) * steep;
            h += self.outcrop * k * self.outcrops(x, z, tex);
        }
        h * scale
    }

    /// The warped fBm, each octave shaped by `t` in `[-1, 1]` (-1
    /// billows, 0 plain, 1 ridges) and `gain` times the one before;
    /// about `[-1, 1]` times the summed octave amplitudes.
    fn texture(&self, x: f32, z: f32, t: f32, gain: f32) -> f32 {
        let (u, v) = (x * self.inv_warp, z * self.inv_warp);
        let wx = x + self.warp * gradient2(self.seed ^ 0xD1, u, v);
        let wz = z + self.warp * gradient2(self.seed ^ 0xD2, u, v);
        let (mut sum, mut amp, mut f) = (0.0, 1.0, self.inv_wavelength);
        for o in 0..self.octaves {
            let s = hash_u32(self.seed ^ o.wrapping_mul(0x9E37_79B9));
            let (ox, oz) = (
                (s & 0xFFFF) as f32 * (1.0 / 4096.0),
                (s >> 16) as f32 * (1.0 / 4096.0),
            );
            let n = gradient2(s, wx * f + ox, wz * f + oz);
            let billow = SHAPE_GAIN * (n.abs() - ABS_MEAN);
            let shaped = if t < 0.0 {
                n - t * (billow - n)
            } else {
                n + t * (-billow - n)
            };
            sum += amp * shaped;
            amp *= gain;
            f *= 2.0;
        }
        sum
    }

    /// The deepest rill over `(x, z)` in `[0, 1]`: grooves along the
    /// fall line `(dx, dz)` (a unit vector), one in most cells of a
    /// jittered grid, each its own length, width and depth, rounded
    /// across and tapering at both ends.
    fn gullies(&self, x: f32, z: f32, dx: f32, dz: f32) -> f32 {
        let cell = 1.0 / self.inv_gully;
        let (cx, cz) = ((x / cell).floor() as i32, (z / cell).floor() as i32);
        let mut best = 0.0f32;
        for k in -2..=2 {
            for i in -2..=2 {
                let (px, pz, h) = worley_point(self.seed ^ 0x6E11, cx + i, cz + k, 1.0);
                if h & 0xFF >= RILL_CHANCE {
                    continue;
                }
                let u = |shift: u32| ((h >> shift) & 0xFF) as f32 / 255.0;
                let (lx, lz) = (x - px * cell, z - pz * cell);
                let along = (lx * dx + lz * dz) / (cell * (1.0 + u(8)));
                let across = (lx * -dz + lz * dx) / (cell * (0.15 + 0.15 * u(16)));
                if along.abs() >= 1.0 || across.abs() >= 1.0 {
                    continue;
                }
                let a = 1.0 - across * across;
                best = best.max((0.5 + 0.5 * u(24)) * a * a * (1.0 - along * along));
            }
        }
        best
    }

    /// The tallest outcrop over `(x, z)` in `[0, 1]`, its outline bent
    /// by the texture `tex`.
    fn outcrops(&self, x: f32, z: f32, tex: f32) -> f32 {
        let cell = self.outcrop_cell;
        let (cx, cz) = ((x / cell).floor() as i32, (z / cell).floor() as i32);
        let mut best = 0.0f32;
        for k in -1..=1 {
            for i in -1..=1 {
                let (px, pz, h) = worley_point(self.seed ^ 0x0C7, cx + i, cz + k, 0.8);
                if (h & 0xFFFF) as f32 / 65536.0 >= self.outcrop_chance {
                    continue;
                }
                let r = self.outcrop_r * (0.55 + 0.45 * ((h >> 16) & 0xFF) as f32 / 255.0);
                let (lx, lz) = (x - px * cell, z - pz * cell);
                let d = (lx * lx + lz * lz).sqrt() / r + 0.3 * tex;
                if d >= 1.0 {
                    continue;
                }
                let tall = 0.5 + 0.5 * (h >> 24) as f32 / 255.0;
                best = best.max(tall * (1.0 - smoothstep(0.55, 1.0, d)));
            }
        }
        best
    }

    /// The ground's gradient `(dh/dx, dh/dz)` at `(x, z)`: central
    /// differences on the [`SLOPE_CELL`] lattice, interpolated bilinearly
    /// (continuous, so the detail has no seams on the lattice lines).
    fn slope(
        &self,
        ground_id: u32,
        x: f32,
        z: f32,
        ground: &dyn Fn(f32, f32) -> f32,
    ) -> (f32, f32) {
        let (u, v) = (x / SLOPE_CELL, z / SLOPE_CELL);
        let (i, k) = (u.floor() as i32, v.floor() as i32);
        let (fu, fv) = (u - i as f32, v - k as f32);
        let node = |i: i32, k: i32| {
            let key = (self.id, ground_id, i, k);
            let slot =
                (hash2(self.id ^ ground_id.wrapping_mul(0x9E37_79B9), i, k) as usize) & (SLOTS - 1);
            let hit = NODES.with(|c| {
                let e = c.borrow()[slot];
                (e.0 == key).then_some(e.1)
            });
            hit.unwrap_or_else(|| {
                let h = ground(i as f32 * SLOPE_CELL, k as f32 * SLOPE_CELL);
                NODES.with(|c| c.borrow_mut()[slot] = (key, h));
                h
            })
        };
        let grad = |i: i32, k: i32| {
            (
                (node(i + 1, k) - node(i - 1, k)) * (0.5 / SLOPE_CELL),
                (node(i, k + 1) - node(i, k - 1)) * (0.5 / SLOPE_CELL),
            )
        };
        let (g00, g10, g01, g11) = (
            grad(i, k),
            grad(i + 1, k),
            grad(i, k + 1),
            grad(i + 1, k + 1),
        );
        let lerp2 =
            |a: (f32, f32), b: (f32, f32), t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        lerp2(lerp2(g00, g10, fu), lerp2(g01, g11, fu), fv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> DetailConfig {
        DetailConfig {
            wavelength_m: 32,
            gully_spacing_m: 7,
            outcrop_cell_m: 9,
            ..DetailConfig::OFF
        }
    }

    fn input(ground: f32) -> DetailInput {
        DetailInput {
            ground,
            sea: 0.0,
            mountain: 0.0,
            valley: 0.0,
            erosion: 0.0,
            rough: 1.0,
        }
    }

    /// Off by default; on, a pure function of the point (the memo never
    /// changes it), steeper ground rougher, valley floors smoother.
    #[test]
    fn detail_is_pure_and_follows_the_slope() {
        let flat = |_: f32, _: f32| 20.0;
        let ramp = |x: f32, _: f32| 20.0 + 0.8 * x;
        assert_eq!(
            Detail::new(&DetailConfig::OFF, 7).at(3.0, 4.0, &input(20.0), 0, &flat),
            0.0
        );
        let d = Detail::new(&on(), 7);
        let spread = |ground: &dyn Fn(f32, f32) -> f32, i: &DetailInput| {
            let (mut s, mut s2, n) = (0.0f64, 0.0f64, 4000);
            for j in 0..n {
                let (x, z) = ((j % 63) as f32 * 1.7, (j / 63) as f32 * 2.3);
                let h = d.at(x, z, i, 1, ground) as f64;
                assert_eq!(h, d.at(x, z, i, 1, ground) as f64);
                s += h;
                s2 += h * h;
            }
            let m = s / n as f64;
            (s2 / n as f64 - m * m).sqrt()
        };
        let level = spread(&flat, &input(20.0));
        let steep = spread(&ramp, &input(20.0));
        let valley = spread(
            &flat,
            &DetailInput {
                valley: 1.0,
                ..input(20.0)
            },
        );
        assert!(level > 0.05 && steep > 3.0 * level, "{level} {steep}");
        assert!(valley < 0.5 * level, "{valley} {level}");
    }
}
