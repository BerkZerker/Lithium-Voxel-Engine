//! The ground a structure is fitted to (generation-math §13): the
//! surface every built-in stage before the structures makes (relief,
//! sinkholes, lake beds, river channels and valleys) and where water
//! stands, without the structures' own edits; and the site test that
//! sets each footprint's floor and refuses steep, broken or wet ground.

use std::sync::Arc;

use glam::Vec2;

use super::super::Terrain;
use super::super::collapse;
use super::super::rivers::{self, River};
use super::super::stages::BuiltinKind;
use super::super::water::{self, Lake, NearRiver};
use super::layout::{FloorRule, FootprintPlan};

/// Ground queries over one structure's box: the lakes and rivers that
/// reach it are found once.
pub struct Probe<'a> {
    t: &'a Terrain,
    lakes: Vec<Lake>,
    rivers: Vec<NearRiver>,
    sea: Option<f32>,
    collapse: bool,
}

impl<'a> Probe<'a> {
    /// A probe for points within `lo..hi` (x, z metres).
    pub fn new(t: &'a Terrain, lo: Vec2, hi: Vec2) -> Self {
        let mut lakes = Vec::new();
        let mut rivers = Vec::new();
        let wet = t.kinds.contains(BuiltinKind::Water);
        if wet {
            water::lakes_in_box(&t.fields, &t.water, &t.collapse, t.seed, lo, hi, &mut lakes);
            let mut found: Vec<Arc<River>> = Vec::new();
            rivers::rivers_in_box(
                &t.fields,
                &t.water,
                &t.collapse,
                t.seed,
                &t.rivers,
                lo,
                hi,
                &mut found,
            );
            for river in found {
                let mut segs = Vec::new();
                river.segments_in_box(lo, hi, &mut segs);
                if !segs.is_empty() {
                    rivers.push(NearRiver { river, segs });
                }
            }
        }
        Self {
            t,
            lakes,
            rivers,
            sea: (wet && t.water.sea).then(|| t.water.sea_level_m()),
            collapse: t.kinds.contains(BuiltinKind::Collapse),
        }
    }

    /// The ground at `(x, z)` and the water surface, if water stands
    /// there.
    pub fn at(&self, x: f32, z: f32) -> (f32, Option<f32>) {
        let t = self.t;
        let mut h = t.fields.height(x, z);
        if self.collapse {
            h = collapse::surface_at(&t.fields, &t.collapse, t.seed, x, z, h);
        }
        if self.lakes.is_empty() && self.rivers.is_empty() && self.sea.is_none() {
            return (h, None);
        }
        water::column(&self.lakes, &self.rivers, self.sea, x, z, h)
    }

    /// The terrain.
    pub fn terrain(&self) -> &Terrain {
        self.t
    }
}

/// The ground limits a set's footprints must meet (`[stage.set]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteLimits {
    /// Highest ground minus lowest under a surface footprint, metres.
    pub max_relief: f32,
    /// No water this far around a footprint (its fade included),
    /// metres.
    pub water_clear: f32,
    /// Width of the band around a footprint where the ground blends
    /// back from its floor, metres.
    pub fade: f32,
    /// Lowest ground over the sea a surface footprint stands on, metres.
    pub min_above_sea: f32,
}

/// Distance between ground samples of a footprint, metres.
const SAMPLE_STEP: f32 = 3.0;

/// The floor of footprint `f` (corners `lo..hi` in world metres) by its
/// rule, or why the ground there breaks `limits` (water around it, too
/// broken, under the sea).
pub fn fit(
    probe: &Probe<'_>,
    f: &FootprintPlan,
    lo: Vec2,
    hi: Vec2,
    limits: &SiteLimits,
) -> Result<f32, &'static str> {
    if let FloorRule::Fixed(y) = f.rule {
        // A height the layout chose from its own probes (a bridge's
        // deck): no test here.
        return Ok(y);
    }
    let surface = !matches!(f.rule, FloorRule::Below(_));
    let (mut min, mut max, mut sum, mut n) = (f32::INFINITY, f32::NEG_INFINITY, 0.0, 0.0);
    let mut sample = |x: f32, z: f32, inside: bool| -> bool {
        let (g, w) = probe.at(x, z);
        if w.is_some() {
            return false;
        }
        if inside {
            min = min.min(g);
            max = max.max(g);
            sum += g;
            n += 1.0;
        }
        true
    };
    let steps = |a: f32, b: f32| ((b - a) / SAMPLE_STEP).ceil().max(1.0) as i32;
    let (nx, nz) = (steps(lo.x, hi.x), steps(lo.y, hi.y));
    for iz in 0..=nz {
        for ix in 0..=nx {
            let x = lo.x + (hi.x - lo.x) * ix as f32 / nx as f32;
            let z = lo.y + (hi.y - lo.y) * iz as f32 / nz as f32;
            if !sample(x, z, true) {
                return Err("water under it");
            }
        }
    }
    // Water anywhere in the clearance ring (the fade and beyond) refuses
    // the site: a shaved bank would let a lake out.
    let r = limits.water_clear.max(limits.fade);
    if r > 0.0 {
        let (elo, ehi) = (lo - r, hi + r);
        let (mx, mz) = (steps(elo.x, ehi.x), steps(elo.y, ehi.y));
        for iz in 0..=mz {
            for ix in 0..=mx {
                if iz != 0 && iz != mz && ix != 0 && ix != mx && (ix + iz) % 2 == 1 {
                    continue;
                }
                let x = elo.x + (ehi.x - elo.x) * ix as f32 / mx as f32;
                let z = elo.y + (ehi.y - elo.y) * iz as f32 / mz as f32;
                if !sample(x, z, false) {
                    return Err("water near it");
                }
            }
        }
    }
    if surface {
        if max - min > limits.max_relief {
            return Err("the ground is too broken");
        }
        let sea = probe.t.fields.sea_level;
        if min < sea + limits.min_above_sea {
            return Err("too near the sea");
        }
    }
    Ok(match f.rule {
        FloorRule::Mean => sum / n,
        FloorRule::Low => min,
        FloorRule::High => max,
        FloorRule::Fixed(y) => y,
        FloorRule::Below(d) => min - d,
    })
}
