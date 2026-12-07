//! Deep cave floors (generation.md §7, generation-math §8): below the
//! near-surface caves, cave systems on several floors down to about 100
//! m, joined by vertical shafts. Each floor is a [`CaveLayerConfig`] of
//! the `caves` stage: a depth band below the surface, its own tunnel and
//! cavern fields (the near-surface field's form) and its own sparse
//! regions, so deep caves are systems in clusters, not Swiss cheese. A
//! shaft is a floor whose tunnel field is stretched vertically. A
//! **channel** floor (`channel_width_cm` over 0) is instead one long
//! winding tunnel per region, a dry underground river: a flattened
//! ellipse with a flat floor around the zero line of a noise, its depth
//! wandering slowly within the band.
//!
//! The floors fold into one **normalised value** per point, the least
//! over the floors of the field over its threshold there (the threshold
//! scaled by the floor's band fade, its region and the cave floor's
//! fade): a voxel is air where the interpolated value is below 1, lava
//! where it is also below the lava level. The value is a pure function
//! of the point and of the ground height over it, sampled on the cave
//! grid's 4-voxel lattice, which is the height grid's lattice, so a grid
//! point's ground is a sample the columns already hold.

use serde::{Deserialize, Serialize};

use super::field::{CaveParams, feature_seed, smoothstep};
use crate::math::noise::{gradient2, gradient3};

/// Most cave floors a `caves` stage holds.
pub const MAX_LAYERS: usize = 8;
/// The normalised value where no floor reaches (nothing carves).
pub const SOLID: f32 = 8.0;
/// First generator feature number of the floors' noise seeds (four per
/// floor: two tunnel fields, the cavern field, the region).
const FEATURE_BASE: u32 = 40;

/// One deep cave floor (`[[stage.layer]]` of the `caves` stage). Lengths
/// in centimetres or metres, shares in per mille, the threshold in parts
/// per million.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaveLayerConfig {
    /// Top of the floor's band below the surface, centimetres.
    pub depth_min_cm: u32,
    /// Bottom of the band below the surface, centimetres.
    pub depth_max_cm: u32,
    /// Depth over which the field fades in at the band's top and out at
    /// its bottom, centimetres.
    pub fade_cm: u32,
    /// Carve threshold of the field, parts per million.
    pub threshold_ppm: u32,
    /// Wavelength of the two tunnel fields, centimetres.
    pub tunnel_wavelength_cm: u32,
    /// Vertical squash of the tunnel fields, per mille: over 1000 the
    /// tunnels run level, under 1000 they climb (a shaft at about 150).
    pub tunnel_squash_permille: u32,
    /// Wavelength of the cavern field, centimetres.
    pub cavern_wavelength_cm: u32,
    /// Vertical squash of the cavern field, per mille.
    pub cavern_squash_permille: u32,
    /// The cavern field's level above which a cavern opens, per mille
    /// (1000 or more: no caverns).
    pub cavern_level_permille: u32,
    /// How sharply a cavern's field falls past its level.
    pub cavern_gain: u32,
    /// Wavelength of the floor's regions, metres.
    pub region_wavelength_m: u32,
    /// Share of the ground over which the floor has caves, per mille.
    pub region_permille: u32,
    /// The floor fades out under ground higher than this over the sea,
    /// centimetres (over the last 15 m): under high mountains the rock
    /// stays whole, so a mountain view does not pay for cave walls inside
    /// it.
    pub ground_max_cm: i32,
    /// Over 0: the floor is a channel this wide, centimetres, winding
    /// along the zero lines of a noise of `tunnel_wavelength_cm` (the
    /// threshold and the cavern fields unused).
    pub channel_width_cm: u32,
    /// A channel's height, centimetres.
    pub channel_height_cm: u32,
}

impl Default for CaveLayerConfig {
    fn default() -> Self {
        Self {
            depth_min_cm: 2800,
            depth_max_cm: 4200,
            fade_cm: 400,
            threshold_ppm: 10_000,
            tunnel_wavelength_cm: 5000,
            tunnel_squash_permille: 2000,
            cavern_wavelength_cm: 8000,
            cavern_squash_permille: 2600,
            cavern_level_permille: 450,
            cavern_gain: 12,
            region_wavelength_m: 300,
            region_permille: 300,
            ground_max_cm: 6000,
            channel_width_cm: 0,
            channel_height_cm: 0,
        }
    }
}

impl CaveLayerConfig {
    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.depth_min_cm,
            self.depth_max_cm,
            self.fade_cm,
            self.threshold_ppm,
            self.tunnel_wavelength_cm,
            self.tunnel_squash_permille,
            self.cavern_wavelength_cm,
            self.cavern_squash_permille,
            self.cavern_level_permille,
            self.cavern_gain,
            self.region_wavelength_m,
            self.region_permille,
            self.ground_max_cm as u32,
            self.channel_width_cm,
            self.channel_height_cm,
        ] {
            h.write_u32(v);
        }
    }
}

/// One floor resolved for a seed: metres, fractions and noise seeds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaveLayer {
    /// Top of the band below the surface, metres.
    pub depth_min: f32,
    /// Bottom of the band, metres.
    pub depth_max: f32,
    fade: f32,
    threshold: f32,
    tunnel_wavelength: f32,
    tunnel_squash: f32,
    cavern_wavelength: f32,
    cavern_squash: f32,
    cavern_level: f32,
    cavern_gain: f32,
    region_wavelength: f32,
    region_lo: f32,
    ground_max: f32,
    /// A channel's half width and half height, metres (width 0: not a
    /// channel).
    channel: (f32, f32),
    seeds: [u32; 4],
}

impl CaveLayer {
    /// Floor `i` of `c` for world seed `seed`.
    pub fn new(c: &CaveLayerConfig, i: usize, seed: u64) -> Self {
        let cm = |v: u32| v as f32 / 100.0;
        let pm = |v: u32| v as f32 / 1000.0;
        let s = |k: u32| {
            let f = FEATURE_BASE + 4 * i as u32 + k;
            feature_seed(seed, f).wrapping_add(f)
        };
        Self {
            depth_min: cm(c.depth_min_cm),
            depth_max: cm(c.depth_max_cm.max(c.depth_min_cm + 100)),
            fade: cm(c.fade_cm.max(1)),
            threshold: c.threshold_ppm as f32 / 1_000_000.0,
            tunnel_wavelength: cm(c.tunnel_wavelength_cm.max(100)),
            tunnel_squash: pm(c.tunnel_squash_permille.max(1)),
            cavern_wavelength: cm(c.cavern_wavelength_cm.max(100)),
            cavern_squash: pm(c.cavern_squash_permille.max(1)),
            cavern_level: pm(c.cavern_level_permille),
            cavern_gain: c.cavern_gain as f32,
            region_wavelength: c.region_wavelength_m.max(1) as f32,
            // A gradient noise's spread is about 0.35 either side of 0.
            region_lo: 0.35 - 0.7 * pm(c.region_permille.min(1000)),
            ground_max: c.ground_max_cm as f32 / 100.0,
            channel: (
                cm(c.channel_width_cm) / 2.0,
                cm(c.channel_height_cm.max(100)) / 2.0,
            ),
            seeds: [s(0), s(1), s(2), s(3)],
        }
    }

    /// The floor's region weight in `[0, 1]` at `(x, z)`.
    #[inline]
    pub fn region(&self, x: f32, z: f32) -> f32 {
        let n = gradient2(
            self.seeds[3],
            x / self.region_wavelength,
            z / self.region_wavelength,
        );
        smoothstep(self.region_lo, self.region_lo + 0.15, n)
    }

    /// The band fade at depth `d` below the surface, in `[0, 1]`.
    #[inline]
    fn fade_at(&self, d: f32) -> f32 {
        ((d - self.depth_min) / self.fade).clamp(0.0, 1.0)
            * ((self.depth_max - d) / self.fade).clamp(0.0, 1.0)
    }

    /// The floor's field at `(x, y, z)` (the near-surface field's form).
    #[inline]
    fn field(&self, x: f32, y: f32, z: f32) -> f32 {
        let (u, v, w) = (
            x / self.tunnel_wavelength,
            y * (self.tunnel_squash / self.tunnel_wavelength),
            z / self.tunnel_wavelength,
        );
        let a = gradient3(self.seeds[0], u, v, w);
        let b = gradient3(self.seeds[1], u, v, w);
        let t = a * a + b * b;
        if self.cavern_level >= 1.0 {
            return t;
        }
        let c = gradient3(
            self.seeds[2],
            x / self.cavern_wavelength,
            y * (self.cavern_squash / self.cavern_wavelength),
            z / self.cavern_wavelength,
        );
        t.min(self.threshold * (1.0 + (self.cavern_level - c) * self.cavern_gain))
    }

    /// A channel floor's shape at `(x, z)`, depth `d` below the surface:
    /// under 1 inside. The distance from the centre line is the noise
    /// over its typical gradient across a zero line (about two a
    /// wavelength, measured); the floor is flat (fourth power below the
    /// centre), the roof rounded.
    #[inline]
    fn channel(&self, x: f32, z: f32, d: f32) -> f32 {
        let k = 1.0 / self.tunnel_wavelength;
        let across = gradient2(self.seeds[0], x * k, z * k).abs() * (0.5 * self.tunnel_wavelength);
        let mid = 0.5 * (self.depth_min + self.depth_max);
        let swing = 0.5 * (self.depth_max - self.depth_min) - self.channel.1;
        let centre = mid
            + swing * (2.5 * gradient2(self.seeds[1], 0.25 * x * k, 0.25 * z * k)).clamp(-1.0, 1.0);
        let u = across / self.channel.0;
        let v = (d - centre) / self.channel.1;
        let v2 = v * v;
        u * u + if v > 0.0 { v2 * v2 } else { v2 }
    }
}

/// The floors of a `caves` stage for one seed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeepCaves {
    /// The floors.
    pub layers: Vec<CaveLayer>,
    /// Lava fills carved voxels below this height, metres (`None`: no
    /// lava).
    pub lava_level: Option<f32>,
    /// The lava's material.
    pub lava: u8,
}

impl DeepCaves {
    /// Whether there are any floors.
    pub fn any(&self) -> bool {
        !self.layers.is_empty()
    }

    /// Shallowest top of any floor's band, metres.
    pub fn depth_min(&self) -> f32 {
        self.layers
            .iter()
            .map(|l| l.depth_min)
            .fold(f32::INFINITY, f32::min)
    }

    /// Deepest bottom of any floor's band, metres.
    pub fn depth_max(&self) -> f32 {
        self.layers.iter().map(|l| l.depth_max).fold(0.0, f32::max)
    }

    /// The normalised value at `(x, y, z)` under ground `h`, with each
    /// floor's region weight at the column in `regions` (indexed like
    /// the floors): below 1 the point is cave.
    #[inline]
    pub fn value(&self, cp: &CaveParams, regions: &[f32], x: f32, y: f32, z: f32, h: f32) -> f32 {
        let d = h - y;
        let floor = ((y - cp.floor) / cp.floor_fade).clamp(0.0, 1.0);
        if floor <= 0.0 {
            return SOLID;
        }
        let mut v = SOLID;
        for (l, &r) in self.layers.iter().zip(regions) {
            if r <= 0.0 || d <= l.depth_min || d >= l.depth_max {
                continue;
            }
            let high = ((l.ground_max - h) / 15.0).clamp(0.0, 1.0);
            if l.channel.0 > 0.0 {
                // Narrowing to nothing at its region's edge.
                let w = r * floor * high;
                if w > 0.0 {
                    v = v.min(l.channel(x, z, d) / w);
                }
                continue;
            }
            let thr = l.threshold * l.fade_at(d) * r * floor * high;
            if thr <= 0.0 {
                continue;
            }
            v = v.min(l.field(x, y, z) / thr);
        }
        v.min(SOLID)
    }

    /// Each floor's region weight at column `(x, z)` into `out`.
    #[inline]
    pub fn regions(&self, x: f32, z: f32, out: &mut [f32; MAX_LAYERS]) {
        for (o, l) in out.iter_mut().zip(&self.layers) {
            *o = l.region(x, z);
        }
    }
}

/// The deep value along one vertical voxel column, evaluated point by
/// point exactly as [`super::caves::CaveGrid::build_deep`] samples and
/// interpolates it (the same lattice points, heights and order of
/// operations), so a feature that looks for cave floors and ceilings
/// beyond its own box finds the voxels every box carves.
#[derive(Debug, Default)]
pub struct DeepLine {
    /// The value at each voxel of the scanned range, bottom first.
    pub v: Vec<f32>,
    /// The first voxel of the range (global level voxel).
    pub y0: i32,
    /// Ground over the column's first lattice corner, metres.
    pub ground: f32,
    planes: Vec<[f32; 4]>,
}

impl DeepLine {
    /// Scan voxel column `(x, z)` (global level voxels at voxel size
    /// `vs`) from voxel `y0` up to, not including, `y1`, the ground under
    /// each lattice corner from `fields` (the `relief` stage's height).
    /// Returns false (and scans nothing) when no floor has a region at
    /// any of the column's lattice corners.
    #[allow(clippy::too_many_arguments)] // reason: one call site per stage, every value distinct
    pub fn scan(
        &mut self,
        deep: &DeepCaves,
        fields: &super::field::Fields,
        cp: &CaveParams,
        x: i32,
        z: i32,
        y0: i32,
        y1: i32,
        vs: f32,
    ) -> bool {
        use super::caves::{GRID, cell_frac, interp};
        let gx = x.div_euclid(GRID) * GRID;
        let gz = z.div_euclid(GRID) * GRID;
        let mut corners = [(0.0f32, 0.0f32, 0.0f32, [0.0f32; MAX_LAYERS]); 4];
        let mut any = false;
        for (i, c) in corners.iter_mut().enumerate() {
            let (cx, cz) = (gx + GRID * (i as i32 & 1), gz + GRID * (i as i32 >> 1));
            let (px, pz) = ((cx as f32 + 0.5) * vs, (cz as f32 + 0.5) * vs);
            let mut r = [0.0; MAX_LAYERS];
            deep.regions(px, pz, &mut r);
            any |= r.iter().any(|&w| w > 0.0);
            *c = (px, pz, 0.0, r);
        }
        self.v.clear();
        self.y0 = y0;
        if !any || y1 <= y0 {
            return false;
        }
        for c in &mut corners {
            c.2 = fields.height(c.0, c.1);
        }
        self.ground = corners[0].2;
        let n = deep.layers.len();
        let p0 = y0.div_euclid(GRID);
        let p1 = (y1 - 1).div_euclid(GRID) + 1;
        self.planes.clear();
        for gy in p0..=p1 {
            let py = ((gy * GRID) as f32 + 0.5) * vs;
            let mut row = [0.0; 4];
            for (o, c) in row.iter_mut().zip(&corners) {
                *o = deep.value(cp, &c.3[..n], c.0, py, c.1, c.2);
            }
            self.planes.push(row);
        }
        let (fx, fz) = (cell_frac(x), cell_frac(z));
        for y in y0..y1 {
            let j = (y.div_euclid(GRID) - p0) as usize;
            let (a, b) = (self.planes[j], self.planes[j + 1]);
            // Corner (i, j, k) at index i + 2j + 4k; a row is x + 2z.
            let c = [a[0], a[1], b[0], b[1], a[2], a[3], b[2], b[3]];
            self.v.push(interp(c, fx, cell_frac(y), fz));
        }
        true
    }

    /// The value at voxel `y` of the scanned range.
    #[inline]
    pub fn at(&self, y: i32) -> f32 {
        self.v[(y - self.y0) as usize]
    }
}
