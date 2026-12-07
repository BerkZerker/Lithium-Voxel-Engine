//! Foliage never floats (`docs/systems/simulation.md` §9 "Foliage
//! falls", simulation-math §9c): a foliage voxel more than its material's
//! reach ([`MaterialPhysics::foliage_reach`], content data) from wood,
//! counted in steps through foliage, is detached; it is removed and falls
//! as leaf particles, a few each tick over at least [`FALL_TICKS`],
//! whatever removed the wood.
//!
//! - **Which materials.** Foliage that detaches: a reach above 0 (the
//!   example pack's leaves and needles, 24). Wood that holds it: a
//!   material flagged `tree` and not `foliage` (trunks and bark,
//!   generated and grown alike). Grass, flowers
//!   and saplings have no reach and never detach.
//! - **The check** ([`FoliageCheck`], [`CommandKind::CheckFoliage`]) names
//!   the storage bricks something wrote; the search (`search`) reads
//!   the foliage around them, never the whole world. The authority's
//!   history issues it after every step that writes voxels (brush, cut,
//!   destroy and G6 felling, place, piece removal), in the same
//!   undo step, so undo puts the leaves back. Rules (fire, a burn-out
//!   settle) queue it instead ([`World::queue_foliage_checks`]); the
//!   simulation runs the queued checks together, one search every few
//!   ticks ([`FoliageBudget::checks`]), so a burning trunk's crown is
//!   walked once a round, not once per ignited voxel.
//! - **The drop** (`drop`): the detached parts that touch nothing holding
//!   them fall as debris objects, which shed their leaves where they
//!   strike something (`shed`); the rest die.
//! - **The death** ([`FallJob`]): the dying voxels, in a hashed order,
//!   leave the world over [`FALL_TICKS`] ticks under a per-tick write
//!   budget shared in serial order ([`World::step_foliage`],
//!   [`DEFAULT_FOLIAGE_WRITES`]); each one still foliage when its turn
//!   comes becomes air and a leaf particle source
//!   ([`crate::observe::ParticleSources::leaves`]), a share of them
//!   shown falling.
//!
//! Queued checks and jobs are world state: saved (format 22), hashed
//! while not empty, and restored by undo (a step's job by serial,
//! [`FoliagePatch`]).
//!
//! [`MaterialPhysics::foliage_reach`]: crate::destruct::material::MaterialPhysics::foliage_reach
//! [`CommandKind::CheckFoliage`]: crate::CommandKind::CheckFoliage

mod drop;
mod fall;
pub(crate) mod search;
mod shed;
#[cfg(test)]
mod tests;

use glam::IVec3;

use crate::command::{CommandError, CommandOutcome};
use crate::materials::{FLAG_FOLIAGE, FLAG_TREE, MaterialRegistry};
use crate::world::World;

pub use drop::MIN_FALLING_LEAVES;
pub use fall::{
    DEFAULT_CHECK_EVERY, DEFAULT_FOLIAGE_WRITES, FoliageBudget, FoliageStats, UNION_BRICKS,
};
pub use search::Detached;
pub(crate) use shed::holds_leaves;

/// Ticks dying foliage takes to go: 3 s at the default 20
/// ticks per second, whatever its size, so
/// the leaves go as a short shower, not in one frame.
pub const FALL_TICKS: u32 = 60;
/// Foliage voxels one search visits at most; past it the
/// search detaches nothing (a canopy of many trees grown together).
pub const MAX_FOLIAGE_SEARCH: usize = 1 << 18;
/// Largest reach honoured, steps: the search stores depths up to twice
/// it in a byte.
pub const MAX_FOLIAGE_REACH: u8 = 120;
/// Storage bricks per axis a [`FoliageCheck`] may name.
pub const MAX_FOLIAGE_CHECK_BRICKS: i32 = 256;
/// Most checks waiting at once; past it the newest are dropped (a forest
/// fire's worth).
pub const MAX_QUEUED_CHECKS: usize = 1 << 14;

/// Check the foliage near level 0 storage bricks `min..=max` (global
/// brick coordinates, inclusive).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FoliageCheck {
    /// Lowest brick.
    pub min: IVec3,
    /// Highest brick.
    pub max: IVec3,
}

impl FoliageCheck {
    /// The check of the bricks `keys` span; `None` for none.
    pub fn spanning(keys: impl IntoIterator<Item = IVec3>) -> Option<Self> {
        let mut it = keys.into_iter();
        let first = it.next()?;
        let (min, max) = it.fold((first, first), |(lo, hi), k| (lo.min(k), hi.max(k)));
        Some(Self { min, max })
    }

    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        let d = self.max - self.min;
        d.cmpge(IVec3::ZERO).all() && d.cmplt(IVec3::splat(MAX_FOLIAGE_CHECK_BRICKS)).all()
    }
}

/// Detached foliage falling, a share each tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallJob {
    /// Its serial (the order jobs share the budget in).
    pub serial: u64,
    /// Voxels it removes per tick (before the budget).
    pub per_tick: u32,
    /// The voxels still to fall, in falling order.
    pub voxels: Vec<IVec3>,
}

/// A job as an undo step writes it back: `None` removes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoliagePatch {
    /// The job's serial.
    pub serial: u64,
    /// The job, or `None`.
    pub job: Option<FallJob>,
}

/// The world's falling foliage: queued checks and jobs (see the module
/// docs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoliageFalls {
    checks: Vec<FoliageCheck>,
    jobs: Vec<FallJob>,
    next_serial: u64,
}

impl FoliageFalls {
    /// Nothing queued and nothing falling.
    pub fn is_empty(&self) -> bool {
        self.checks.is_empty() && self.jobs.is_empty()
    }

    /// Checks waiting, oldest first.
    pub fn checks(&self) -> &[FoliageCheck] {
        &self.checks
    }

    /// Jobs in serial order.
    pub fn jobs(&self) -> &[FallJob] {
        &self.jobs
    }

    /// The serial the next job takes.
    pub fn next_serial(&self) -> u64 {
        self.next_serial
    }

    /// Voxels still to fall.
    pub fn falling(&self) -> usize {
        self.jobs.iter().map(|j| j.voxels.len()).sum()
    }

    /// Forget everything (a world reset).
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Install saved state (the world's was cleared).
    pub(crate) fn install(&mut self, next: u64, checks: Vec<FoliageCheck>, jobs: Vec<FallJob>) {
        self.next_serial = next;
        self.checks = checks;
        self.jobs = jobs;
    }

    /// The job with `serial`, if any.
    pub fn job(&self, serial: u64) -> Option<&FallJob> {
        self.jobs
            .binary_search_by_key(&serial, |j| j.serial)
            .ok()
            .map(|i| &self.jobs[i])
    }

    /// Write `p` back exactly.
    fn put(&mut self, p: &FoliagePatch) {
        match self.jobs.binary_search_by_key(&p.serial, |j| j.serial) {
            Ok(i) => match &p.job {
                Some(j) => self.jobs[i] = j.clone(),
                None => {
                    self.jobs.remove(i);
                }
            },
            Err(i) => {
                if let Some(j) = &p.job {
                    self.jobs.insert(i, j.clone());
                }
            }
        }
    }
}

/// Per-material data of the search.
#[derive(Debug, Clone)]
pub(crate) struct Tables {
    /// Reach in steps (0: never detaches).
    pub reach: [u8; 256],
    /// Holds foliage.
    pub wood: [bool; 256],
    /// The largest reach.
    pub max: u8,
    /// Each material's search cell (`search::cells`): its reach, the
    /// holding mark for wood, else the other mark; one load a voxel
    /// rather than a branch (burn reads pages on one thread).
    pub class: [u8; 256],
}

impl Tables {
    pub(crate) fn new(materials: &MaterialRegistry) -> Self {
        let mut t = Tables {
            reach: [0; 256],
            wood: [false; 256],
            max: 0,
            class: [0; 256],
        };
        for id in 1..=255u8 {
            let i = id as usize;
            let flags = materials.get(id).flags;
            t.wood[i] = flags & FLAG_TREE != 0 && flags & FLAG_FOLIAGE == 0;
            t.reach[i] = materials.physics(id).foliage_reach.min(MAX_FOLIAGE_REACH);
        }
        t.derive();
        t
    }

    /// Set `max` and `class` from `reach` and `wood`.
    pub(crate) fn derive(&mut self) {
        self.max = self.reach.iter().copied().max().unwrap_or(0);
        self.class = std::array::from_fn(|i| search::class_of(self.reach[i], self.wood[i]));
        self.class[0] = search::class_of(0, false);
    }
}

/// What a [`FoliageCheck`] would detach now ([`World::plan_foliage`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FoliagePlan {
    /// The search's result.
    pub detached: Detached,
}

impl FoliagePlan {
    /// The level 0 storage bricks of the detached voxels, ascending
    /// `(z, y, x)`, each once.
    pub fn keys(&self) -> Vec<IVec3> {
        let mut keys: Vec<IVec3> = self.detached.voxels.iter().map(|v| *v >> 3).collect();
        keys.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        keys.dedup();
        keys
    }
}

/// The falling order of a job's voxels: hashed, so a crown thins out
/// everywhere at once instead of from one side.
fn falling_order(serial: u64, voxels: &mut [IVec3]) {
    let h = |v: &IVec3| {
        let k = (v.x as u32 as u64) ^ ((v.y as u32 as u64) << 21) ^ ((v.z as u32 as u64) << 42);
        (
            crate::hash::mix64(k ^ serial.rotate_left(17)),
            v.z,
            v.y,
            v.x,
        )
    };
    voxels.sort_unstable_by_key(h);
}

impl World {
    /// Whether material `m` is wood that holds foliage (flagged `tree`,
    /// not `foliage`).
    pub fn holds_foliage(&self, m: u8) -> bool {
        let flags = self.materials.get(m).flags;
        m != 0 && flags & FLAG_TREE != 0 && flags & FLAG_FOLIAGE == 0
    }

    /// Whether any material detaches (a pack without foliage reach never
    /// checks).
    pub fn foliage_detaches(&self) -> bool {
        Tables::new(&self.materials).max > 0
    }

    /// The check of the storage bricks `keys`, or `None` when nothing in
    /// this world detaches, `keys` is empty or spans too far (logged).
    pub fn foliage_check_for(&self, keys: impl IntoIterator<Item = IVec3>) -> Option<FoliageCheck> {
        if !self.foliage_detaches() {
            return None;
        }
        let check = FoliageCheck::spanning(keys)?;
        if !check.is_valid() {
            log::debug!("foliage: check of {check:?} spans too far; skipped");
            return None;
        }
        Some(check)
    }

    /// What `check` would detach now (reads only).
    pub fn plan_foliage(&self, check: &FoliageCheck) -> FoliagePlan {
        FoliagePlan {
            detached: search::detached(self, &Tables::new(&self.materials), check),
        }
    }

    /// Apply [`CommandKind::CheckFoliage`](crate::CommandKind::CheckFoliage).
    pub(crate) fn apply_check_foliage(
        &mut self,
        check: &FoliageCheck,
    ) -> Result<CommandOutcome, CommandError> {
        if !check.is_valid() {
            return Err(CommandError::Invalid("foliage check bricks"));
        }
        let plan = self.plan_foliage(check);
        Ok(self.apply_foliage_plan(plan))
    }

    /// Drop `plan`'s voxels: the parts nothing holds fall as debris
    /// objects (`drop`), the rest die as a job under the next serial.
    pub(crate) fn apply_foliage_plan(&mut self, plan: FoliagePlan) -> CommandOutcome {
        let detached = plan.detached.voxels.len() as u32;
        let mut written = Vec::new();
        let mut voxels = self.drop_unsupported(plan.detached.voxels, &mut written);
        if !written.is_empty()
            && let Err(e) = self.propagate_changed(written)
        {
            log::warn!("foliage: propagating the falling parts: {e}");
        }
        if !voxels.is_empty() {
            let serial = self.foliage.next_serial;
            self.foliage.next_serial += 1;
            falling_order(serial, &mut voxels);
            self.foliage.jobs.push(FallJob {
                serial,
                per_tick: detached.div_ceil(FALL_TICKS),
                voxels,
            });
        }
        CommandOutcome::FoliageChecked { detached }
    }

    /// Queue checks of the storage bricks `keys` (emptied) for the
    /// simulation: sorted and deduplicated, one check per brick, appended
    /// oldest first (the simulation's round searches them together, so a
    /// box around scattered bricks never scans the ground between them).
    /// Nothing when nothing detaches.
    pub fn queue_foliage_checks(&mut self, keys: &mut Vec<IVec3>) {
        if keys.is_empty() {
            return;
        }
        if !self.foliage_detaches() {
            keys.clear();
            return;
        }
        keys.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        keys.dedup();
        let room = MAX_QUEUED_CHECKS.saturating_sub(self.foliage.checks.len());
        if keys.len() > room {
            log::debug!("foliage: {} checks dropped (queue full)", keys.len() - room);
        }
        self.foliage.checks.extend(
            keys.drain(..)
                .take(room)
                .map(|k| FoliageCheck { min: k, max: k }),
        );
        keys.clear();
    }

    /// The current values of the jobs `serials` as patches (undo).
    pub(crate) fn foliage_patches(&self, serials: impl Iterator<Item = u64>) -> Vec<FoliagePatch> {
        serials
            .map(|serial| FoliagePatch {
                serial,
                job: self.foliage.job(serial).cloned(),
            })
            .collect()
    }

    /// Write `patches` back exactly (undo and redo).
    pub(crate) fn put_foliage(&mut self, patches: &[FoliagePatch]) {
        for p in patches {
            self.foliage.put(p);
        }
    }
}
