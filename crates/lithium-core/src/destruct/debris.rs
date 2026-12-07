//! What becomes of the pieces an event cuts loose and of its broken
//! volume (`destruction-math.md` §11; D2): the
//! classification of floating and detached pieces, brittle chunks drawn
//! from the broken voxels (Rosin-Rammler sizes, voxel Voronoi cells), and
//! the throw that sends debris away from an explosion.
//!
//! Everything here is integer or fixed-order `f64` (`+ - * / sqrt` and
//! the series of [`super::fixed`]), so a plan's debris is the same on
//! every machine.

use glam::{DVec3, IVec3};

use super::fixed::{ln, pow};
use super::grain::AXES;
use super::material::DebrisMode;
use super::props::PostTables;
use super::tool::TOOL_ONE;
use crate::hash::hash3;
use crate::object::OBJECT_GRID;

/// Most debris objects one event creates (`k_obj`): a
/// blasted wall of a thousand masonry bricks (was 8). The authority
/// reserves this many serials per event.
pub const MAX_DEBRIS_OBJECTS: usize = 1024;
/// Pieces smaller than this many voxels fall as remnants (or are
/// deposited if granular) instead of becoming objects (`n_orphan`: an
/// eighth of a masonry brick, a 2x2x4-voxel crumb; as amended, was 64).
/// Smaller crumbs are not worth a rigid body.
pub const ORPHAN_VOXELS: u32 = 16;
/// The orphan limit for `Shatter` chunks (crystal shards) **\[tuned\]**:
/// its `P80` of 0.12 m draws chunks of about 7 voxels, so at 64 no shard
/// would ever show.
pub const SHARD_VOXELS: u32 = 8;
/// Broken voxels of one material the chunk cells consider at most (the
/// rest are skipped by a fixed stride).
const MAX_CELL_VOXELS: usize = 100_000;
/// Most sizes drawn per material.
const MAX_DRAWS: u32 = 64;
/// Impulse per force unit given to explosive debris (`J_u`), N·s.
pub const THROW_IMPULSE: f64 = 200.0;
/// Fastest throw, m/s.
pub const MAX_THROW: f64 = 20.0;
/// Upward share added to the throw direction **\[tuned\]**: a surface
/// crater throws its rubble up and out, never into the ground below the
/// charge (with [`THROW_SPREAD`], 63° to 90° above the horizon). Thrown
/// straight away from the charge, chunks in a crater flew into its walls
/// and stopped there.
const THROW_LIFT: f64 = 1.0;
/// Share of the horizontal direction away from the charge **\[tuned\]**.
const THROW_SPREAD: f64 = 0.5;
/// Largest spin of thrown debris, rad/s.
const MAX_SPIN: f64 = 2.0;
/// Fixed point of velocities in a plan (as `CutCommand`): 1/4096.
const VEL_ONE: f64 = 4096.0;
const CHUNK_SALT: u32 = 0xC4A6_17E5;
const SPIN_SALT: u32 = 0x5B1A_77E0;
const SEED_SALT: u32 = 0x5EED_0F2C;

/// Where a debris object came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebrisKind {
    /// A floating component the event cut loose.
    Floating,
    /// Voxels the support pass detached (collapse).
    Detached,
    /// A brittle chunk of the broken volume.
    Chunk,
}

/// A debris object a destroy event creates: its voxels and initial
/// motion. The command's `serial + i` names the `i`-th piece of a plan.
#[derive(Debug, Clone, PartialEq)]
pub struct DebrisPiece {
    /// Global level 0 voxels and their materials, ascending
    /// `(z, y, x)`. Spans fewer than [`OBJECT_GRID`] voxels per axis.
    pub voxels: Vec<(IVec3, u8)>,
    /// Initial velocity in 1/4096 m/s.
    pub velocity: IVec3,
    /// Initial angular velocity in 1/4096 rad/s.
    pub angular_velocity: IVec3,
    /// Its origin.
    pub kind: DebrisKind,
}

/// A piece before it has a fate: region-local voxels and materials.
#[derive(Debug, Clone)]
pub(crate) struct Piece {
    pub voxels: Vec<(IVec3, u8)>,
    /// Deterministic tie-break (the voxel id of its seed).
    pub key: u32,
    pub kind: DebrisKind,
}

/// What a piece becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    Object,
    Deposit,
    Delete,
}

/// The fates of `pieces`, largest first, ties by key (I4): small pieces
/// vanish (their granular voxels are deposited), granular-majority
/// pieces are deposited, vanish-majority pieces deleted, the rest become
/// objects while `budget` lasts. Returns the fates in `pieces` order and
/// the objects used.
pub(crate) fn classify(pieces: &[Piece], t: &PostTables, budget: usize) -> (Vec<Fate>, usize) {
    let mut order: Vec<usize> = (0..pieces.len()).collect();
    order.sort_unstable_by_key(|&i| (std::cmp::Reverse(pieces[i].voxels.len()), pieces[i].key));
    let mut fates = vec![Fate::Delete; pieces.len()];
    let mut used = 0;
    for i in order {
        let p = &pieces[i];
        let n = p.voxels.len();
        let granular = p.voxels.iter().filter(|v| t.granular(v.1)).count();
        let vanish = p
            .voxels
            .iter()
            .filter(|v| t.debris[v.1 as usize] == DebrisMode::Vanish)
            .count();
        fates[i] = if (n as u32) < ORPHAN_VOXELS {
            Fate::Delete
        } else if 2 * granular > n {
            Fate::Deposit
        } else if 2 * vanish > n {
            Fate::Delete
        } else if used < budget {
            used += 1;
            Fate::Object
        } else {
            Fate::Delete
        };
    }
    (fates, used)
}

/// One material's broken voxels for [`chunks`].
pub(crate) struct Broken<'a> {
    /// Base material.
    pub material: u8,
    /// Region-local voxels with their materials, ascending voxel id.
    pub voxels: &'a [(IVec3, u8)],
    /// Grain axis index ([`AXES`]) of each voxel's brick, if grained.
    pub axis: &'a dyn Fn(IVec3) -> Option<u8>,
}

/// Brittle chunks of one material's broken voxels
/// (`destruction-math.md` §11): sizes from Rosin-Rammler until they
/// cover the material's share of the broken volume, the largest kept up
/// to `budget`, cells grown around seeds in the outer half of the
/// crater (isotropic for stone, stretched along the grain for wood, in
/// rings for `Shatter`), each cell keeping its drawn number of voxels
/// nearest its seed.
pub(crate) fn chunks(
    b: &Broken,
    origin: IVec3,
    seed: u32,
    t: &PostTables,
    budget: usize,
) -> Vec<Piece> {
    let m = b.material as usize;
    let (p80, spread, fraction) = t.chunk[m];
    let shatter = t.debris[m] == DebrisMode::Shatter;
    if budget == 0 || fraction <= 0.0 || p80 <= 0.0 || b.voxels.is_empty() {
        return Vec::new();
    }
    if !(shatter || t.debris[m] == DebrisMode::Rigid) {
        return Vec::new();
    }
    let min_size = if shatter { SHARD_VOXELS } else { ORPHAN_VOXELS };
    let sizes = draw_sizes(
        p80 as f64,
        spread as f64,
        fraction as f64 * b.voxels.len() as f64,
        hash3(seed ^ CHUNK_SALT, b.material as i32, 0, 0),
        min_size,
        budget,
    );
    if sizes.is_empty() {
        return Vec::new();
    }
    // The voxels the cells consider.
    let stride = b.voxels.len().div_ceil(MAX_CELL_VOXELS);
    let vox: Vec<(IVec3, u8)> = b.voxels.iter().step_by(stride).copied().collect();
    let d2: Vec<i64> = vox.iter().map(|(v, _)| dist2(*v - origin)).collect();
    let mut sorted = d2.clone();
    let mid = sorted.len() / 2;
    let median = *sorted.select_nth_unstable(mid).1;
    // Seeds: points the cells grow around.
    let k = sizes.len();
    let seeds: Vec<DVec3> = if shatter {
        polar_seeds(origin, median, k, seed ^ SEED_SALT ^ b.material as u32)
    } else {
        let mut cand: Vec<(u32, usize)> = (0..vox.len())
            .filter(|&i| d2[i] >= median)
            .map(|i| {
                let v = vox[i].0;
                (
                    hash3(seed ^ SEED_SALT ^ b.material as u32, v.x, v.y, v.z),
                    i,
                )
            })
            .collect();
        cand.sort_unstable();
        cand.iter()
            .take(k)
            .map(|&(_, i)| vox[i].0.as_dvec3())
            .collect()
    };
    let k = seeds.len();
    let seed_vox: Vec<IVec3> = seeds.iter().map(|q| q.round().as_ivec3()).collect();
    let axes: Vec<Option<IVec3>> = seed_vox
        .iter()
        .map(|&q| (b.axis)(q).map(|a| AXES[a as usize]))
        .collect();
    let mut cells: Vec<Vec<(i64, IVec3, u8)>> = vec![Vec::new(); k];
    for &(v, mat) in &vox {
        let mut best = (i64::MAX, 0usize);
        for c in 0..k {
            let m = if shatter {
                // A float distance in fixed point (1/256 voxel^2).
                ((seeds[c] - v.as_dvec3()).length_squared() * 256.0) as i64
            } else {
                metric(v - seed_vox[c], axes[c])
            };
            if m < best.0 {
                best = (m, c);
            }
        }
        cells[best.1].push((best.0, v, mat));
    }
    let mut out = Vec::new();
    let blocky = !shatter && axes.iter().all(Option::is_none);
    for (c, mut cell) in cells.into_iter().enumerate() {
        if blocky {
            // Stone keeps a box of its cell, not a ball: the nearest
            // voxels by a Chebyshev distance with hashed axis scales
            // (0.75 to 1.25), so rubble is blocky and of varied shape.
            let h = hash3(seed ^ SEED_SALT, c as i32, b.material as i32, 1);
            let scale = |k: u32| 192 + ((h >> (8 * k)) & 0x7F) as i64;
            let (sx, sy, sz) = (scale(0), scale(1), scale(2));
            let q = seed_vox[c];
            for e in &mut cell {
                let d = (e.1 - q).abs().as_i64vec3();
                e.0 = (d.x * sx).max(d.y * sy).max(d.z * sz);
            }
        }
        cell.sort_unstable_by_key(|&(m, v, _)| (m, v.z, v.y, v.x));
        let half = OBJECT_GRID / 2 - 1;
        let keep: Vec<(IVec3, u8)> = cell
            .iter()
            .filter(|(_, v, _)| (*v - seed_vox[c]).abs().cmple(IVec3::splat(half)).all())
            .take(sizes[c] as usize)
            .map(|&(_, v, m)| (v, m))
            .collect();
        if (keep.len() as u32) < min_size {
            continue;
        }
        out.push(Piece {
            voxels: keep,
            key: c as u32,
            kind: DebrisKind::Chunk,
        });
    }
    out
}

/// `|d|^2`.
fn dist2(d: IVec3) -> i64 {
    let d = d.as_i64vec3();
    d.x * d.x + d.y * d.y + d.z * d.z
}

/// The cell metric `|A d|^2`, times 16 |g|^2 for a grain axis `g`
/// (`A = I + (α - 1) ĝĝᵀ`, `α = 1/4`: distance along the grain counts a
/// quarter, so wood cells are splinters).
fn metric(d: IVec3, axis: Option<IVec3>) -> i64 {
    match axis {
        None => dist2(d),
        Some(g) => {
            let dg = d.as_i64vec3().dot(g.as_i64vec3());
            let gg = dist2(g);
            16 * dist2(d) * gg - 15 * dg * dg
        }
    }
}

/// Chunk sizes in voxels: Rosin-Rammler draws `x = P80 (ln(1-u) /
/// ln 0.2)^(1/n)` (edge of an equal-volume cube, voxels `(16 x)^3`)
/// until they cover `volume` voxels; the ones of at least `min_size`,
/// largest first, at most `budget` of them.
pub(crate) fn draw_sizes(
    p80: f64,
    n: f64,
    volume: f64,
    seed: u32,
    min_size: u32,
    budget: usize,
) -> Vec<u32> {
    let ln02 = ln(0.2);
    let mut out = Vec::new();
    let mut total = 0.0;
    for i in 0..MAX_DRAWS {
        if total >= volume {
            break;
        }
        let u = (hash3(seed, i as i32, 0, 0) as f64 + 0.5) / 4_294_967_296.0;
        let x = rosin_rammler(p80, n, ln02, u);
        let e = 16.0 * x;
        let vox = (e * e * e)
            .round()
            .clamp(1.0, super::connect::MAX_COMPONENT_VOXELS as f64);
        total += vox;
        if vox as u32 >= min_size {
            out.push(vox as u32);
        }
    }
    out.sort_unstable_by(|a, b| b.cmp(a));
    out.truncate(budget);
    out
}

/// The inverse Rosin-Rammler CDF at `u` in `(0, 1)` (`ln02 = ln 0.2`).
pub(crate) fn rosin_rammler(p80: f64, n: f64, ln02: f64, u: f64) -> f64 {
    p80 * pow(ln(1.0 - u) / ln02, 1.0 / n)
}

/// `k` seed points for a `Shatter` material: on rings of radius `r_0
/// 1.6^i` around the origin (`r_0` half the median distance), in hashed
/// directions, so cells are wedges in shells.
fn polar_seeds(origin: IVec3, median_d2: i64, k: usize, seed: u32) -> Vec<DVec3> {
    let r0 = 0.5 * (median_d2 as f64).sqrt().max(1.0);
    let o = origin.as_dvec3();
    (0..k)
        .map(|i| {
            let r = r0 * pow(1.6, (i % 3) as f64);
            o + unit(seed, i as i32) * r
        })
        .collect()
}

/// A hashed unit vector (rejection sampling on integer hashes; no trig).
fn unit(seed: u32, i: i32) -> DVec3 {
    for j in 0..64 {
        let h = |a: i32| hash3(seed, i, j, a) as f64 / 2_147_483_648.0 - 1.0;
        let v = DVec3::new(h(0), h(1), h(2));
        let l2 = v.length_squared();
        if l2 > 1e-4 && l2 <= 1.0 {
            return v / l2.sqrt();
        }
    }
    DVec3::Y
}

/// The initial motion of a debris piece of region-local `voxels`: away
/// from `origin` (region-local voxel), lifted, at `γ F J_u / M` capped at
/// [`MAX_THROW`], plus a hashed spin; nothing when `throw` is 0 (digging
/// tools). Fixed point 1/4096.
pub(crate) fn throw_of(
    voxels: &[(IVec3, u8)],
    origin: IVec3,
    force_q10: u32,
    throw: u16,
    seed: u32,
    key: u32,
    t: &PostTables,
) -> (IVec3, IVec3) {
    if throw == 0 || voxels.is_empty() {
        return (IVec3::ZERO, IVec3::ZERO);
    }
    let gamma = throw as f64 / TOOL_ONE as f64;
    let force = force_q10 as f64 / 1024.0;
    let mut mass = 0.0;
    let mut c = DVec3::ZERO;
    for (v, m) in voxels {
        mass += t.density[*m as usize].max(1.0) as f64 / 4096.0;
        c += v.as_dvec3();
    }
    c /= voxels.len() as f64;
    let d = c - origin.as_dvec3();
    let l = d.length();
    let out = if l > 1e-9 { d / l } else { DVec3::Y };
    // An ejecta cone: never down into the ground, mostly up, so pieces
    // leave through the crater's mouth instead of into its walls.
    let dir = DVec3::new(
        out.x * THROW_SPREAD,
        out.y.max(0.0) + THROW_LIFT,
        out.z * THROW_SPREAD,
    );
    let dl = dir.length();
    let dir = if dl > 1e-9 { dir / dl } else { DVec3::Y };
    let speed = (gamma * force * THROW_IMPULSE / mass).min(MAX_THROW);
    let vel = (dir * speed * VEL_ONE).round().as_ivec3();
    let spin = |a: i32| {
        let h = hash3(seed ^ SPIN_SALT, key as i32, a, 0) as f64 / 4_294_967_296.0;
        ((2.0 * h - 1.0) * MAX_SPIN * VEL_ONE).round() as i32
    };
    (vel, IVec3::new(spin(0), spin(1), spin(2)))
}
