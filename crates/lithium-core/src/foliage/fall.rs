//! One tick of falling foliage ([`World::step_foliage`]): on a round's
//! tick the queued checks as one search, then each job's share of voxels
//! in serial order under a write budget.

use glam::IVec3;
use rayon::prelude::*;

use super::{FallJob, Tables, search};
use crate::brick::Brick;
use crate::consts::brick_index_v;
use crate::world::World;

/// What one tick may spend (simulation settings).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoliageBudget {
    /// Whether the queued checks run this tick (the simulation runs a
    /// round every [`DEFAULT_CHECK_EVERY`] ticks: the checks a burning
    /// trunk queues tick after tick share one walk of its crown).
    pub checks: bool,
    /// Foliage voxels the queued checks may visit when the round's one
    /// search gives up (past [`super::MAX_FOLIAGE_SEARCH`]) and they run
    /// one by one; the first check runs whatever its size.
    pub search: u32,
    /// Voxels the jobs may remove, shared in serial order.
    pub writes: u32,
}

/// Dying voxels that go per tick by default (a dying crown
/// goes in [`super::FALL_TICKS`] whatever its size, so the budget bounds
/// the tick's writes, not the leaves shown; the particles show
/// `particles.toml` `detached_share` of them). 4,096 a tick takes a
/// 245,000-voxel crown in 3 s.
pub const DEFAULT_FOLIAGE_WRITES: u32 = 4096;

/// Ticks between rounds of queued checks by default: a
/// quarter second at 20 ticks per second, as late as leaves may start to
/// fall after their wood burns; measured on the burning copse
/// (`lithium-sim` `forest_fire_cost`).
pub const DEFAULT_CHECK_EVERY: u32 = 5;

impl Default for FoliageBudget {
    fn default() -> Self {
        Self {
            checks: true,
            search: 1 << 17,
            writes: DEFAULT_FOLIAGE_WRITES,
        }
    }
}

/// Most bricks a round's one search takes: a round with
/// more goes straight to the one-by-one checks, as when its search gives
/// up. In the forest burn's rounds the search gave up from 737 bricks on
/// and completed up to 3,402; past 2,048, 766 of its 804 rounds that gave
/// up are skipped and 2 that would have completed check one by one (burn
/// 141.9 -> 115.1 s, the frames alike but for the falling leaves' places;
/// keeping large canopy detachments bounded per tick).
pub const UNION_BRICKS: usize = 2048;

/// What one tick did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FoliageStats {
    /// Queued checks run.
    pub checks: u32,
    /// Foliage voxels they visited.
    pub visited: u32,
    /// Voxels detached by them.
    pub detached: u32,
    /// Voxels that fell (became air).
    pub fell: u32,
}

impl World {
    /// One tick of falling foliage (see the module docs): run queued
    /// checks, then remove each job's share of voxels. A voxel that is no
    /// longer foliage when its turn comes, or lies in a chunk not loaded,
    /// is skipped. Pushes the level 0 storage bricks written to `changed`
    /// (the caller propagates them) and records the fallen voxels for the
    /// particles.
    pub fn step_foliage(
        &mut self,
        budget: FoliageBudget,
        changed: &mut Vec<IVec3>,
    ) -> FoliageStats {
        let mut stats = FoliageStats::default();
        if self.foliage.is_empty() {
            return stats;
        }
        let t = Tables::new(&self.materials);
        // 1. Queued checks: one search of all their bricks; if it gives
        // up (a canopy grown together), one by one, oldest first. The
        // searches only read the world (their plans apply after), so the
        // oldest check runs beside the round's search, and the next ones
        // in growing batches, taken in order under the budget.
        let world: &World = self;
        let checks = &world.foliage.checks;
        let mut found: Vec<Vec<IVec3>> = Vec::new();
        let mut whole = false;
        let mut pending: Vec<search::Detached> = Vec::new();
        if budget.checks && !checks.is_empty() {
            let mut bricks: Vec<IVec3> = Vec::new();
            for c in checks {
                for z in c.min.z..=c.max.z {
                    for y in c.min.y..=c.max.y {
                        for x in c.min.x..=c.max.x {
                            bricks.push(IVec3::new(x, y, z));
                        }
                    }
                }
            }
            bricks.sort_unstable_by_key(|k| (k.z, k.y, k.x));
            bricks.dedup();
            if bricks.len() <= UNION_BRICKS {
                let (d, oldest) = rayon::join(
                    || search::detached_near(world, &t, &bricks),
                    || (checks.len() > 1).then(|| search::detached(world, &t, &checks[0])),
                );
                stats.visited += d.visited as u32;
                if d.complete {
                    whole = true;
                    stats.checks = checks.len() as u32;
                    stats.detached += d.voxels.len() as u32;
                    found.push(d.voxels);
                } else {
                    pending.extend(oldest);
                }
            }
        }
        // The budget is the one-by-one searches' own: charged the round's
        // search too, which gives up past twice the budget, a burning
        // forest's full queue ran one check a round.
        let one_by_one = budget.checks && !whole;
        let mut spent = 0u32;
        let (mut next, mut batch) = (0, 2);
        'checks: while one_by_one && next < checks.len() {
            if pending.is_empty() {
                let end = (next + batch).min(checks.len());
                pending = checks[next..end]
                    .par_iter()
                    .map(|c| search::detached(world, &t, c))
                    .collect();
                batch *= 2;
            }
            for d in pending.drain(..) {
                if !found.is_empty() && spent >= budget.search {
                    break 'checks;
                }
                let check = &checks[next];
                next += 1;
                spent = spent.saturating_add(d.visited as u32);
                stats.visited += d.visited as u32;
                stats.checks += 1;
                if !d.complete {
                    log::debug!("foliage: check {check:?} gave up past the search cap");
                }
                stats.detached += d.voxels.len() as u32;
                found.push(d.voxels);
            }
        }
        if whole {
            self.foliage.checks.clear();
        } else {
            self.foliage.checks.drain(..found.len());
        }
        for voxels in found {
            self.apply_foliage_plan(super::FoliagePlan {
                detached: super::Detached {
                    voxels,
                    visited: 0,
                    complete: true,
                },
            });
        }
        // 2. The jobs' shares, in serial order.
        let mut left = budget.writes;
        let mut fall: Vec<(IVec3, u32, IVec3)> = Vec::new();
        let mut seq = 0u32;
        for job in &mut self.foliage.jobs {
            if left == 0 {
                break;
            }
            let n = (job.per_tick.min(left) as usize).min(job.voxels.len());
            left -= n as u32;
            for v in job.voxels.drain(..n) {
                fall.push((v >> 3, seq, v));
                seq += 1;
            }
        }
        self.foliage.jobs.retain(|j: &FallJob| !j.voxels.is_empty());
        fall.sort_unstable_by_key(|&(k, s, _)| (k.z, k.y, k.x, s));
        let mut leaves: Vec<(IVec3, u8)> = Vec::new();
        for group in fall.chunk_by(|a, b| a.0 == b.0) {
            let gb = group[0].0;
            let chunk = gb >> 3;
            // Loaded.
            if !self.level0_resident(chunk) {
                continue;
            }
            let bi = brick_index_v((gb & 7).as_uvec3());
            let mut b: Brick = self.expand_brick(self.brick_ref(0, chunk, bi));
            let before = leaves.len();
            for &(_, _, v) in group {
                let i = brick_index_v((v & 7).as_uvec3());
                let m = b.get_index(i);
                if t.reach[m as usize] > 0 {
                    b.set_index(i, 0);
                    leaves.push((v, m));
                }
            }
            if leaves.len() == before {
                continue;
            }
            match self.edit_brick(0, chunk, bi, |dst| *dst = b) {
                Ok(true) => changed.push(gb),
                Ok(false) => {}
                Err(e) => {
                    log::warn!("foliage: writing brick {gb}: {e}");
                    leaves.truncate(before);
                }
            }
        }
        stats.fell = leaves.len() as u32;
        self.observe.record_leaves(&leaves);
        stats
    }
}
