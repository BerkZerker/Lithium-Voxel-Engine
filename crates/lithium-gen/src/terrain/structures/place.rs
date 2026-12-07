//! Placement (generation-math §13): one candidate start per set per
//! grid cell, jittered so two starts of a set are at least its
//! separation apart; the layout builds at the start, the footprints are
//! fitted to the ground, the structure is placed in the world, checked
//! against earlier sets and weathered. The result is cached by `(set,
//! cell)`: a pure function of the key, so caching cannot change a world.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use glam::{Vec2, Vec3};

use super::super::Terrain;
use super::super::field::feature_seed;
use super::decay::{Decay, plan_rubble};
use super::layout::{Adapt, LayoutCx, LootHook};
use super::shape::{Prim, Xf};
use super::site::{Probe, fit};
use super::{FEATURE, STRUCTURE_SALT, StructureSet};
use crate::hash::{hash2, next, unit};

/// A footprint placed in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Footprint {
    /// Low corner (x, z), metres.
    pub lo: Vec2,
    /// High corner (x, z), metres.
    pub hi: Vec2,
    /// Floor height, metres.
    pub floor: f32,
    /// What it does to the ground.
    pub adapt: Adapt,
}

impl Footprint {
    /// Distance from `(x, z)` to the rectangle (0 inside), metres.
    #[inline]
    pub fn distance(&self, p: Vec2) -> f32 {
        let d = (self.lo - p).max(p - self.hi).max(Vec2::ZERO);
        d.length()
    }
}

/// A member placed in the world: its skyline range and age.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Member {
    /// Lowest top, metres.
    pub h0: f32,
    /// Full height, metres.
    pub h1: f32,
    /// Age in `[0, 1]`.
    pub age: f32,
}

/// One structure, built and placed (a pure function of its set and
/// cell).
#[derive(Debug, Clone)]
pub struct Structure {
    /// Index of its set.
    pub set: u16,
    /// Its placement cell.
    pub cell: (i32, i32),
    /// The start (x, z), metres.
    pub start: Vec2,
    /// World bounds of its primitives, metres.
    pub lo: Vec3,
    /// World bounds of its primitives, metres.
    pub hi: Vec3,
    /// Primitives in the world frame, in drawing order.
    pub prims: Vec<Prim>,
    /// Footprints.
    pub footprints: Vec<Footprint>,
    /// Members.
    pub members: Vec<Member>,
    /// Decay parameters.
    pub decay: Decay,
    /// Loot hooks (world positions).
    pub loot: Vec<LootHook>,
    /// Width of the ground's blend around the footprints, metres.
    pub fade: f32,
    /// Where trees, shrubs and props do not grow (x, z rectangle).
    pub clear_lo: Vec2,
    /// Where trees, shrubs and props do not grow (x, z rectangle).
    pub clear_hi: Vec2,
    /// Lowest and highest ground the footprints' edits make, metres.
    pub edit_range: (f32, f32),
}

impl Structure {
    /// Whether a trunk or prop at `(x, z)` with footprint radius `r`
    /// would stand in the structure's ground.
    #[inline]
    pub fn blocks(&self, x: f32, z: f32, r: f32) -> bool {
        x > self.clear_lo.x - r
            && x < self.clear_hi.x + r
            && z > self.clear_lo.y - r
            && z < self.clear_hi.y + r
    }

    /// Whether the structure (its parts and ground edits) meets the box
    /// `lo..hi` widened by `pad` on the ground plane.
    pub fn meets(&self, lo: Vec3, hi: Vec3, pad: f32) -> bool {
        let (a, b) = self.reach_box();
        a.x <= hi.x + pad
            && b.x >= lo.x - pad
            && a.z <= hi.z + pad
            && b.z >= lo.z - pad
            && a.y <= hi.y
            && b.y >= lo.y
    }

    /// Bounds of everything the structure changes: its parts and the
    /// ground of its footprints and fades.
    pub fn reach_box(&self) -> (Vec3, Vec3) {
        let lo = Vec3::new(
            self.clear_lo.x.min(self.lo.x),
            self.lo.y.min(self.edit_range.0 - 2.5),
            self.clear_lo.y.min(self.lo.z),
        );
        let hi = Vec3::new(
            self.clear_hi.x.max(self.hi.x),
            self.hi.y.max(self.edit_range.1 + 2.0),
            self.clear_hi.y.max(self.hi.z),
        );
        (lo, hi)
    }

    /// The ground at `(x, z)` with the footprints' edits applied to the
    /// natural ground `h`: the footprint that weighs most decides (inside
    /// weighs 1, falling to 0 over the fade).
    #[inline]
    pub fn edit(&self, x: f32, z: f32, h: f32) -> f32 {
        let p = Vec2::new(x, z);
        let mut best = 0.0;
        let mut target = h;
        for f in &self.footprints {
            if f.adapt == Adapt::None {
                continue;
            }
            let d = f.distance(p);
            if d >= self.fade && d > 0.0 {
                continue;
            }
            let w = if d <= 0.0 {
                1.0
            } else {
                let t = 1.0 - d / self.fade;
                t * t * (3.0 - 2.0 * t)
            };
            if w <= best {
                continue;
            }
            let goal = match f.adapt {
                Adapt::Foundation => f.floor,
                Adapt::Cut => h.min(f.floor),
                Adapt::Bury => h.max(f.floor),
                Adapt::None => h,
            };
            best = w;
            target = h + (goal - h) * w;
        }
        target
    }

    /// The set's age of member `m`.
    #[inline]
    pub fn age(&self, m: u16) -> f32 {
        self.members[m as usize].age
    }
}

/// Shards (locks) of the cache.
const SHARDS: usize = 16;
/// Structures kept per shard before it starts over.
const PER_SHARD: usize = 256;

type Key = (u16, i32, i32);
type Shard = Mutex<BTreeMap<Key, Option<Arc<Structure>>>>;

/// Built structures by `(set, cell)`, shared by the generator's workers
/// (an empty cell is cached as `None`).
#[derive(Debug)]
pub struct StructureCache {
    shards: [Shard; SHARDS],
}

impl Default for StructureCache {
    fn default() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(BTreeMap::new())),
        }
    }
}

impl StructureCache {
    /// The structure of `key`, built by `make` if not cached (outside the
    /// lock: two workers may both build it, the same structure).
    pub fn get(
        &self,
        key: Key,
        make: impl FnOnce() -> Option<Arc<Structure>>,
    ) -> Option<Arc<Structure>> {
        let shard = &self.shards[hash2(key.0 as u32, key.1, key.2) as usize % SHARDS];
        if let Ok(map) = shard.lock()
            && let Some(s) = map.get(&key)
        {
            return s.clone();
        }
        let s = make();
        if let Ok(mut map) = shard.lock() {
            if map.len() >= PER_SHARD {
                map.clear();
            }
            map.insert(key, s.clone());
        }
        s
    }
}

impl StructureSet {
    /// The start of set `si`'s cell `(cx, cz)` and its hash (before the
    /// chance roll).
    fn start(&self, t: &Terrain, si: usize, cx: i32, cz: i32) -> (Vec2, u32) {
        let s = &self.sets[si];
        let h = hash2(t.seed ^ STRUCTURE_SALT ^ s.salt, cx, cz);
        let free = (s.spacing - s.separation) / s.spacing;
        let (u, v) = (unit(next(h)), unit(next(next(h))));
        let start = Vec2::new(
            (cx as f32 + free * u) * s.spacing,
            (cz as f32 + free * v) * s.spacing,
        );
        (start, next(next(next(h))))
    }

    /// The structure of set `si`'s cell `(cx, cz)`, cached.
    pub fn structure(&self, t: &Terrain, si: usize, cx: i32, cz: i32) -> Option<Arc<Structure>> {
        t.structure_cache.get((si as u16, cx, cz), || {
            self.build(t, si, cx, cz).map(Arc::new)
        })
    }

    /// Build set `si`'s structure of cell `(cx, cz)`, if it has one.
    fn build(&self, t: &Terrain, si: usize, cx: i32, cz: i32) -> Option<Structure> {
        let s = &self.sets[si];
        let (start, h) = self.start(t, si, cx, cz);
        if unit(h) >= s.chance {
            return None;
        }
        if start.length() < self.spawn_clear + s.extent {
            return None;
        }
        let reach = s.reach() + s.limits.water_clear;
        let probe = Probe::new(t, start - reach, start + reach);
        let (ground, water) = probe.at(start.x, start.y);
        if water.is_some() {
            return None;
        }
        if !s.biomes.is_empty() {
            let table = t.biomes.as_deref()?;
            let b = table.at(&t.fields, start.x, start.y, ground).pick(next(h)) as usize;
            if !s.biomes.iter().any(|n| table.index_of(n) == Some(b)) {
                return None;
            }
        }
        let rot = (next(h ^ 0x0707) & 3) as u8;
        let mut cx_l = LayoutCx::new(
            start,
            ground,
            rot,
            s.extent,
            next(h ^ 0x1A70),
            &s.params,
            &s.roles,
            &probe,
            &s.loot,
        );
        if !s.layout.build(&mut cx_l) {
            log::debug!(
                "structure set {:?} at {start}: the layout found no room",
                s.name
            );
            return None;
        }
        let plan = cx_l.plan;
        if plan.prims.is_empty() || plan.footprints.is_empty() {
            return None;
        }
        // Fit the footprints to the ground.
        let world = Xf::new(rot, Vec3::new(start.x, 0.0, start.y));
        let mut footprints = Vec::with_capacity(plan.footprints.len());
        for f in &plan.footprints {
            let (a, b) = world.bounds(
                Vec3::new(f.lo.x, 0.0, f.lo.y),
                Vec3::new(f.hi.x, 0.0, f.hi.y),
            );
            let (lo, hi) = (Vec2::new(a.x, a.z), Vec2::new(b.x, b.z));
            let floor = match fit(&probe, f, lo, hi, &s.limits) {
                Ok(y) => y,
                Err(why) => {
                    log::debug!("structure set {:?} at {start}: refused, {why}", s.name);
                    return None;
                }
            };
            let floor = (floor * 16.0).round() / 16.0;
            let adapt = match (s.adapt, f.rule) {
                (_, super::layout::FloorRule::Below(_)) => Adapt::None,
                (Some(a), _) if f.adapt != Adapt::None => a,
                _ => f.adapt,
            };
            footprints.push(Footprint {
                lo,
                hi,
                floor,
                adapt,
            });
        }
        // Place the parts.
        let anchor_xf = |a: u16| {
            Xf::new(
                rot,
                Vec3::new(start.x, footprints[a as usize].floor, start.y),
            )
        };
        let mut prims: Vec<Prim> = plan
            .prims
            .iter()
            .map(|p| Prim {
                xf: p.xf.then(&anchor_xf(p.anchor)),
                ..*p
            })
            .collect();
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for p in &prims {
            let (a, b) = p.bounds();
            lo = lo.min(a);
            hi = hi.max(b);
        }
        let ext = s.extent + 0.5;
        if lo.x < start.x - ext
            || hi.x > start.x + ext
            || lo.z < start.y - ext
            || hi.z > start.y + ext
        {
            log::debug!(
                "structure set {:?} at {start}: parts reach past max_extent_m",
                s.name
            );
            return None;
        }
        // Earlier sets win.
        let centre = 0.5 * (Vec2::new(lo.x, lo.z) + Vec2::new(hi.x, hi.z));
        let half = 0.5 * (Vec2::new(hi.x, hi.z) - Vec2::new(lo.x, lo.z));
        for (j, other) in self.sets[..si].iter().enumerate() {
            let within = s
                .exclude
                .iter()
                .filter(|(k, _)| *k == j)
                .map(|&(_, d)| d)
                .fold(0.0, f32::max);
            let pad = other.reach() + within;
            let c0 = ((centre - half - pad) / other.spacing).floor().as_ivec2();
            let c1 = ((centre + half + pad) / other.spacing).floor().as_ivec2();
            for oz in c0.y..=c1.y {
                for ox in c0.x..=c1.x {
                    let Some(o) = self.structure(t, j, ox, oz) else {
                        continue;
                    };
                    if o.start.distance(start) < within {
                        return None;
                    }
                    let (oa, ob) = o.reach_box();
                    let m = s.limits.fade + 2.0;
                    if oa.x < hi.x + m && ob.x > lo.x - m && oa.z < hi.z + m && ob.z > lo.z - m {
                        return None;
                    }
                }
            }
        }
        // Weather it.
        let field = self.field.at(&t.fields, start.x, start.y);
        let mut decay = Decay::new(s.age, field, next(h ^ 0xDECA), centre, half);
        decay.seed ^= feature_seed(t.world_seed, FEATURE);
        decay.moss = s.moss;
        decay.vines = s.vines;
        let members: Vec<Member> = plan
            .members
            .iter()
            .map(|m| {
                let f = footprints[m.anchor as usize].floor;
                Member {
                    h0: f + m.h0,
                    h1: f + m.h1,
                    age: (decay.age * m.age).clamp(0.0, 1.0),
                }
            })
            .collect();
        let ages: Vec<f32> = members.iter().map(|m| m.age).collect();
        let spans: Vec<(f32, f32)> = members.iter().map(|m| (m.h0, m.h1)).collect();
        let mut rubble = Vec::new();
        plan_rubble(&prims, &decay, &ages, &spans, &mut rubble);
        for p in &rubble {
            let (a, b) = p.bounds();
            lo = lo.min(a);
            hi = hi.max(b);
        }
        prims.extend(rubble);
        let fade = s.limits.fade;
        let (mut clear_lo, mut clear_hi) = if s.size == super::SizeClass::Underground {
            (Vec2::INFINITY, Vec2::NEG_INFINITY)
        } else {
            (Vec2::new(lo.x, lo.z), Vec2::new(hi.x, hi.z))
        };
        let mut edit_range = (f32::INFINITY, f32::NEG_INFINITY);
        for f in &footprints {
            if f.adapt == Adapt::None {
                if s.size == super::SizeClass::Underground {
                    continue;
                }
                clear_lo = clear_lo.min(f.lo);
                clear_hi = clear_hi.max(f.hi);
                continue;
            }
            clear_lo = clear_lo.min(f.lo - fade);
            clear_hi = clear_hi.max(f.hi + fade);
            edit_range.0 = edit_range.0.min(f.floor);
            edit_range.1 = edit_range.1.max(f.floor);
        }
        if !edit_range.0.is_finite() {
            edit_range = (lo.y.max(-1e4), lo.y.max(-1e4));
        }
        let loot = plan
            .loot
            .iter()
            .map(|l| LootHook {
                at: anchor_xf(l.anchor).apply(l.at),
                ..l.clone()
            })
            .collect();
        Some(Structure {
            set: si as u16,
            cell: (cx, cz),
            start,
            lo,
            hi,
            prims,
            footprints,
            members,
            decay,
            loot,
            fade,
            clear_lo,
            clear_hi,
            edit_range,
        })
    }

    /// Every structure that meets the box `lo..hi` widened by `pad` on
    /// the ground plane, in set then cell order, into `out`.
    pub fn structures_in_box(
        &self,
        t: &Terrain,
        lo: Vec3,
        hi: Vec3,
        pad: f32,
        out: &mut Vec<Arc<Structure>>,
    ) {
        out.clear();
        for (si, s) in self.sets.iter().enumerate() {
            let r = s.reach() + pad;
            let c0x = ((lo.x - r) / s.spacing).floor() as i32;
            let c1x = ((hi.x + r) / s.spacing).floor() as i32;
            let c0z = ((lo.z - r) / s.spacing).floor() as i32;
            let c1z = ((hi.z + r) / s.spacing).floor() as i32;
            for cz in c0z..=c1z {
                for cx in c0x..=c1x {
                    if let Some(st) = self.structure(t, si, cx, cz)
                        && st.meets(lo, hi, pad)
                    {
                        out.push(st);
                    }
                }
            }
        }
    }
}
