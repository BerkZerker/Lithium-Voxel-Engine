//! Cave decorations (generation.md §7, generation-math §8): stalactites,
//! stalagmites and columns of dripstone, crystal clusters, glowing
//! mushrooms and glowing moss in the deep cave floors.
//!
//! A decoration stands on a cave floor or hangs from a ceiling. Sites
//! are vertical voxel lines on a jittered grid; a site's floors and
//! ceilings are found by scanning the deep value along its line
//! ([`DeepLine`], the same bits every box carves with), so a stalactite
//! whose ceiling lies two chunks up is drawn the same in every box it
//! reaches. Each floor or ceiling on a line rolls for one feature by
//! the features' chances and regions. Decorations fill only deep cave
//! air above the lava; moss replaces the top voxel of a cave floor.

use glam::{IVec3, Vec3};
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::deep_caves::{DeepCaves, DeepLine};
use super::field::{CaveParams, Fields, feature_seed, smoothstep};
use super::stages::Scratch;
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, hash3, next, unit, value2};
use crate::math::noise::gradient2;
use crate::math::{cos, sin};
use crate::registry::GenError;

/// Placement salt of the decorations.
pub(crate) const GROTTO_SALT: u32 = 0x5851_F42D;
/// First generator feature number of the features' region noises.
const FEATURE_BASE: u32 = 96;
/// Most features a `grotto` stage lists.
pub const MAX_FEATURES: usize = 12;

/// The form of a cave decoration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrottoShape {
    /// A cone hanging from a ceiling.
    #[default]
    Stalactite,
    /// A cone rising from a floor.
    Stalagmite,
    /// A waisted pillar from a floor to the ceiling over it (where the
    /// cave is at most `length_max_cm` high).
    Column,
    /// Three to six hexagonal shards fanning out of a floor or ceiling,
    /// each of one of the listed materials.
    Crystals,
    /// A mushroom: a stem (the second material) and a dome cap (the
    /// first).
    Mushroom,
}

/// One kind of decoration (`[[stage.feature]]` of the `grotto` stage).
/// Lengths in centimetres or metres, shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrottoFeature {
    /// The form.
    pub shape: GrottoShape,
    /// Materials: the rock of a cone or column, a crystal cluster's
    /// choices (one per cluster), a mushroom's cap and stem (required:
    /// none by default).
    pub materials: Vec<String>,
    /// Chance a floor or ceiling on a site line takes this feature, per
    /// mille (scaled by the region).
    pub chance_permille: u32,
    /// Shortest length (a cone's, a shard's, a mushroom's height),
    /// centimetres; a column's lowest cave.
    pub length_min_cm: u32,
    /// Longest length; a column's highest cave.
    pub length_max_cm: u32,
    /// Smallest radius (a cone's or column's base, a shard's, a
    /// mushroom's cap), centimetres.
    pub radius_min_cm: u32,
    /// Largest radius, centimetres.
    pub radius_max_cm: u32,
    /// Shallowest depth below the surface it grows at, centimetres.
    pub depth_min_cm: u32,
    /// Wavelength of the regions it grows in, metres (0: everywhere).
    pub region_wavelength_m: u32,
    /// Share of the ground over which it grows, per mille.
    pub region_permille: u32,
}

impl Default for GrottoFeature {
    fn default() -> Self {
        Self {
            shape: GrottoShape::Stalactite,
            materials: Vec::new(),
            chance_permille: 250,
            length_min_cm: 50,
            length_max_cm: 250,
            radius_min_cm: 15,
            radius_max_cm: 55,
            depth_min_cm: 0,
            region_wavelength_m: 0,
            region_permille: 1000,
        }
    }
}

/// Parameters of the `grotto` stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrottoConfig {
    /// Side of the square that holds one site line, centimetres.
    pub cell_cm: u32,
    /// The moss on cave floors (empty: none).
    pub moss: String,
    /// The rock moss grows on.
    pub moss_on: Vec<String>,
    /// Wavelength of the moss patches, centimetres.
    pub moss_wavelength_cm: u32,
    /// Share of the cave floors under moss, per mille.
    pub moss_permille: u32,
    /// The decorations.
    #[serde(rename = "feature")]
    pub features: Vec<GrottoFeature>,
}

impl Default for GrottoConfig {
    fn default() -> Self {
        Self {
            cell_cm: 160,
            moss: String::new(),
            moss_on: vec!["stone".into(), "limestone".into()],
            moss_wavelength_cm: 1200,
            moss_permille: 300,
            features: Vec::new(),
        }
    }
}

impl GrottoConfig {}

/// One feature resolved against the materials.
#[derive(Debug, Clone, PartialEq)]
struct Feature {
    shape: GrottoShape,
    materials: Vec<u8>,
    chance: f32,
    len: (f32, f32),
    rad: (f32, f32),
    depth_min: f32,
    region_wavelength: f32,
    region_lo: f32,
}

impl Feature {
    /// Farthest the feature reaches sideways from its line, metres.
    fn reach_h(&self) -> f32 {
        match self.shape {
            GrottoShape::Crystals => 1.2 * self.len.1 + self.rad.1,
            GrottoShape::Mushroom => 1.35 * self.rad.1,
            GrottoShape::Column => 1.5 * self.rad.1,
            _ => self.rad.1,
        }
    }

    /// Farthest the feature reaches up or down from its floor or
    /// ceiling, metres.
    fn reach_v(&self) -> f32 {
        self.len.1 + self.rad.1
    }

    /// The feature's region weight at `(x, z)` (1 without regions).
    fn region(&self, seed: u32, x: f32, z: f32) -> f32 {
        if self.region_wavelength <= 0.0 {
            return 1.0;
        }
        let n = gradient2(seed, x / self.region_wavelength, z / self.region_wavelength);
        smoothstep(self.region_lo, self.region_lo + 0.15, n)
    }
}

/// The `grotto` stage's parameters resolved against a pack's materials.
#[derive(Debug, Clone, PartialEq)]
pub struct Grotto {
    features: Vec<Feature>,
    cell: f32,
    moss: u8,
    moss_on: [bool; 256],
    moss_wavelength: f32,
    moss_level: f32,
    reach_h: f32,
    reach_v: f32,
}

impl Grotto {
    /// `config` resolved in `materials`.
    pub fn new(config: &GrottoConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |m: &str| {
            materials.id_of(m).ok_or_else(|| GenError::UnknownMaterial {
                stage: "grotto".into(),
                material: m.to_owned(),
            })
        };
        let invalid = |reason: String| GenError::Invalid {
            stage: "grotto".into(),
            reason,
        };
        if config.features.len() > MAX_FEATURES {
            return Err(invalid(format!("at most {MAX_FEATURES} features")));
        }
        if config.cell_cm < 50 {
            return Err(invalid("cell_cm must be at least 50".into()));
        }
        let cm = |v: u32| v as f32 / 100.0;
        let mut features = Vec::new();
        for f in &config.features {
            let want = if f.shape == GrottoShape::Mushroom {
                2
            } else {
                1
            };
            if f.materials.len() < want {
                return Err(invalid(format!("a {:?} needs {want} materials", f.shape)));
            }
            features.push(Feature {
                shape: f.shape,
                materials: f
                    .materials
                    .iter()
                    .map(|m| id(m))
                    .collect::<Result<_, _>>()?,
                chance: f.chance_permille as f32 / 1000.0,
                len: (
                    cm(f.length_min_cm),
                    cm(f.length_max_cm.max(f.length_min_cm)),
                ),
                rad: (
                    cm(f.radius_min_cm),
                    cm(f.radius_max_cm.max(f.radius_min_cm)),
                ),
                depth_min: cm(f.depth_min_cm),
                region_wavelength: f.region_wavelength_m as f32,
                region_lo: 0.35 - 0.7 * (f.region_permille.min(1000) as f32 / 1000.0),
            });
        }
        let mut moss_on = [false; 256];
        for m in &config.moss_on {
            moss_on[id(m)? as usize] = true;
        }
        let reach_h = features.iter().map(Feature::reach_h).fold(0.0, f32::max);
        let reach_v = features.iter().map(Feature::reach_v).fold(0.0, f32::max);
        Ok(Self {
            cell: cm(config.cell_cm),
            moss: if config.moss.is_empty() {
                0
            } else {
                id(&config.moss)?
            },
            moss_on,
            moss_wavelength: cm(config.moss_wavelength_cm.max(10)),
            moss_level: 1.0 - config.moss_permille.min(1000) as f32 / 1000.0,
            reach_h,
            reach_v,
            features,
        })
    }

    /// The materials the decorations and the moss write.
    pub fn material_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = self
            .features
            .iter()
            .flat_map(|f| f.materials.iter().copied())
            .chain((self.moss != 0).then_some(self.moss))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// What [`fill`] reads besides the scratch.
pub(crate) struct GrottoCx<'a> {
    pub(crate) grotto: &'a Grotto,
    pub(crate) deep: &'a DeepCaves,
    pub(crate) fields: &'a Fields,
    pub(crate) cp: &'a CaveParams,
    pub(crate) seed: u32,
    pub(crate) world_seed: u64,
    pub(crate) base: IVec3,
    pub(crate) vs: f32,
}

/// A floor (rock below, air above) or a ceiling (air below, rock above)
/// on a site line: the boundary height in metres and its voxel.
#[derive(Debug, Clone, Copy)]
struct Surface {
    floor: bool,
    y: f32,
    voxel: i32,
}

/// Per-thread scratch of the stage.
#[derive(Debug, Default)]
pub(crate) struct GrottoScratch {
    line: DeepLine,
    surfaces: Vec<Surface>,
}

/// Moss on the box's cave floors, then the decorations of every site
/// line that reaches into the box.
pub(crate) fn fill(t: &GrottoCx<'_>, s: &Scratch, g: &mut GrottoScratch, out: &mut ChunkBuilder) {
    if t.grotto.moss != 0 {
        moss(t, s, out);
    }
    if t.grotto.features.is_empty() {
        return;
    }
    let (base, vs, gr) = (t.base, t.vs, t.grotto);
    let lo = base.as_vec3() * vs;
    let hi = (base + 64).as_vec3() * vs;
    let c0 = ((lo.x - gr.reach_h) / gr.cell).floor() as i32;
    let c1 = ((hi.x + gr.reach_h) / gr.cell).floor() as i32;
    let d0 = ((lo.z - gr.reach_h) / gr.cell).floor() as i32;
    let d1 = ((hi.z + gr.reach_h) / gr.cell).floor() as i32;
    let rv = (gr.reach_v / vs).ceil() as i32 + 2;
    let region_seeds: Vec<u32> = (0..gr.features.len())
        .map(|i| {
            let f = FEATURE_BASE + i as u32;
            feature_seed(t.world_seed, f).wrapping_add(f)
        })
        .collect();
    let lava = t.deep.lava_level.unwrap_or(f32::NEG_INFINITY);
    for cz in d0..=d1 {
        for cx in c0..=c1 {
            let h = hash2(t.seed ^ GROTTO_SALT, cx, cz);
            let x = ((cx as f32 + 0.1 + 0.8 * unit(h)) * gr.cell / vs).floor() as i32;
            let z = ((cz as f32 + 0.1 + 0.8 * unit(next(h))) * gr.cell / vs).floor() as i32;
            if !g.line.scan(
                t.deep,
                t.fields,
                t.cp,
                x,
                z,
                base.y - rv,
                base.y + 64 + rv,
                vs,
            ) {
                continue;
            }
            g.surfaces.clear();
            let line = &g.line;
            for y in (line.y0 + 1)..(line.y0 + line.v.len() as i32 - 1) {
                if line.at(y) < 1.0 {
                    continue;
                }
                if line.at(y + 1) < 1.0 && ((y + 1) as f32 + 0.5) * vs > lava {
                    g.surfaces.push(Surface {
                        floor: true,
                        y: (y + 1) as f32 * vs,
                        voxel: y,
                    });
                }
                if line.at(y - 1) < 1.0 && ((y - 1) as f32 + 0.5) * vs > lava {
                    g.surfaces.push(Surface {
                        floor: false,
                        y: y as f32 * vs,
                        voxel: y,
                    });
                }
            }
            let site = Vec3::new((x as f32 + 0.5) * vs, 0.0, (z as f32 + 0.5) * vs);
            for (i, sf) in g.surfaces.iter().enumerate() {
                let depth = line.ground - sf.y;
                let hs = hash3(h, sf.voxel, sf.floor as i32, 0x67);
                let roll = unit(hs);
                let mut acc = 0.0;
                let mut pick = None;
                for (f, &rs) in gr.features.iter().zip(&region_seeds) {
                    let fits = match f.shape {
                        GrottoShape::Stalactite => !sf.floor,
                        GrottoShape::Crystals => true,
                        _ => sf.floor,
                    };
                    if !fits || depth < f.depth_min {
                        continue;
                    }
                    acc += f.chance * f.region(rs, site.x, site.z);
                    if roll < acc {
                        pick = Some(f);
                        break;
                    }
                }
                let Some(f) = pick else {
                    continue;
                };
                // A column needs the ceiling over its floor.
                let ceiling = g.surfaces[i + 1..]
                    .iter()
                    .find(|c| !c.floor)
                    .filter(|_| f.shape == GrottoShape::Column)
                    .map(|c| c.y);
                let b = Vec3::new(site.x, sf.y, site.z);
                draw(t, s, f, b, sf.floor, ceiling, next(hs), out);
            }
        }
    }
}

/// Glowing moss: the top voxel of a cave floor, in patches.
fn moss(t: &GrottoCx<'_>, s: &Scratch, out: &mut ChunkBuilder) {
    let (base, vs, gr) = (t.base, t.vs, t.grotto);
    let lava = t.deep.lava_level.unwrap_or(f32::NEG_INFINITY);
    let seed = t.seed ^ GROTTO_SALT ^ 0x9E37;
    for lz in 0..64 {
        for lx in 0..64 {
            let (x, z) = (
                ((base.x + lx) as f32 + 0.5) * vs,
                ((base.z + lz) as f32 + 0.5) * vs,
            );
            let mut patch = None;
            for ly in 0..64 {
                let r = s.caves.deep_cell_range(lx, ly, lz);
                let r1 = s.caves.deep_cell_range(lx, ly + 1, lz);
                if r[1] < 1.0 || r1[0] >= 1.0 {
                    continue;
                }
                let m = out.get(lx as u32, ly as u32, lz as u32);
                if !gr.moss_on[m as usize] || ((base.y + ly + 1) as f32 + 0.5) * vs <= lava {
                    continue;
                }
                if s.caves.sample_deep(lx, ly, lz) < 1.0
                    || s.caves.sample_deep(lx, ly + 1, lz) >= 1.0
                {
                    continue;
                }
                // Patches, frayed at their edges by a finer noise.
                let p = *patch.get_or_insert_with(|| {
                    let w = gr.moss_wavelength;
                    0.75 * value2(seed, x / w, z / w)
                        + 0.25 * value2(seed ^ 0x51ED, 8.0 * x / w, 8.0 * z / w)
                });
                if p > gr.moss_level {
                    out.set(lx as u32, ly as u32, lz as u32, gr.moss);
                }
            }
        }
    }
}

/// Draw feature `f` standing on (or hanging from) the boundary at `b`
/// into the box: only voxels of deep cave air above the lava.
#[allow(clippy::too_many_arguments)] // reason: the shape's whole description, one call site
fn draw(
    t: &GrottoCx<'_>,
    s: &Scratch,
    f: &Feature,
    b: Vec3,
    floor: bool,
    ceiling: Option<f32>,
    h: u32,
    out: &mut ChunkBuilder,
) {
    let mut r = h;
    let mut rnd = || {
        r = next(r);
        unit(r)
    };
    let lerp = |a: (f32, f32), t: f32| a.0 + (a.1 - a.0) * t;
    let up = if floor { 1.0 } else { -1.0 };
    match f.shape {
        GrottoShape::Stalactite | GrottoShape::Stalagmite => {
            let (len, rad) = (lerp(f.len, rnd()), lerp(f.rad, rnd()));
            let lo = Vec3::new(b.x - rad, b.y.min(b.y + up * len) - rad, b.z - rad);
            let hi = Vec3::new(b.x + rad, b.y.max(b.y + up * len) + rad, b.z + rad);
            let hanging = !floor;
            raster(t, s, lo, hi, out, |p| {
                let tt = (p.y - b.y) * up;
                if tt > len {
                    return 0;
                }
                let q = (1.0 - tt.max(0.0) / len).max(0.0);
                // A hanging cone tapers to a needle; a standing one stays
                // rounder.
                let rho = if hanging {
                    rad * q * q.sqrt()
                } else {
                    rad * q * (0.6 + 0.4 * q)
                };
                let d = (p.x - b.x) * (p.x - b.x) + (p.z - b.z) * (p.z - b.z);
                if d <= rho * rho { f.materials[0] } else { 0 }
            });
        }
        GrottoShape::Column => {
            let Some(top) = ceiling else {
                return;
            };
            let gap = top - b.y;
            if gap < f.len.0 || gap > f.len.1 {
                return;
            }
            let rad = lerp(f.rad, rnd());
            let lo = Vec3::new(b.x - 1.5 * rad, b.y - rad, b.z - 1.5 * rad);
            let hi = Vec3::new(b.x + 1.5 * rad, top + rad, b.z + 1.5 * rad);
            raster(t, s, lo, hi, out, |p| {
                let u = ((p.y - b.y) / gap).clamp(0.0, 1.0);
                let w = 2.0 * u - 1.0;
                // Waisted in the middle, flared at both ends.
                let flare = (1.0 - 6.0 * u.min(1.0 - u)).max(0.0);
                let rho = rad * (0.55 + 0.45 * w * w + 0.5 * flare * flare);
                let d = (p.x - b.x) * (p.x - b.x) + (p.z - b.z) * (p.z - b.z);
                if d <= rho * rho { f.materials[0] } else { 0 }
            });
        }
        GrottoShape::Crystals => {
            let m = f.materials[(rnd() * f.materials.len() as f32) as usize % f.materials.len()];
            let count = 3 + (rnd() * 3.0) as usize;
            for k in 0..count {
                // The first shard upright and longest, the others fanned.
                let (tilt, len) = if k == 0 {
                    (0.1 * rnd(), lerp(f.len, 0.6 + 0.4 * rnd()))
                } else {
                    (0.25 + 0.45 * rnd(), lerp(f.len, 0.7 * rnd()))
                };
                let az = rnd() * std::f32::consts::TAU;
                let rad = lerp(f.rad, rnd()) * if k == 0 { 1.0 } else { 0.8 };
                let off = 0.35 * f.len.1 * rnd();
                let oaz = rnd() * std::f32::consts::TAU;
                let a = Vec3::new(sin(tilt) * cos(az), up * cos(tilt), sin(tilt) * sin(az));
                let base = Vec3::new(
                    b.x + off * cos(oaz),
                    b.y - up * 2.0 * rad,
                    b.z + off * sin(oaz),
                );
                shard(t, s, base, a, len + 2.0 * rad, rad, m, out);
            }
        }
        GrottoShape::Mushroom => {
            let height = lerp(f.len, rnd());
            let cap = lerp(f.rad, rnd());
            let stem = (0.22 * cap).max(t.vs * 1.5);
            let bend = 0.3 * cap * rnd();
            let az = rnd() * std::f32::consts::TAU;
            let (bx, bz) = (bend * cos(az), bend * sin(az));
            let yc = b.y + height;
            let lo = Vec3::new(b.x - cap - bend, b.y - stem, b.z - cap - bend);
            let hi = Vec3::new(b.x + cap + bend, yc + 0.6 * cap, b.z + cap + bend);
            let (cap_m, stem_m) = (f.materials[0], f.materials[1]);
            raster(t, s, lo, hi, out, |p| {
                let u = ((p.y - b.y) / height).clamp(0.0, 1.0);
                let (cx, cz) = (b.x + bx * u * u, b.z + bz * u * u);
                let d2 = (p.x - cx) * (p.x - cx) + (p.z - cz) * (p.z - cz);
                let dy = (p.y - yc) / (0.6 * cap);
                if dy >= -0.15 && d2 / (cap * cap) + dy * dy <= 1.0 {
                    return cap_m;
                }
                if p.y <= yc && d2 <= stem * stem {
                    return stem_m;
                }
                0
            });
        }
    }
}

/// One hexagonal shard from `base` along unit axis `a`, `len` long with
/// circumradius `rad`, its last quarter a point.
#[allow(clippy::too_many_arguments)] // reason: the shard's whole description, one call site
fn shard(
    t: &GrottoCx<'_>,
    s: &Scratch,
    base: Vec3,
    a: Vec3,
    len: f32,
    rad: f32,
    m: u8,
    out: &mut ChunkBuilder,
) {
    let tip = base + a * len;
    let lo = base.min(tip) - rad;
    let hi = base.max(tip) + rad;
    let e1 = if a.x.abs() < 0.9 { Vec3::X } else { Vec3::Z }
        .cross(a)
        .normalize();
    let e2 = a.cross(e1);
    let inner = 0.866_025_4 * rad;
    raster(t, s, lo, hi, out, |p| {
        let q = p - base;
        let along = q.dot(a);
        if !(0.0..=len).contains(&along) {
            return 0;
        }
        let taper = ((len - along) / (0.25 * len)).min(1.0);
        let lim = inner * taper;
        let (u, v) = (q.dot(e1), q.dot(e2));
        let inside = u.abs() <= lim
            && (0.5 * u + 0.866_025_4 * v).abs() <= lim
            && (0.5 * u - 0.866_025_4 * v).abs() <= lim;
        if inside { m } else { 0 }
    });
}

/// Set the voxels of the box within `lo..hi` (metres) for which `shape`
/// names a material, where the voxel is deep cave air above the lava.
fn raster(
    t: &GrottoCx<'_>,
    s: &Scratch,
    lo: Vec3,
    hi: Vec3,
    out: &mut ChunkBuilder,
    shape: impl Fn(Vec3) -> u8,
) {
    let (base, vs) = (t.base, t.vs);
    let v0 = ((lo / vs).floor().as_ivec3() - base).max(IVec3::ZERO);
    let v1 = ((hi / vs).floor().as_ivec3() - base).min(IVec3::splat(63));
    if v0.cmpgt(v1).any() {
        return;
    }
    let lava = t.deep.lava_level.unwrap_or(f32::NEG_INFINITY);
    for lz in v0.z..=v1.z {
        for ly in v0.y..=v1.y {
            let wy = ((base.y + ly) as f32 + 0.5) * vs;
            if wy <= lava {
                continue;
            }
            for lx in v0.x..=v1.x {
                let p = ((base + IVec3::new(lx, ly, lz)).as_vec3() + 0.5) * vs;
                let m = shape(p);
                if m == 0 || s.caves.sample_deep(lx, ly, lz) >= 1.0 {
                    continue;
                }
                out.set(lx as u32, ly as u32, lz as u32, m);
            }
        }
    }
}
