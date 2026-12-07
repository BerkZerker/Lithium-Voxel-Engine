//! Rock formations (generation.md §3, generation-math §3b): spires,
//! hoodoos and arches standing on the ground, one candidate per jittered
//! cell. A formation is a solid of rock (the strata's bands by height, so
//! it reads as the same layered rock as the cliffs) with a noisy surface;
//! it overwrites whatever earlier stages put inside it (grass, a tree's
//! trunk) and stops at the ground it stands.

use glam::{IVec3, Vec2, Vec3};
use lithium_core::MaterialRegistry;
use serde::{Deserialize, Serialize};

use super::Terrain;
use super::field::{feature_seed, smoothstep};
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, next, unit};
use crate::math::noise::{gradient2, gradient3};
use crate::math::{cos, sin};
use crate::registry::GenError;

/// Placement salt of the formations.
pub(crate) const FORMATION_SALT: u32 = 0x2F7A_C1E5;
/// First generator feature number of the formations' noises.
const FEATURE_BASE: u32 = 112;
/// Most kinds a `formations` stage lists.
pub const MAX_KINDS: usize = 8;

/// The form of a rock formation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormationShape {
    /// A tall tapering needle of rock with stepped layers.
    #[default]
    Spire,
    /// A group of thin columns, each under a wider cap stone.
    Hoodoo,
    /// A bridge of rock on two feet.
    Arch,
}

/// One kind of formation (`[[stage.formation]]`). Lengths in
/// centimetres, shares in per mille.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FormationConfig {
    /// The form.
    pub shape: FormationShape,
    /// Chance a cell holds one, per mille (times the region).
    pub chance_permille: u32,
    /// Lowest height above the ground.
    pub height_min_cm: u32,
    /// Highest.
    pub height_max_cm: u32,
    /// Smallest radius at the foot (an arch's: of its rib).
    pub radius_min_cm: u32,
    /// Largest.
    pub radius_max_cm: u32,
    /// An arch's shortest span between its feet; a hoodoo group's
    /// spread.
    pub span_min_cm: u32,
    /// Longest.
    pub span_max_cm: u32,
    /// The rock (empty: the strata's bands).
    pub material: String,
    /// A hoodoo's cap stone (empty: the rock).
    pub cap: String,
    /// Lowest ground it stands on, centimetres over the sea.
    pub ground_min_cm: u32,
    /// Wavelength of the regions it stands in, metres (0: everywhere).
    pub region_wavelength_m: u32,
    /// Share of the land in its regions, per mille.
    pub region_permille: u32,
    /// The biomes it stands in (empty: any).
    pub biomes: Vec<String>,
}

impl Default for FormationConfig {
    fn default() -> Self {
        Self {
            shape: FormationShape::Spire,
            chance_permille: 100,
            height_min_cm: 1800,
            height_max_cm: 5000,
            radius_min_cm: 250,
            radius_max_cm: 600,
            span_min_cm: 0,
            span_max_cm: 0,
            material: String::new(),
            cap: String::new(),
            ground_min_cm: 150,
            region_wavelength_m: 0,
            region_permille: 1000,
            biomes: Vec::new(),
        }
    }
}

/// Parameters of the `formations` stage.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FormationsConfig {
    /// Side of the square that holds at most one formation, metres.
    pub cell_m: u32,
    /// No formation within this distance of the origin (the spawn),
    /// metres.
    pub spawn_clear_m: u32,
    /// The kinds, rolled in order.
    #[serde(rename = "formation")]
    pub formations: Vec<FormationConfig>,
}

impl Default for FormationsConfig {
    fn default() -> Self {
        Self {
            cell_m: 90,
            spawn_clear_m: 170,
            formations: Vec::new(),
        }
    }
}

impl FormationsConfig {}

/// One kind resolved against the materials.
#[derive(Debug, Clone, PartialEq)]
struct Kind {
    shape: FormationShape,
    chance: f32,
    height: (f32, f32),
    radius: (f32, f32),
    span: (f32, f32),
    material: u8,
    cap: u8,
    ground_min: f32,
    region_wavelength: f32,
    region_lo: f32,
    biomes: Vec<String>,
}

/// The `formations` stage's parameters resolved against the materials.
#[derive(Debug, Clone, PartialEq)]
pub struct FormationSet {
    kinds: Vec<Kind>,
    cell: f32,
    spawn_clear: f32,
    /// Farthest any formation reaches from its cell's site, metres.
    reach: f32,
    /// Tallest any formation stands over its site's ground, metres.
    pub tallest: f32,
}

impl FormationSet {
    /// `config` resolved in `materials`.
    pub fn new(config: &FormationsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |m: &str| -> Result<u8, GenError> {
            if m.is_empty() {
                return Ok(0);
            }
            materials.id_of(m).ok_or_else(|| GenError::UnknownMaterial {
                stage: "formations".into(),
                material: m.to_owned(),
            })
        };
        if config.formations.len() > MAX_KINDS || config.cell_m < 10 {
            return Err(GenError::Invalid {
                stage: "formations".into(),
                reason: format!("at most {MAX_KINDS} formations and cell_m at least 10"),
            });
        }
        let cm = |v: u32| v as f32 / 100.0;
        let range = |a: u32, b: u32| (cm(a), cm(b.max(a)));
        let mut kinds = Vec::new();
        for f in &config.formations {
            kinds.push(Kind {
                shape: f.shape,
                chance: f.chance_permille as f32 / 1000.0,
                height: range(f.height_min_cm, f.height_max_cm),
                radius: range(f.radius_min_cm, f.radius_max_cm),
                span: range(f.span_min_cm, f.span_max_cm),
                material: id(&f.material)?,
                cap: id(&f.cap)?,
                ground_min: cm(f.ground_min_cm),
                region_wavelength: f.region_wavelength_m as f32,
                region_lo: 0.35 - 0.7 * (f.region_permille.min(1000) as f32 / 1000.0),
                biomes: f.biomes.clone(),
            });
        }
        let reach = kinds
            .iter()
            .map(|k| match k.shape {
                FormationShape::Arch => 0.5 * k.span.1 + 1.6 * k.radius.1,
                FormationShape::Hoodoo => k.span.1 + 1.6 * k.radius.1,
                FormationShape::Spire => 1.4 * k.radius.1,
            })
            .fold(0.0, f32::max);
        let tallest = kinds.iter().map(|k| k.height.1 + 2.0).fold(0.0, f32::max);
        Ok(Self {
            kinds,
            cell: config.cell_m as f32,
            spawn_clear: config.spawn_clear_m as f32,
            reach,
            tallest,
        })
    }

    /// The materials the formations name.
    pub fn material_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = self
            .kinds
            .iter()
            .flat_map(|k| [k.material, k.cap])
            .filter(|&m| m != 0)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// The formation of cell `(cx, cz)`, if any.
    fn site(&self, t: &Terrain, cx: i32, cz: i32) -> Option<Site> {
        let h = hash2(t.seed ^ FORMATION_SALT, cx, cz);
        let mut r = h;
        let mut rnd = || {
            r = next(r);
            unit(r)
        };
        let c = Vec2::new(
            (cx as f32 + 0.15 + 0.7 * rnd()) * self.cell,
            (cz as f32 + 0.15 + 0.7 * rnd()) * self.cell,
        );
        // A crater's blast threw down whatever stood in it.
        if c.length() < self.spawn_clear
            || (t.fields.scars.any() && t.fields.scar_influence(c.x, c.y) > t.fields.scars.dry)
        {
            return None;
        }
        let roll = rnd();
        let mut acc = 0.0;
        let mut pick = None;
        for (i, k) in self.kinds.iter().enumerate() {
            let w = if k.region_wavelength > 0.0 {
                let f = FEATURE_BASE + i as u32;
                let n = gradient2(
                    feature_seed(t.world_seed, f).wrapping_add(f),
                    c.x / k.region_wavelength,
                    c.y / k.region_wavelength,
                );
                smoothstep(k.region_lo, k.region_lo + 0.15, n)
            } else {
                1.0
            };
            acc += k.chance * w;
            if roll < acc {
                pick = Some(i);
                break;
            }
        }
        let ki = pick?;
        let k = &self.kinds[ki];
        let ground = t.fields.height(c.x, c.y);
        if ground < t.fields.sea_level + k.ground_min {
            return None;
        }
        if !k.biomes.is_empty() {
            let table = t.biomes.as_deref()?;
            let b = table.at(&t.fields, c.x, c.y, ground).pick(next(h)) as usize;
            if !k.biomes.iter().any(|n| table.index_of(n) == Some(b)) {
                return None;
            }
        }
        let lerp = |a: (f32, f32), u: f32| a.0 + (a.1 - a.0) * u;
        let height = lerp(k.height, rnd());
        let radius = lerp(k.radius, rnd());
        let span = lerp(k.span, rnd());
        let az = rnd() * std::f32::consts::TAU;
        let dir = Vec2::new(cos(az), sin(az));
        // The ground under the feet: an arch's two, else the centre's.
        let foot = match k.shape {
            FormationShape::Arch => {
                let a = c + dir * (0.5 * span);
                let b = c - dir * (0.5 * span);
                ground
                    .min(t.fields.height(a.x, a.y))
                    .min(t.fields.height(b.x, b.y))
            }
            _ => ground,
        };
        Some(Site {
            kind: ki,
            c,
            ground,
            foot: foot - 2.0,
            height,
            radius,
            span,
            dir,
            seed: next(r),
        })
    }

    /// Every formation whose bounds meet `lo..hi` (metres), into `out`.
    pub(crate) fn sites_in_box(&self, t: &Terrain, lo: Vec3, hi: Vec3, out: &mut Vec<Site>) {
        out.clear();
        if self.kinds.is_empty() {
            return;
        }
        let pad = self.reach;
        let c0 = ((lo.x - pad) / self.cell).floor() as i32;
        let c1 = ((hi.x + pad) / self.cell).floor() as i32;
        let d0 = ((lo.z - pad) / self.cell).floor() as i32;
        let d1 = ((hi.z + pad) / self.cell).floor() as i32;
        for cz in d0..=d1 {
            for cx in c0..=c1 {
                if let Some(s) = self.site(t, cx, cz) {
                    let (a, b) = s.aabb(&self.kinds[s.kind]);
                    if a.cmple(hi).all() && b.cmpge(lo).all() {
                        out.push(s);
                    }
                }
            }
        }
    }

    /// Rasterise `sites` into the box at `base` (voxel size `vs`).
    pub(crate) fn fill(
        &self,
        t: &Terrain,
        sites: &[Site],
        base: IVec3,
        vs: f32,
        out: &mut ChunkBuilder,
    ) {
        for s in sites {
            let k = &self.kinds[s.kind];
            let (a, b) = s.aabb(k);
            let v0 = ((a / vs).floor().as_ivec3() - base).max(IVec3::ZERO);
            let v1 = ((b / vs).floor().as_ivec3() - base).min(IVec3::splat(63));
            if v0.cmpgt(v1).any() {
                continue;
            }
            let noise = feature_seed(t.world_seed, FEATURE_BASE + 15) ^ s.seed;
            for lz in v0.z..=v1.z {
                for lx in v0.x..=v1.x {
                    let (x, z) = (
                        ((base.x + lx) as f32 + 0.5) * vs,
                        ((base.z + lz) as f32 + 0.5) * vs,
                    );
                    let mut warp = None;
                    for ly in v0.y..=v1.y {
                        let y = ((base.y + ly) as f32 + 0.5) * vs;
                        let p = Vec3::new(x, y, z);
                        let Some(cap) = s.inside(k, p, noise) else {
                            continue;
                        };
                        let m = if cap && k.cap != 0 {
                            k.cap
                        } else if k.material != 0 {
                            k.material
                        } else {
                            let w = *warp.get_or_insert_with(|| t.strata.warp_at(&t.fields, x, z));
                            t.strata.band(y, w)
                        };
                        out.set(lx as u32, ly as u32, lz as u32, m);
                    }
                }
            }
        }
    }
}

/// One placed formation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Site {
    kind: usize,
    /// Centre on the ground plane, metres.
    c: Vec2,
    /// Ground at the centre.
    ground: f32,
    /// Where the rock starts, under the lowest foot.
    foot: f32,
    height: f32,
    radius: f32,
    span: f32,
    /// An arch's direction from foot to foot.
    dir: Vec2,
    seed: u32,
}

/// Amplitude of the surface noise, metres.
const ROUGH: f32 = 0.7;

impl Site {
    /// The middle of its foot on the ground, metres, and its height over
    /// that ground.
    pub(crate) fn base(&self) -> (Vec3, f32) {
        (Vec3::new(self.c.x, self.ground, self.c.y), self.height)
    }

    /// The centre on the ground plane, metres.
    #[cfg(test)]
    pub(crate) fn centre(&self) -> Vec2 {
        self.c
    }

    /// Conservative bounds, metres.
    fn aabb(&self, k: &Kind) -> (Vec3, Vec3) {
        let (r, top) = match k.shape {
            FormationShape::Spire => (1.3 * self.radius + ROUGH, self.ground + self.height),
            FormationShape::Hoodoo => (
                self.span + 1.5 * self.radius + ROUGH,
                self.ground + self.height + self.radius,
            ),
            FormationShape::Arch => (
                0.5 * self.span + self.radius + ROUGH,
                self.ground.max(self.foot + 2.0) + self.height + self.radius + ROUGH,
            ),
        };
        (
            Vec3::new(self.c.x - r, self.foot - 1.0, self.c.y - r),
            Vec3::new(self.c.x + r, top + ROUGH, self.c.y + r),
        )
    }

    /// Whether `p` is inside the formation: `Some(cap)` where `cap` says
    /// it is a hoodoo's cap stone.
    #[inline]
    fn inside(&self, k: &Kind, p: Vec3, noise: u32) -> Option<bool> {
        // Signed distance (negative inside), roughened near the surface.
        let rough = |sd: f32| -> f32 {
            if sd.abs() > ROUGH {
                return sd;
            }
            sd + ROUGH * gradient3(noise, p.x / 2.2, p.y / 1.4, p.z / 2.2) * 1.4
        };
        match k.shape {
            FormationShape::Spire => {
                let t = (p.y - self.ground) / self.height;
                if p.y < self.foot || t > 1.0 {
                    return None;
                }
                let q = (1.0 - t.max(0.0)).max(0.0);
                // Tapering, with layers stepping in every 3 m.
                let step = 1.0 - 0.1 * unit(hash2(self.seed, (p.y / 3.0).floor() as i32, 7));
                let r = self.radius * (0.15 + 0.85 * q.sqrt() * q.sqrt().sqrt()) * step;
                let d = Vec2::new(p.x - self.c.x, p.z - self.c.y).length();
                (rough(d - r) < 0.0).then_some(false)
            }
            FormationShape::Hoodoo => {
                // Up to five columns spread over the group, each its own
                // height.
                let n = 2 + (self.seed % 4) as usize;
                for i in 0..n {
                    let hi = next(self.seed ^ (i as u32 * 0x9E37));
                    let a = unit(hi) * std::f32::consts::TAU;
                    let rr = if i == 0 {
                        0.0
                    } else {
                        self.span * (0.35 + 0.65 * unit(next(hi)))
                    };
                    let c = self.c + Vec2::new(cos(a), sin(a)) * rr;
                    let h = self.height * (0.55 + 0.45 * unit(next(next(hi))));
                    let r = self.radius * (0.7 + 0.3 * unit(next(next(next(hi)))));
                    let top = self.ground + h;
                    if p.y < self.foot || p.y > top + 0.9 * r {
                        continue;
                    }
                    let d = Vec2::new(p.x - c.x, p.z - c.y).length();
                    if p.y > top {
                        // The cap: a squat disc wider than the column.
                        let cy = (p.y - top) / (0.9 * r);
                        if d < 1.7 * r * (1.0 - cy * cy).max(0.0).sqrt() {
                            return Some(true);
                        }
                        continue;
                    }
                    let u = ((p.y - self.ground) / h).clamp(0.0, 1.0);
                    // Waisted below the cap, flared at the foot.
                    let rad = r * (0.65 + 0.35 * (2.0 * u - 1.0) * (2.0 * u - 1.0))
                        + r * 0.6 * (1.0 - 4.0 * u).max(0.0);
                    if rough(d - rad) < 0.0 {
                        return Some(false);
                    }
                }
                None
            }
            FormationShape::Arch => {
                let rel = Vec2::new(p.x - self.c.x, p.z - self.c.y);
                let u = rel.dot(self.dir);
                let v = rel.perp_dot(self.dir);
                if v.abs() > 1.4 * self.radius + ROUGH || p.y < self.foot {
                    return None;
                }
                // The rib's centre line: half an ellipse from foot to foot.
                let a = 0.5 * self.span;
                let b = self.ground - self.foot + self.height;
                let (eu, ey) = (u / a, (p.y - self.foot) / b);
                let rho = (eu * eu + ey * ey).sqrt();
                if rho < 1e-4 {
                    return None;
                }
                let along = (u * u + (p.y - self.foot) * (p.y - self.foot)).sqrt();
                let dist = (rho - 1.0) * along / rho;
                // The rib thickens towards the feet.
                let r = self.radius * (1.0 + 0.6 * (1.0 - ey.clamp(0.0, 1.0)));
                let sd = (dist * dist + v * v * 0.6).sqrt() - r;
                (rough(sd) < 0.0).then_some(false)
            }
        }
    }
}
