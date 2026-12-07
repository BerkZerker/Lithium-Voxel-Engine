//! A river's course (see the module docs of [`super`]): the source, the
//! descent to the sea or a lake, the head where the channel stops cutting
//! deeper, and the channel's samples.

use std::collections::BTreeMap;

use glam::Vec2;

use super::super::collapse::{CollapseConfig, sites_in_box};
use super::super::field::Fields;
use super::super::water::{Lake, WaterConfig};
use super::{BANK_W, RIVER_SALT, River, RiverSample, VOXEL0};
use crate::hash::{hash2, next, unit, value2};
use crate::math::noise::{Octaves, curl2};

/// Source candidates per cell (the highest wins).
const SPRING_CANDIDATES: usize = 8;
/// Fewest channel samples (metres) of a river on land.
const MIN_SAMPLES: usize = 24;
/// Channel sample spacing, metres.
const SAMPLE: f32 = 1.0;
/// Most a lake river's ground may lie under its level (its levee),
/// metres: deeper, and the river would run on a dyke.
const MAX_LEVEE: f32 = 1.0;
/// How many steps ahead the descent also looks.
const LOOK_AHEAD: f32 = 5.0;
/// What turning against the last step costs, metres of ground per unit of
/// `1 - cos`.
const TURN: f32 = 1.0;
/// How strongly the curl field bends the path (metres of ground per unit
/// of alignment): the meanders.
const BEND: f32 = 0.8;
/// Steps the path runs on into the sea, so the channel opens into it.
const SEA_RUN: usize = 3;
/// A step reaches the sea where its ground lies this far under the sea
/// level, metres (sea water, not a dry flat just over it).
const SHORE: f32 = 0.25;

/// What a descent reached.
enum Target {
    Sea,
    Lake(Lake),
}

/// The lakes a descent meets, built per cell as it goes (a few cells
/// per step instead of every cell within a river's reach).
struct Lakes<'a> {
    fields: &'a Fields,
    water: &'a WaterConfig,
    collapse: &'a CollapseConfig,
    seed: u32,
    cells: BTreeMap<(i32, i32), Option<Lake>>,
}

impl Lakes<'_> {
    /// The first lake (cell order) whose bank or outlet comes within `r`
    /// of `p`.
    fn near(&mut self, p: Vec2, r: f32) -> Option<Lake> {
        if self.water.lakes_per_km2 == 0 {
            return None;
        }
        let (reach, cell) = (self.water.max_lake_reach() + r, self.water.lake_cell());
        let c0 = ((p - reach) / cell).floor().as_ivec2();
        let c1 = ((p + reach) / cell).floor().as_ivec2();
        for cz in c0.y..=c1.y {
            for cx in c0.x..=c1.x {
                let (f, w, c, s) = (self.fields, self.water, self.collapse, self.seed);
                let lake = *self
                    .cells
                    .entry((cx, cz))
                    .or_insert_with(|| Lake::for_cell(f, w, c, s, cx, cz));
                if let Some(l) = lake
                    && l.blocks(p.x, p.y, r)
                {
                    return Some(l);
                }
            }
        }
        None
    }
}

/// The river of cell `(cx, cz)`, if it has one (see the module docs).
pub(super) fn build(
    fields: &Fields,
    water: &WaterConfig,
    collapse: &CollapseConfig,
    seed: u32,
    cx: i32,
    cz: i32,
) -> Option<River> {
    let cfg = &water.rivers;
    let h0 = hash2(seed ^ RIVER_SALT, cx, cz);
    if (h0 as u64) >= cfg.threshold() {
        return None;
    }
    // The source: the highest of a few hashed points in the middle of the
    // cell.
    let mut h1 = h0;
    let mut start = Vec2::ZERO;
    let mut top = f32::NEG_INFINITY;
    for _ in 0..SPRING_CANDIDATES {
        h1 = next(h1);
        let h2 = next(h1);
        h1 = h2;
        let p = Vec2::new(
            (cx as f32 + 0.2 + 0.6 * unit(h1)) * cfg.cell(),
            (cz as f32 + 0.2 + 0.6 * unit(next(h2))) * cfg.cell(),
        );
        let y = fields.water_ground(p.x, p.y);
        if y > top {
            (start, top) = (p, y);
        }
    }
    let sea = fields.sea_level;
    if top < sea + cfg.spring_height_cm as f32 / 100.0
        || (fields.scars.any() && fields.scar_influence(start.x, start.y) > fields.scars.dry)
    {
        return None;
    }
    let near = cfg.max_half_width() + BANK_W;
    let mut lakes = Lakes {
        fields,
        water,
        collapse,
        seed,
        cells: BTreeMap::new(),
    };
    if lakes.near(start, near).is_some() {
        return None;
    }
    let (mut pts, target) = descend(fields, water, &mut lakes, h1, start)?;
    let level = match &target {
        Target::Sea => (sea / VOXEL0).floor() * VOXEL0,
        Target::Lake(l) => l.level,
    };
    // The path runs on into the body it meets.
    let mouth_p = pts[pts.len() - 1];
    match &target {
        Target::Sea => {
            let n = pts.len();
            let d = if n >= 2 {
                (pts[n - 1] - pts[n - 2]).normalize_or_zero()
            } else {
                Vec2::X
            };
            let last = pts[n - 1];
            for k in 1..=SEA_RUN {
                pts.push(last + d * cfg.step() * k as f32);
            }
        }
        Target::Lake(l) => pts.push(l.centre),
    }
    let mut samples = sample_path(&pts);
    // The head: walking upstream from the mouth, the river ends where the
    // ground first rises more than the incision above the level.
    let incision = cfg.max_incision_cm as f32 / 100.0;
    let head = samples
        .iter()
        .rposition(|s| fields.water_ground(s.p.x, s.p.y) > level + incision)
        .map_or(0, |i| i + 1);
    let mouth = samples
        .iter()
        .position(|s| s.p == mouth_p)?
        .checked_sub(head)?;
    samples.drain(..head);
    let on_land = samples[..=mouth]
        .iter()
        .filter(|s| fields.water_ground(s.p.x, s.p.y) > level)
        .count();
    let dyke = matches!(target, Target::Lake(_))
        && samples[..=mouth]
            .iter()
            .any(|s| fields.water_ground(s.p.x, s.p.y) < level - MAX_LEVEE);
    if on_land < MIN_SAMPLES || dyke {
        return None;
    }
    // Width, depth and valley by the length from the head (a proxy for
    // the water a river has gathered).
    let full = (cfg.flow_length_m.max(1) as f32 / SAMPLE).max(1.0);
    let lerp = |a: u32, b: u32, f: f32| (a as f32 + (b as f32 - a as f32) * f) / 100.0;
    let (s0, s1) = (
        (cfg.valley_slope_permille as f32 / 1000.0).max(0.05),
        (cfg.valley_slope_mouth_permille as f32 / 1000.0).max(0.05),
    );
    let mut widest = 0.0f32;
    let mut half_width = 0.0f32;
    for (i, s) in samples.iter_mut().enumerate() {
        let f = (i as f32 / full).min(1.0);
        s.half_width = (0.5 * lerp(cfg.width_head_cm, cfg.width_mouth_cm, f)).max(VOXEL0);
        s.depth = lerp(cfg.depth_head_cm, cfg.depth_mouth_cm, f).max(VOXEL0);
        s.slope = s0 + (s1 - s0) * f;
        // Far enough for the slope to climb out of the deepest cut.
        s.valley = ((incision + 1.0) / s.slope).min(cfg.max_valley());
        widest = widest.max(s.valley);
        half_width = half_width.max(s.half_width);
    }
    // Away from collapsed caverns, whose pits would drain it.
    let reach = half_width + BANK_W + 1.0 + widest;
    let lo = samples.iter().fold(Vec2::INFINITY, |m, s| m.min(s.p)) - reach;
    let hi = samples.iter().fold(Vec2::NEG_INFINITY, |m, s| m.max(s.p)) + reach;
    let mut sites = Vec::new();
    sites_in_box(fields, collapse, seed, lo, hi, &mut sites);
    if sites
        .iter()
        .any(|site| samples.iter().any(|s| site.blocks(s.p.x, s.p.y, reach)))
    {
        return None;
    }
    Some(River {
        cell: (cx, cz),
        samples,
        level,
        to_sea: matches!(target, Target::Sea),
        mouth,
        lo,
        hi,
        half_width,
        valley: widest,
    })
}

/// The descent from `start`: downhill, kept on course, bent by a curl
/// field so the path meanders, until it reaches the sea or a lake; `None`
/// when it reaches neither.
fn descend(
    fields: &Fields,
    water: &WaterConfig,
    lakes: &mut Lakes<'_>,
    hash: u32,
    start: Vec2,
) -> Option<(Vec<Vec2>, Target)> {
    let cfg = &water.rivers;
    let (step, sea) = (cfg.step(), fields.sea_level);
    let near = cfg.max_half_width() + BANK_W;
    let climb = cfg.max_incision_cm as f32 / 100.0;
    let noise = next(hash ^ RIVER_SALT);
    let meander = Octaves::new(2);
    let mut pts = vec![start];
    let mut h = fields.water_ground(start.x, start.y);
    let mut dir: Option<Vec2> = None;
    for _ in 0..cfg.max_steps() {
        let p = pts[pts.len() - 1];
        let mut best: Option<(f32, Vec2, f32)> = None;
        let (bx, bz) = curl2(noise, p.x / 120.0, p.y / 120.0, meander);
        let bend = Vec2::new(bx, bz).normalize_or_zero();
        for k in 0..16 {
            let a = k as f32 * (std::f32::consts::TAU / 16.0);
            let d = Vec2::new(crate::math::cos(a), crate::math::sin(a));
            let q = p + d * step;
            let back = pts.len().saturating_sub(1);
            if pts[..back]
                .iter()
                .any(|o| o.distance_squared(q) < (0.9 * step) * (0.9 * step))
            {
                continue;
            }
            let hq = fields.water_ground(q.x, q.y);
            // Looking ahead: the ground a few steps on weighs as much as
            // the next step's, so the path heads for the lower land
            // instead of the nearest hollow.
            let far = p + d * (LOOK_AHEAD * step);
            let ahead = fields.water_ground(far.x, far.y);
            let mut score =
                0.5 * (hq + ahead) + 0.6 * (value2(noise, q.x * 0.05, q.y * 0.05) - 0.5);
            if let Some(pd) = dir {
                score += TURN * (1.0 - d.dot(pd));
            }
            score -= BEND * d.dot(bend);
            if best.is_none_or(|b| score < b.0) {
                best = Some((score, q, hq));
            }
        }
        let (_, q, hq) = best?;
        // Out of a hollow the path may climb as far as the channel cuts:
        // it is carved to the level whatever the ground does (past the
        // incision the head moves below the rise).
        if hq > h + climb {
            return None;
        }
        pts.push(q);
        if water.sea && hq < sea - SHORE {
            return Some((pts, Target::Sea));
        }
        if let Some(l) = lakes.near(q, near) {
            // Only a lake met from above: one whose level stands over the
            // ground here (its outlet reaching down a slope) would need a
            // dyke.
            return (l.level <= hq + MAX_LEVEE).then_some((pts, Target::Lake(l)));
        }
        dir = Some((q - p) / step);
        h = h.min(hq);
    }
    None
}

/// Channel samples every [`SAMPLE`] along the path `pts` (their widths
/// and valleys are set by the caller).
fn sample_path(pts: &[Vec2]) -> Vec<RiverSample> {
    let blank = |p: Vec2| RiverSample {
        p,
        half_width: 0.0,
        depth: 0.0,
        slope: 1.0,
        valley: 0.0,
    };
    let mut samples = Vec::new();
    for w in pts.windows(2) {
        let n = ((w[1] - w[0]).length() / SAMPLE).ceil().max(1.0) as usize;
        for i in 0..n {
            samples.push(blank(w[0] + (w[1] - w[0]) * (i as f32 / n as f32)));
        }
    }
    if let Some(&p) = pts.last() {
        samples.push(blank(p));
    }
    samples
}
