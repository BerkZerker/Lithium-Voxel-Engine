//! The burn-out settle (`destruction.md`, "Burn-out settle"): when fire
//! burns out a voxel, the simulation asks the world to check what that
//! voxel held. A [`SettleCommand`] names the burnt voxels; the world runs
//! the connectivity search of a destroy event around them (without a
//! fill): supporting pieces that no longer reach anything that holds them
//! become debris objects, small ones and foliage left hanging become
//! remnants that fall as particles. Applied as a consequence of the
//! simulation (`World::apply_consequence`): a replay regenerates it.

use glam::IVec3;
use rayon::prelude::*;

use super::debris::{self, Fate, Piece};
use super::mask::{self, FACES, Mask};
use super::post::{self, PostScratch};
use super::props::PostTables;
use super::region::Region;
use super::{BrickWrites, MAX_DEBRIS_OBJECTS, SEARCH_MARGIN_VOX};
use crate::command::{CommandError, CommandOutcome};
use crate::consts::brick_index_v;
use crate::world::World;

/// Most seeds one settle carries; the rest of a tick's burn-outs are
/// dropped (deterministically: the lowest keys are kept).
pub const MAX_SETTLE_SEEDS: usize = 4096;

/// Bricks the search reaches past the seeds' bricks (4 m, as a destroy
/// event's [`SEARCH_MARGIN_VOX`]).
const MARGIN_BRICKS: i32 = SEARCH_MARGIN_VOX / 8;

/// Most bricks per axis one group of seeds spans: seeds
/// this close share one copy of the world around them (a burning tree's
/// burn-outs across a chunk border are one copy, not one per chunk with
/// its margin each).
const GROUP_BRICKS: i32 = 16;

/// Whether the level 0 chunks of bricks `lo..=hi` are all loaded.
fn inner_loaded(world: &World, lo: IVec3, hi: IVec3) -> bool {
    let (cmin, cmax) = (lo >> 3i32, hi >> 3i32);
    (cmin.z..=cmax.z).all(|z| {
        (cmin.y..=cmax.y).all(|y| {
            (cmin.x..=cmax.x)
                .all(|x| crate::command::restore::loaded(world, 0, IVec3::new(x, y, z)))
        })
    })
}

/// `seeds` (ascending `(z, y, x)`) in groups whose bricks span at most
/// [`GROUP_BRICKS`] per axis: each seed joins the first group it fits,
/// in seed order.
fn groups(seeds: &[IVec3]) -> Vec<(IVec3, IVec3, Vec<IVec3>)> {
    let mut out: Vec<(IVec3, IVec3, Vec<IVec3>)> = Vec::new();
    for &v in seeds {
        let b = v >> 3;
        let fits = |g: &(IVec3, IVec3, Vec<IVec3>)| {
            (g.1.max(b) - g.0.min(b))
                .cmplt(IVec3::splat(GROUP_BRICKS))
                .all()
        };
        match out.iter_mut().find(|g| fits(g)) {
            Some(g) => {
                g.0 = g.0.min(b);
                g.1 = g.1.max(b);
                g.2.push(v);
            }
            None => out.push((b, b, vec![v])),
        }
    }
    out
}

/// A connectivity check around burnt-out voxels (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SettleCommand {
    /// Global level 0 voxels, ascending `(z, y, x)`, without repeats.
    pub seeds: Vec<IVec3>,
}

impl SettleCommand {
    /// The settle of `seeds` (sorted, repeats removed, at most
    /// [`MAX_SETTLE_SEEDS`]).
    pub fn new(seeds: impl IntoIterator<Item = IVec3>) -> Self {
        let mut seeds: Vec<IVec3> = seeds.into_iter().collect();
        seeds.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        seeds.dedup();
        seeds.truncate(MAX_SETTLE_SEEDS);
        Self { seeds }
    }

    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        !self.seeds.is_empty()
            && self.seeds.len() <= MAX_SETTLE_SEEDS
            && self
                .seeds
                .windows(2)
                .all(|w| (w[0].z, w[0].y, w[0].x) < (w[1].z, w[1].y, w[1].x))
    }
}

impl World {
    /// Apply a settle: per group of nearby seeds ([`GROUP_BRICKS`]; a
    /// group reaching into an unloaded chunk splits per chunk, whose
    /// seeds in unloaded chunks are skipped), copy the seeds' bricks plus
    /// [`MARGIN_BRICKS`], plan, write the bricks, create the debris
    /// objects at rest under fresh serials, and hand the remnants to the
    /// observer.
    pub(crate) fn apply_settle(
        &mut self,
        cmd: &super::settle::SettleCommand,
    ) -> Result<CommandOutcome, CommandError> {
        if !cmd.is_valid() {
            return Err(CommandError::Invalid("settle seeds"));
        }
        let t = PostTables::new(&self.materials);
        let mut scratch = PostScratch::default();
        let (mut objects, mut remnants) = (0u32, 0u32);
        // The bricks written, for the foliage checks, and the seeds' own:
        // a burnt leaf can cut the foliage beyond it off from its wood,
        // which the settle leaves to the checks.
        let mut written: Vec<IVec3> = cmd.seeds.iter().map(|v| *v >> 3).collect();
        let mut parts: Vec<(IVec3, IVec3, Vec<IVec3>)> = Vec::new();
        for (lo, hi, seeds) in groups(&cmd.seeds) {
            if inner_loaded(self, lo, hi) {
                parts.push((lo, hi, seeds));
                continue;
            }
            // Part of the group is not loaded: per chunk, the loaded
            // chunks' seeds alone.
            let mut by_chunk = seeds;
            by_chunk.sort_by_key(|v: &IVec3| {
                let c = *v >> 6i32;
                (c.z, c.y, c.x)
            });
            for chunk in by_chunk.chunk_by(|a, b| *a >> 6i32 == *b >> 6i32) {
                let lo = chunk.iter().fold(IVec3::MAX, |a, v| a.min(*v >> 3));
                let hi = chunk.iter().fold(IVec3::MIN, |a, v| a.max(*v >> 3));
                parts.push((lo, hi, chunk.to_vec()));
            }
        }
        let seed = self.config.fracture_seed;
        // Every group planned at once against the world before any
        // writes; a group whose box an earlier group wrote into is planned
        // again when its turn comes, so each plan reads what a serial
        // settle would.
        let mut early: Vec<Option<SettlePlan>> = if parts.len() >= POOL_PARTS {
            let world: &World = self;
            parts
                .par_iter()
                .map_init(PostScratch::default, |s, (lo, hi, seeds)| {
                    plan_part(world, &t, seed, *lo, *hi, seeds, s)
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut wrote: Vec<IVec3> = Vec::new();
        for (k, (lo, hi, seeds)) in parts.into_iter().enumerate() {
            let (bmin, bmax) = (lo - MARGIN_BRICKS, hi + MARGIN_BRICKS);
            let stale = || {
                wrote
                    .iter()
                    .any(|b| b.cmpge(bmin).all() && b.cmple(bmax).all())
            };
            let plan = match early.get_mut(k).map(Option::take) {
                Some(plan) if !stale() => plan,
                _ => plan_part(self, &t, seed, lo, hi, &seeds, &mut scratch),
            };
            let Some(plan) = plan else {
                continue;
            };
            self.destroy_preflight(&plan.writes)?;
            // The pieces' structure bytes, before the writes clear them.
            let bytes: Vec<_> = plan.objects.iter().map(|p| self.structure_of(p)).collect();
            let mut changed = Vec::with_capacity(plan.writes.len());
            for (gb, b) in &plan.writes.bricks {
                let bi = brick_index_v((*gb & 7).as_uvec3());
                if self.edit_brick(0, *gb >> 3, bi, |dst| *dst = *b)? {
                    changed.push(*gb);
                }
            }
            written.extend_from_slice(&changed);
            if !early.is_empty() {
                wrote.extend_from_slice(&changed);
            }
            self.propagate_changed(changed)?;
            for (piece, bytes) in plan.objects.iter().zip(&bytes) {
                self.drop_taken_structure(piece, bytes);
            }
            let mut refused = Vec::new();
            for (piece, bytes) in plan.objects.iter().zip(&bytes) {
                let serial = self.objects.allocate_applied_serial();
                match self.object_from_structured_voxels(piece, bytes, serial) {
                    Ok(Some(_)) => objects += 1,
                    Ok(None) => {}
                    Err(e) => {
                        log::debug!("settle: debris object not made: {e}");
                        refused.extend_from_slice(piece);
                    }
                }
            }
            let plan_remnants = super::apply::with_refused(&plan.remnants, refused);
            remnants += plan_remnants.len() as u32;
            if self.observe.particles_enabled() {
                self.observe.record_remnants(crate::observe::RemnantBatch {
                    origin: seeds[0],
                    force: 0,
                    throw: 0,
                    step: self.clock.step,
                    voxels: plan_remnants,
                });
            }
        }
        // Leaves the settle or the fire took the wood from fall: queued
        // for the simulation's budget, as a rule's writes are.
        self.queue_foliage_checks(&mut written);
        Ok(CommandOutcome::Settled { objects, remnants })
    }
}

/// Groups from which a settle plans them on the pool.
const POOL_PARTS: usize = 2;

/// The plan of one group (`lo..=hi` bricks holding `seeds`, global) read
/// from the world now, or `None` when its region is not loaded or the
/// plan writes nothing.
fn plan_part(
    world: &World,
    t: &PostTables,
    fracture_seed: u32,
    lo: IVec3,
    hi: IVec3,
    seeds: &[IVec3],
    scratch: &mut PostScratch,
) -> Option<SettlePlan> {
    let region = Region::view_around(world, lo - MARGIN_BRICKS, hi + MARGIN_BRICKS, lo, hi)?;
    let base = region.voxel_min();
    let local: Vec<IVec3> = seeds.iter().map(|v| *v - base).collect();
    let plan = settle_plan(
        &region,
        t,
        fracture_seed,
        &local,
        MAX_DEBRIS_OBJECTS,
        scratch,
    );
    (!plan.writes.is_empty()).then_some(plan)
}

/// Global voxels with materials.
type Remnants = Vec<(IVec3, u8)>;

/// What a burn-out settle writes ([`settle_plan`]).
#[derive(Debug, Clone, Default)]
struct SettlePlan {
    /// The bricks that change.
    pub writes: BrickWrites,
    /// Debris objects: global voxels with materials, ascending
    /// `(z, y, x)` (largest piece first, as [`debris::classify`] ranks).
    pub objects: Vec<Vec<(IVec3, u8)>>,
    /// Voxels removed as remnants, global, ascending `(z, y, x)`.
    pub remnants: Vec<(IVec3, u8)>,
}

/// The settle of `seeds` (region-local voxels whose material burnt out,
/// ascending): the supporting pieces holding a seed or touching one that
/// no longer reach anything that holds them become debris objects (at
/// most `objects_allowed`, the largest first) or remnants, and foliage
/// left hanging around the seeds becomes remnants (`destruction.md`,
/// "Burn-out settle"); loose pieces split along their seams and fracture
/// cells first. Pure: a function of the region and the seeds.
fn settle_plan(
    region: &Region,
    t: &super::props::PostTables,
    fracture_seed: u32,
    seeds: &[IVec3],
    objects_allowed: usize,
    post: &mut PostScratch,
) -> SettlePlan {
    post.reset(region);
    let mut near: Vec<(usize, Mask)> = Vec::with_capacity(seeds.len() * 2);
    let mut burnt: Vec<(usize, Mask)> = Vec::with_capacity(seeds.len());
    for &s in seeds {
        for (i, v) in std::iter::once(s)
            .chain(FACES.iter().map(|d| s + *d))
            .enumerate()
        {
            if !region.contains(v) {
                continue;
            }
            let mut m = mask::NONE;
            mask::set(&mut m, brick_index_v((v & 7).as_uvec3()));
            let e = (region.slot_of(v >> 3), m);
            near.push(e);
            if i == 0 {
                burnt.push(e);
            }
        }
    }
    post.connect.run_from(region, &post.work, t, near);
    let floating = std::mem::take(&mut post.connect.floating);
    let mut pieces: Vec<Piece> = Vec::new();
    for c in &floating {
        let kind = debris::DebrisKind::Floating;
        super::split::take_split(post, region, c, kind, t, fracture_seed, &mut pieces);
    }
    let (fates, _) = debris::classify(&pieces, t, objects_allowed);
    let base_voxel = region.voxel_min();
    // (voxels, key, the piece's global voxels)
    let mut ranked: Vec<(usize, u32, Remnants)> = Vec::new();
    for (p, fate) in pieces.iter().zip(fates) {
        let voxels = p.voxels.iter().copied();
        if fate == Fate::Object {
            let mut g: Vec<(IVec3, u8)> = voxels.map(|(v, m)| (base_voxel + v, m)).collect();
            g.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
            ranked.push((p.voxels.len(), p.key, g));
        } else {
            post.remnants.extend(voxels);
        }
    }
    ranked.sort_unstable_by_key(|(n, key, _)| (std::cmp::Reverse(*n), *key));
    burnt.sort_unstable_by_key(|e| e.0);
    for (slot, m) in &burnt {
        post.add_air(*slot, m);
    }
    let air = post.air_sorted();
    // Leaves are left to the foliage checks the settle queues.
    post::clear_hanging_foliage(post, region, t, &air);
    let writes = post::changed_bricks(post, region);
    let remnants = post::global_remnants(&mut post.remnants, base_voxel);
    SettlePlan {
        writes,
        objects: ranked.into_iter().map(|(_, _, v)| v).collect(),
        remnants,
    }
}
