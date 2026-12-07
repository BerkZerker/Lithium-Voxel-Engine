//! Ground props, one point per cell of a jittered grid (Worley's feature
//! points): partially buried boulders (more on slopes), outcrops of two
//! or three on steep ground, fallen logs and stumps (in forests, more in
//! old growth). Boulders take the strata's rock bands by height, so they
//! show layered colour, and carry moss on their tops in damp, wooded
//! country. Like trees, each chunk evaluates every grid cell whose prop
//! could reach it.
//!
//! Props rest on the terrain *columns* of the chunk being generated (the
//! same interpolated heights the terrain uses), so they sit exactly on the
//! ground: a boulder is filled down to the surface instead of floating
//! over a dip, and a log follows the ground under it.

use std::borrow::Cow;
use std::f32::consts::TAU;
use std::sync::Arc;

use glam::{Vec2, Vec3, Vec3Swizzles};
use lithium_core::MaterialRegistry;

use super::Terrain;
use super::box_cache::box_key;
use super::columns::ColumnGrid;
use super::field::smoothstep;
use super::raster::Raster;
use super::rock::Rock;
use super::scar_props::{ROOT_PLATE, ScarPropsParams, root_plate};
use super::strata::ground;
use crate::hash::{hash2, next, unit};
use crate::registry::{GenError, MaterialName, resolve_material};
use serde::{Deserialize, Serialize};

pub(crate) const PROP_SALT: u32 = 0x5BE0_CD19;
pub(crate) const SPECKLE_SALT: u32 = 0x428A_2F98;

/// Bounds below and above the ground at the prop's point (metres).
pub const PROP_BELOW: f32 = 3.0;
/// See [`PROP_BELOW`].
pub const PROP_ABOVE: f32 = 2.5;
/// How far below its own bottom a boulder is filled down to the surface.
pub(super) const BOULDER_FILL: f32 = 1.0;
/// Largest horizontal stretch of a boulder's ellipsoid over its radius.
const BOULDER_STRETCH: f32 = 1.1;
/// The erosion's largest radius scale.
pub(super) const BOULDER_EROSION: f32 = 1.15;
/// Padding of every prop's bounds, metres.
const PROP_PAD: f32 = 0.3;

/// Parameters of the `props` stage: boulders, outcrops, moss and fallen
/// logs (lengths in centimetres, chances in per mille; integers so the
/// config hashes exactly).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PropsConfig {
    /// Placement grid cell, centimetres (at most one prop per cell).
    pub cell_cm: u32,
    /// Farthest any prop's bounds reach from its cell's point,
    /// centimetres (at least what the sizes below need).
    pub reach_cm: u32,
    /// Chance a cell holds a boulder on flat ground, per mille.
    pub boulder_permille: u32,
    /// Extra boulder chance on steep ground, per mille.
    pub slope_boulder_permille: u32,
    /// Steepest ground a boulder stands on, rise over run per mille.
    pub boulder_max_slope_permille: u32,
    /// A lone boulder's radius range, centimetres.
    pub boulder_radius_cm: [u32; 2],
    /// Share of the boulders on the steepest ground that are outcrops of
    /// two or three rocks, per mille.
    pub outcrop_permille: u32,
    /// An outcrop's main rock's radius range, centimetres.
    pub outcrop_radius_cm: [u32; 2],
    /// Chance a boulder carries moss on its top in the open, per mille.
    pub moss_permille: u32,
    /// Extra moss chance in a full forest, per mille.
    pub forest_moss_permille: u32,
    /// Chance a cell holds a fallen log in a full forest, per mille.
    pub log_permille: u32,
    /// Steepest ground a log lies on, rise over run per mille.
    pub log_max_slope_permille: u32,
    /// Half a log's length, centimetres.
    pub log_half_length_cm: [u32; 2],
    /// A log's radius, centimetres.
    pub log_radius_cm: [u32; 2],
    /// A fallen log's material (a stump's too).
    pub log: MaterialName,
    /// How much more deadwood (logs and stumps) a closed stand's old
    /// growth holds, per mille: their chances times `1 + this x` the
    /// stand weight.
    pub old_growth_permille: u32,
    /// Chance a cell holds a stump in a full forest, per mille (and half
    /// a crater's fallen trunk chance: the trees its blast snapped).
    pub stump_permille: u32,
    /// A stump's height over the ground, centimetres.
    pub stump_height_cm: [u32; 2],
    /// A stump's radius, centimetres.
    pub stump_radius_cm: [u32; 2],
    /// Chance a cell near a crater holds a fallen trunk (the trees its
    /// blast threw down, lying away from its centre, roots torn up), at
    /// the middle of its band, per mille ([`super::scar_props`]).
    pub scar_trunk_permille: u32,
    /// The scar influence band the trunks lie in, per mille (their
    /// chance fades in and out over a fifth of it).
    pub scar_trunk_band_permille: [u32; 2],
    /// Half a fallen trunk's length, centimetres.
    pub scar_trunk_half_length_cm: [u32; 2],
    /// Scar influence over which a trunk is burnt, per mille.
    pub scar_burnt_permille: u32,
    /// Chance a cell near a crater holds a thrown boulder, at the middle
    /// of its band, per mille.
    pub scar_boulder_permille: u32,
    /// The scar influence band the thrown boulders lie in, per mille.
    pub scar_boulder_band_permille: [u32; 2],
    /// A fallen trunk's material.
    pub scar_trunk: MaterialName,
    /// A burnt trunk's material.
    pub scar_trunk_burnt: MaterialName,
    /// An unburnt trunk's root plate's material (a burnt one's is
    /// `scar_trunk_burnt`).
    pub scar_roots: MaterialName,
    /// The moss on a boulder's top.
    pub moss: MaterialName,
    /// The speckles in a boulder's rock bands.
    pub speckle: MaterialName,
}

impl PropsConfig {
    /// The default world's props.
    pub const DEFAULT: Self = Self {
        cell_cm: 1000,
        reach_cm: 520,
        boulder_permille: 30,
        slope_boulder_permille: 300,
        boulder_max_slope_permille: 1100,
        boulder_radius_cm: [45, 110],
        outcrop_permille: 700,
        outcrop_radius_cm: [90, 190],
        moss_permille: 150,
        forest_moss_permille: 800,
        log_permille: 150,
        log_max_slope_permille: 350,
        log_half_length_cm: [110, 210],
        log_radius_cm: [22, 36],
        log: Cow::Borrowed("wood"),
        old_growth_permille: 0,
        stump_permille: 0,
        stump_height_cm: [30, 80],
        stump_radius_cm: [20, 40],
        scar_trunk_permille: 0,
        scar_trunk_band_permille: [40, 520],
        scar_trunk_half_length_cm: [200, 380],
        scar_burnt_permille: 300,
        scar_boulder_permille: 0,
        scar_boulder_band_permille: [300, 720],
        scar_trunk: Cow::Borrowed("wood"),
        scar_trunk_burnt: Cow::Borrowed("wood"),
        scar_roots: Cow::Borrowed("dirt"),
        moss: Cow::Borrowed("moss"),
        speckle: Cow::Borrowed("gravel"),
    };

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        for v in [
            self.cell_cm,
            self.reach_cm,
            self.boulder_permille,
            self.slope_boulder_permille,
            self.boulder_max_slope_permille,
            self.boulder_radius_cm[0],
            self.boulder_radius_cm[1],
            self.outcrop_permille,
            self.outcrop_radius_cm[0],
            self.outcrop_radius_cm[1],
            self.moss_permille,
            self.forest_moss_permille,
            self.log_permille,
            self.log_max_slope_permille,
            self.log_half_length_cm[0],
            self.log_half_length_cm[1],
            self.log_radius_cm[0],
            self.log_radius_cm[1],
            self.scar_trunk_permille,
            self.scar_trunk_band_permille[0],
            self.scar_trunk_band_permille[1],
            self.scar_trunk_half_length_cm[0],
            self.scar_trunk_half_length_cm[1],
            self.scar_burnt_permille,
            self.scar_boulder_permille,
            self.scar_boulder_band_permille[0],
            self.scar_boulder_band_permille[1],
            self.old_growth_permille,
            self.stump_permille,
            self.stump_height_cm[0],
            self.stump_height_cm[1],
            self.stump_radius_cm[0],
            self.stump_radius_cm[1],
        ] {
            h.write_u32(v);
        }
        for m in [
            &self.log,
            &self.moss,
            &self.speckle,
            &self.scar_trunk,
            &self.scar_trunk_burnt,
            &self.scar_roots,
        ] {
            h.write_bytes(m.as_bytes());
        }
    }
}

/// [`PropsConfig`]'s materials resolved against a pack's table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PropMaterials {
    /// [`PropsConfig::log`].
    pub log: u8,
    /// [`PropsConfig::moss`].
    pub moss: u8,
    /// [`PropsConfig::speckle`].
    pub speckle: u8,
    /// [`PropsConfig::scar_trunk`].
    pub scar_trunk: u8,
    /// [`PropsConfig::scar_trunk_burnt`].
    pub scar_trunk_burnt: u8,
    /// [`PropsConfig::scar_roots`].
    pub scar_roots: u8,
}

impl PropMaterials {
    /// Resolve `config`'s names in `materials`.
    pub fn resolve(config: &PropsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |name: &str| resolve_material(materials, "props", name);
        Ok(Self {
            log: id(&config.log)?,
            moss: id(&config.moss)?,
            speckle: id(&config.speckle)?,
            scar_trunk: id(&config.scar_trunk)?,
            scar_trunk_burnt: id(&config.scar_trunk_burnt)?,
            scar_roots: id(&config.scar_roots)?,
        })
    }
}

impl Default for PropsConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A range in centimetres as metres: its low end and its span (the span
/// from the integer difference, so `[45, 110]` spans exactly 0.65 m).
fn range_m(r: [u32; 2]) -> (f32, f32) {
    let lo = r[0].min(r[1]);
    (lo as f32 / 100.0, (r[0].max(r[1]) - lo) as f32 / 100.0)
}

/// [`PropsConfig`] in metres and fractions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropsParams {
    /// Placement grid cell, metres.
    pub cell: f32,
    /// Farthest any prop's bounds reach from its point, metres.
    pub reach: f32,
    boulder: f32,
    slope_boulder: f32,
    boulder_max_slope: f32,
    boulder_r: (f32, f32),
    outcrop: f32,
    outcrop_r: (f32, f32),
    moss: f32,
    forest_moss: f32,
    log: f32,
    log_max_slope: f32,
    log_half: (f32, f32),
    log_radius: (f32, f32),
    old_growth: f32,
    stump: f32,
    stump_height: (f32, f32),
    stump_radius: (f32, f32),
    scar: ScarPropsParams,
    /// Upper bound of a cell's prop chance (most cells are rejected
    /// before any noise is evaluated).
    any: f32,
}

impl PropsParams {
    /// Resolve `c`; refuses a reach the sizes do not fit in.
    pub fn resolve(c: &PropsConfig) -> Result<Self, GenError> {
        let pm = |v: u32| v as f32 / 1000.0;
        let p = Self {
            cell: c.cell_cm.max(100) as f32 / 100.0,
            reach: c.reach_cm as f32 / 100.0,
            boulder: pm(c.boulder_permille),
            slope_boulder: pm(c.slope_boulder_permille),
            boulder_max_slope: pm(c.boulder_max_slope_permille),
            boulder_r: range_m(c.boulder_radius_cm),
            outcrop: pm(c.outcrop_permille),
            outcrop_r: range_m(c.outcrop_radius_cm),
            moss: pm(c.moss_permille),
            forest_moss: pm(c.forest_moss_permille),
            log: pm(c.log_permille),
            log_max_slope: pm(c.log_max_slope_permille),
            log_half: range_m(c.log_half_length_cm),
            log_radius: range_m(c.log_radius_cm),
            old_growth: pm(c.old_growth_permille),
            stump: pm(c.stump_permille),
            stump_height: range_m(c.stump_height_cm),
            stump_radius: range_m(c.stump_radius_cm),
            scar: ScarPropsParams::of(c, range_m),
            any: pm(c.boulder_permille + c.slope_boulder_permille)
                + pm(c.log_permille + c.stump_permille) * (1.0 + pm(c.old_growth_permille)),
        };
        let top = |r: (f32, f32)| r.0 + r.1;
        let need = (top(p.outcrop_r) * BOULDER_STRETCH * BOULDER_EROSION * 2.0)
            .max(top(p.boulder_r) * BOULDER_STRETCH * BOULDER_EROSION)
            .max(top(p.log_half) + top(p.log_radius))
            .max(top(p.scar.trunk_half) + top(p.log_radius) * ROOT_PLATE)
            .max(top(p.stump_radius))
            + PROP_PAD;
        if p.reach < need {
            return Err(GenError::Invalid {
                stage: "props".into(),
                reason: format!(
                    "reach_cm {} is less than the largest prop needs ({:.0} cm)",
                    c.reach_cm,
                    need * 100.0
                ),
            });
        }
        Ok(p)
    }
}

/// What a [`Prop`] is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PropKind {
    /// Noise-eroded rock ellipsoids: the main one with these radii
    /// (metres) and, for an outcrop, smaller ones around it.
    Boulder {
        /// Radii along x, y, z of the main ellipsoid.
        r: Vec3,
        /// Ellipsoids in all (1 for a lone boulder, 2-3 for an outcrop).
        parts: u8,
        /// Moss on the tops.
        mossy: bool,
    },
    /// A fallen trunk near a crater ([`super::scar_props`]): a log lying
    /// along `dir` (away from the crater's centre) with its root plate at
    /// the end facing the centre.
    Trunk {
        /// Unit direction from the root plate to the top, in xz.
        dir: Vec2,
        /// Half length (metres).
        half: f32,
        /// Radius (metres).
        radius: f32,
        /// Burnt (nearer the centre).
        burnt: bool,
    },
    /// A horizontal wooden cylinder.
    Log {
        /// Unit direction of the axis in xz.
        dir: Vec2,
        /// Half length (metres).
        half: f32,
        /// Radius (metres).
        radius: f32,
    },
    /// A tree's stump: an upright wooden cylinder with a ragged top
    /// ([`super::stumps`]).
    Stump {
        /// Height over the ground (metres).
        height: f32,
        /// Radius (metres).
        radius: f32,
    },
}

/// One prop, fully determined by its grid cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Prop {
    /// Grid cell.
    pub cell: (i32, i32),
    /// Point on the ground (metres): the boulder's centre column, the
    /// log's midpoint.
    pub at: Vec3,
    /// Shape.
    pub kind: PropKind,
    /// Seed of the shape's noise.
    pub noise: u32,
}

impl Prop {
    /// The prop in cell `(cx, cz)`, if any.
    pub fn for_cell(t: &Terrain, pp: &PropsParams, cx: i32, cz: i32) -> Option<Prop> {
        let fields = &t.fields;
        let h0 = hash2(t.seed ^ PROP_SALT, cx, cz);
        let h1 = next(h0);
        let h2 = next(h1);
        let u = unit(h2);
        // Upper bound of the boulder and log probabilities below: most
        // cells are rejected before any noise is evaluated (in a crater,
        // whose mask is cheap, the crater props' chances add to it).
        let x = (cx as f32 + 0.15 + 0.7 * unit(h0)) * pp.cell;
        let z = (cz as f32 + 0.15 + 0.7 * unit(h1)) * pp.cell;
        // (A crater's snapped stumps take half its trunks' chance more.)
        let scar = (pp.scar.any() > 0.0 && u < pp.any + 1.5 * pp.scar.any())
            .then(|| fields.scar_at(x, z))
            .flatten();
        if u >= pp.any && scar.is_none() {
            return None;
        }
        let (y, slope, surface) = ground(fields, &t.strata, x, z);
        let mut p_boulder = pp.boulder + pp.slope_boulder * smoothstep(0.3, 1.0, slope);
        if slope > pp.boulder_max_slope {
            p_boulder = 0.0;
        } else if t.strata.is_beach(surface) {
            p_boulder *= 0.3;
        }
        // Deadwood: logs and stumps in forests, more in old growth.
        let (p_log, p_stump) = if slope < pp.log_max_slope && t.strata.is_soil(surface) {
            let (open, closed, stand) = t.tree_chance_at(x, z, y);
            let forest = (open + (closed - open) * stand) * (1.0 + pp.old_growth * stand);
            (pp.log * forest, pp.stump * forest)
        } else {
            (0.0, 0.0)
        };
        // Near a crater: boulders it threw, trees it threw down.
        let (p_thrown, p_trunk) = match &scar {
            Some(s) if !t.strata.is_beach(surface) => {
                let (b, k) = pp.scar.chances(s);
                (b, if slope < pp.log_max_slope { k } else { 0.0 })
            }
            _ => (0.0, 0.0),
        };
        let p_boulder = p_boulder + p_thrown;
        let mut h = next(h2);
        let mut rnd = || {
            h = next(h);
            unit(h)
        };
        let kind = if u < p_boulder {
            // Outcrops (bigger, in groups) on steeper ground.
            let outcrop = rnd() < pp.outcrop * smoothstep(0.45, 1.0, slope);
            let r = if outcrop {
                pp.outcrop_r.0 + pp.outcrop_r.1 * rnd()
            } else {
                pp.boulder_r.0 + pp.boulder_r.1 * rnd() * rnd()
            };
            let parts = if outcrop { 2 + (rnd() < 0.5) as u8 } else { 1 };
            PropKind::Boulder {
                r: Vec3::new(
                    r * (0.85 + 0.25 * rnd()),
                    r * (0.6 + 0.2 * rnd()),
                    r * (0.85 + 0.25 * rnd()),
                ),
                parts,
                mossy: rnd() < pp.moss + pp.forest_moss * t.forest_at(x, z, y),
            }
        } else if u < p_boulder + p_log {
            let a = rnd() * TAU;
            PropKind::Log {
                dir: Vec2::new(crate::math::cos(a), crate::math::sin(a)),
                half: pp.log_half.0 + pp.log_half.1 * rnd(),
                radius: pp.log_radius.0 + pp.log_radius.1 * rnd(),
            }
        } else if let Some(s) = scar.filter(|_| u < p_boulder + p_log + p_trunk) {
            let (l, j) = (rnd(), 2.0 * rnd() - 1.0);
            let radius = pp.log_radius.0 + pp.log_radius.1 * rnd();
            pp.scar.trunk(&s, x, z, l, j, radius)
        } else if u < p_boulder + p_log + p_trunk + p_stump + 0.5 * p_trunk {
            PropKind::Stump {
                height: pp.stump_height.0 + pp.stump_height.1 * rnd(),
                radius: pp.stump_radius.0 + pp.stump_radius.1 * rnd(),
            }
        } else {
            return None;
        };
        Some(Prop {
            cell: (cx, cz),
            at: Vec3::new(x, y, z),
            kind,
            noise: next(h),
        })
    }

    /// Conservative world-space bounds (metres) at every level.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        let reach = match self.kind {
            PropKind::Boulder { r, parts, .. } => {
                r.x.max(r.z) * BOULDER_EROSION * if parts > 1 { 2.0 } else { 1.0 }
            }
            PropKind::Log { half, radius, .. } => half + radius,
            PropKind::Trunk { half, radius, .. } => half + radius * ROOT_PLATE,
            PropKind::Stump { radius, .. } => radius,
        };
        let e = Vec3::new(reach + PROP_PAD, 0.0, reach + PROP_PAD);
        (
            self.at - e - Vec3::Y * PROP_BELOW,
            self.at + e + Vec3::Y * PROP_ABOVE,
        )
    }

    /// The ellipsoids of a boulder or outcrop: centre offsets from the
    /// ground point (metres) and radii; `parts` of them are used.
    pub fn parts(&self) -> ([(Vec3, Vec3); 3], usize) {
        let PropKind::Boulder { r, parts, .. } = self.kind else {
            return ([(Vec3::ZERO, Vec3::ZERO); 3], 0);
        };
        let mut out = [(Vec3::Y * (0.3 * r.y), r); 3];
        let mut h = self.noise ^ 0x0C70_C8E5;
        let mut rnd = || {
            h = next(h);
            unit(h)
        };
        let a0 = rnd() * TAU;
        for (i, p) in out.iter_mut().enumerate().skip(1) {
            let a = a0 + i as f32 * 2.4 + 0.5 * rnd();
            let s = 0.45 + 0.25 * rnd();
            let d = r.x.max(r.z) * (0.9 + 0.3 * rnd());
            let rr = r * s;
            *p = (
                Vec3::new(crate::math::cos(a) * d, 0.2 * rr.y, crate::math::sin(a) * d),
                rr,
            );
        }
        (out, parts as usize)
    }

    /// Rasterise into the chunk `rs` whose terrain columns are `cols`
    /// (rock bands from `t`'s strata, logs, moss and speckles of `m`).
    /// Overwrites grass and terrain. Coarse levels inflate by half a
    /// voxel.
    pub fn rasterize(
        &self,
        rs: &mut Raster<'_>,
        cols: &ColumnGrid,
        lod: u8,
        t: &Terrain,
        m: PropMaterials,
    ) {
        let inflate = if lod > 0 { 0.5 * rs.vs } else { 0.0 };
        match self.kind {
            PropKind::Boulder { mossy, .. } => {
                let (parts, n) = self.parts();
                let warp = t.strata.warp_at(&t.fields, self.at.x, self.at.z);
                for (k, (off, r)) in parts[..n].iter().enumerate() {
                    let rock = Rock {
                        centre: self.at + *off,
                        r: *r + Vec3::splat(inflate),
                        noise: self
                            .noise
                            .wrapping_add((k as u32).wrapping_mul(0x9E37_79B9)),
                        mossy,
                        warp,
                    };
                    rock.raster(rs, cols, t, m);
                }
            }
            PropKind::Log { dir, half, radius } => {
                self.log(rs, cols, dir, half + inflate, radius + inflate, m.log)
            }
            PropKind::Stump { height, radius } => {
                self.stump(rs, cols, height + inflate, radius + inflate, m.log)
            }
            PropKind::Trunk {
                dir,
                half,
                radius,
                burnt,
            } => {
                // A burnt trunk's roots are burnt too.
                let (wood, roots) = if burnt {
                    (m.scar_trunk_burnt, m.scar_trunk_burnt)
                } else {
                    (m.scar_trunk, m.scar_roots)
                };
                self.log(rs, cols, dir, half + inflate, radius + inflate, wood);
                let foot = Vec2::new(self.at.x, self.at.z) - dir * half;
                let ground = t.fields.height(foot.x, foot.y);
                root_plate(
                    rs,
                    Vec3::new(foot.x, ground, foot.y),
                    dir,
                    radius + inflate,
                    self.noise,
                    roots,
                );
            }
        }
    }
}

/// [`props_in_box`] for one row of a chunk column, through the props of
/// the column's x-z footprint that stage `stage` found for its other
/// rows.
pub(crate) fn props_in_column(
    t: &Terrain,
    stage: usize,
    pp: &PropsParams,
    lo: Vec3,
    hi: Vec3,
    out: &mut Vec<Prop>,
) {
    let key = box_key(lo.xz(), hi.xz(), 0.0, stage);
    let column = t.props_found.get(&key).unwrap_or_else(|| {
        let mut all = Vec::new();
        let (a, b) = (lo.with_y(f32::NEG_INFINITY), hi.with_y(f32::INFINITY));
        props_in_box(t, pp, a, b, &mut all);
        t.props_found.put(key, all.clone());
        Arc::new(all)
    });
    out.clear();
    out.extend(column.iter().filter(|p| {
        let (a, b) = p.aabb();
        a.cmple(hi).all() && b.cmpge(lo).all()
    }));
}

/// All props whose bounds intersect `[lo, hi]` (metres), in canonical
/// cell order (z-major, then x).
pub fn props_in_box(t: &Terrain, pp: &PropsParams, lo: Vec3, hi: Vec3, out: &mut Vec<Prop>) {
    out.clear();
    let c0 = ((lo.x - pp.reach) / pp.cell).floor() as i32;
    let c1 = ((hi.x + pp.reach) / pp.cell).floor() as i32;
    let k0 = ((lo.z - pp.reach) / pp.cell).floor() as i32;
    let k1 = ((hi.z + pp.reach) / pp.cell).floor() as i32;
    for cz in k0..=k1 {
        for cx in c0..=c1 {
            if let Some(p) = Prop::for_cell(t, pp, cx, cz) {
                let (a, b) = p.aabb();
                if a.cmple(hi).all() && b.cmpge(lo).all() {
                    out.push(p);
                }
            }
        }
    }
}
