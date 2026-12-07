//! Rules (simulation.md §4); the registry that holds them is `registry.rs`
//! ([`RuleRegistry`]).
//!
//! A rule is registered per material, like a Luanti ABM: which materials
//! it runs on ([`Rule::triggers`]), how it is triggered ([`RuleMode`]),
//! and a **pull-form** function ([`Rule::tick`]) that decides one voxel's
//! fate from a read-only [`SimView`] of the world at the start of the
//! tick and writes what it decides into a [`ChangeSink`]: voxel writes,
//! scheduled ticks, wakes and, for multi-voxel outcomes, commands. Rule
//! ids and names are stable and persisted (saves map ids by name); ids
//! 0-999 are the engine's, 1000 and up a game's.

use glam::IVec3;
use lithium_core::CommandKind;

use crate::rng::SimRng;
use crate::view::SimView;
use crate::wheel::Scheduled;

mod registry;

pub(crate) use registry::Entry;
pub use registry::{RuleError, RuleRegistry};

/// Stable rule id, persisted in saves next to the rule's name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RuleId(pub u16);

/// First id available to games (lower ids are the engine's).
pub const FIRST_GAME_RULE: u16 = 1000;

/// A set of material ids (256 bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct MaterialSet(pub [u64; 4]);

impl MaterialSet {
    /// No material.
    pub const EMPTY: MaterialSet = MaterialSet([0; 4]);

    /// The set of `ids`.
    pub fn of(ids: &[u8]) -> Self {
        let mut s = Self::EMPTY;
        for &m in ids {
            s.insert(m);
        }
        s
    }

    /// Add `m`.
    #[inline]
    pub fn insert(&mut self, m: u8) {
        self.0[(m >> 6) as usize] |= 1 << (m & 63);
    }

    /// Whether `m` is in the set.
    #[inline]
    pub fn contains(&self, m: u8) -> bool {
        (self.0[(m >> 6) as usize] >> (m & 63)) & 1 != 0
    }

    /// Union.
    pub fn union(&self, o: &MaterialSet) -> MaterialSet {
        MaterialSet(std::array::from_fn(|i| self.0[i] | o.0[i]))
    }

    /// Intersection.
    pub fn intersection(&self, o: &MaterialSet) -> MaterialSet {
        MaterialSet(std::array::from_fn(|i| self.0[i] & o.0[i]))
    }

    /// Whether the sets share a material.
    pub fn intersects(&self, o: &MaterialSet) -> bool {
        (0..4).any(|i| self.0[i] & o.0[i] != 0)
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.0 == [0; 4]
    }

    /// The materials in the set, ascending.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (0..=255u8).filter(|&m| self.contains(m))
    }
}

/// When a rule runs. Any rule also runs when a scheduled entry addressed
/// to it falls due ([`Cause::Scheduled`]), whatever its mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleMode {
    /// Sampled: each awake brick draws `random_draws` uniform positions
    /// per tick (`SimConfig::random_draws`); a drawn trigger voxel runs
    /// the rule when its pass draw is below `threshold`
    /// ([`crate::rng::threshold`]). Per-voxel rate `k p / 512` per tick.
    Random {
        /// Pass threshold of the draw (`p * 2^32`).
        threshold: u64,
    },
    /// Every `every` ticks (staggered per brick), on trigger voxels within
    /// Chebyshev distance `reach` (at most 3) of a material in `near`;
    /// with a `budget`, on at most that many of them per brick, a
    /// different pseudo-random share each run (stochastic random-tick
    /// sampling so the work per brick stays bounded however much burns).
    Periodic {
        /// Period in ticks.
        every: u16,
        /// Materials whose presence nearby makes a voxel a candidate.
        near: MaterialSet,
        /// Neighbourhood reach in voxels (1..=3).
        reach: u8,
        /// Candidates evaluated per brick and run (0: every one). Each
        /// evaluated voxel stands for `candidates / budget` of them
        /// ([`Cause::Periodic`]'s `weight_q16`), so a rule scales its
        /// odds to keep its average rate.
        budget: u16,
    },
    /// Only through scheduled entries.
    Scheduled,
    /// Scheduled `delay` ticks after one of a trigger voxel's six face
    /// neighbours changed.
    OnNeighbourChange {
        /// Delay in ticks.
        delay: u16,
    },
    /// When a command writes a trigger material (brush, destroy, undo,
    /// redo, stamp), or one is found in a brick thawed from a record.
    OnPlace,
}

/// Why [`Rule::tick`] is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A random draw landed on the voxel and passed.
    Random,
    /// The periodic pass found the voxel near a `near` material.
    Periodic {
        /// How many candidates this evaluation stands for, Q16 (65536:
        /// every candidate of the brick ran; above it, a budget picked a
        /// share and the rule multiplies its per-run odds by this).
        weight_q16: u32,
    },
    /// A scheduled entry for this rule fell due.
    Scheduled {
        /// The entry's payload.
        payload: u16,
    },
    /// A command wrote the voxel's material at tick `tick`.
    Placed {
        /// Tick of the write.
        tick: u64,
    },
    /// Fixed-point probe: evaluate as if every draw passed.
    Probe,
}

/// Whether a rule found something to do (keeps its brick awake).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Activity {
    /// Nothing to do here.
    #[default]
    Idle,
    /// Did something or is waiting on something.
    Active,
}

impl Activity {
    /// `Active` if either is.
    pub fn or(self, o: Activity) -> Activity {
        if self == Activity::Active || o == Activity::Active {
            Activity::Active
        } else {
            Activity::Idle
        }
    }
}

/// Why generated terrain is a fixed point of a rule (simulation-math
/// §14), checked by the `fixed_point` tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixedPoint {
    /// Runs only from a scheduled entry, a neighbour change or a
    /// placement, none of which exist in a generated world.
    Triggered,
    /// Its precondition needs a material of the set nearby, and the
    /// generator never emits one.
    NeedsForeign(MaterialSet),
    /// Its precondition needs the target's disturbed bit.
    NeedsDisturbed,
    /// Each case needs the target's disturbed bit or its brick in the heat
    /// field (the reaction rows); a generated world has neither.
    DisturbedOrHeat,
    /// It acts only where its material is out of balance (lava over a
    /// drop, or standing thicker than its rest depth at an edge), and the
    /// generator leaves it level; the probe on generated lava checks.
    AtRest,
}

/// A world rule (see the module docs).
pub trait Rule: Send + Sync {
    /// Stable id, persisted in saves. Never reused.
    fn id(&self) -> RuleId;
    /// Stable name, written to saves next to the id.
    fn name(&self) -> &str;
    /// Materials this rule runs on.
    fn triggers(&self) -> MaterialSet;
    /// When it runs.
    fn mode(&self) -> RuleMode;
    /// Why generated terrain is a fixed point of this rule.
    fn fixed_point(&self) -> FixedPoint;
    /// Decide voxel `v`'s fate from `view` (the world at the start of the
    /// tick). Write `v` (pull form) or, for multi-voxel outcomes, other
    /// voxels and commands; schedule ticks; wake bricks. `rng` holds this
    /// (rule, voxel, tick)'s random values; draw 0 was the pass draw of a
    /// random rule, so use draws from 1.
    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity;

    /// Whether a periodic rule could act anywhere in the brick `view`
    /// computes (its temperature, its disturbed bits): `false` skips the
    /// rule there this tick, before the neighbourhood copy and the
    /// per-voxel calls (the heat rows' gate, `docs/systems/heat.md` §6).
    /// Default: always.
    fn brick_gate(&self, view: &SimView) -> bool {
        let _ = view;
        true
    }

    /// Of `triggers` (the rule's [`Rule::triggers`]), the materials a
    /// periodic rule could act on in the brick `view` computes: a brick
    /// holding none of them skips the rule before the neighbourhood copy
    /// and the per-voxel calls (water a body wrote back, warm, is no
    /// reaction's trigger). It must keep every material whose voxels
    /// [`Rule::tick`] could act on or call active there. Default:
    /// `triggers` where [`Rule::brick_gate`] passes, else none.
    fn brick_triggers(&self, view: &SimView, triggers: MaterialSet) -> MaterialSet {
        if self.brick_gate(view) {
            triggers
        } else {
            MaterialSet::EMPTY
        }
    }

    /// Feed the rule's tunable parameters to `h` (the registry's
    /// [`RuleRegistry::version`], which saves record), so a save made
    /// with other settings of the same rule is told apart. Default: none.
    fn hash_params(&self, _h: &mut lithium_core::hash::StableHasher) {}
}

/// Collects a rule's outputs. The executor sets the rule and tick before
/// each call and applies everything after the tick's compute phase, in
/// work order (writes first, then commands), on the main thread.
#[derive(Debug, Default)]
pub struct ChangeSink {
    pub(crate) tick: u64,
    pub(crate) rule: RuleId,
    pub(crate) writes: Vec<(IVec3, u8)>,
    pub(crate) schedules: Vec<Scheduled>,
    pub(crate) commands: Vec<(IVec3, RuleId, CommandKind)>,
    pub(crate) wakes: Vec<IVec3>,
    pub(crate) emits: Vec<(IVec3, crate::rules::reactions::Emit)>,
}

impl ChangeSink {
    /// The tick being computed.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Write material `m` at voxel `v` (applied after the compute phase;
    /// a later write to the same voxel in work order wins).
    pub fn set(&mut self, v: IVec3, m: u8) {
        self.writes.push((v, m));
    }

    /// Schedule this rule on `v` in `delay` ticks (at least 1).
    pub fn schedule(&mut self, v: IVec3, delay: u64, payload: u16) {
        let rule = self.rule;
        self.schedule_at(v, rule, self.tick + delay.max(1), 0, payload);
    }

    /// Schedule `rule` on `v` at tick `due` (moved to the next tick if it
    /// is not in the future) with priority `prio`.
    pub fn schedule_at(&mut self, v: IVec3, rule: RuleId, due: u64, prio: i8, payload: u16) {
        self.schedules.push(Scheduled {
            due: due.max(self.tick + 1),
            prio,
            voxel: v,
            rule,
            payload,
        });
    }

    /// Emit a command (applied after the tick's writes, ordered by
    /// `(origin voxel, rule)`, through `World::apply_consequence`: not
    /// logged, a replay regenerates it).
    pub fn command(&mut self, origin: IVec3, kind: CommandKind) {
        let rule = self.rule;
        self.commands.push((origin, rule, kind));
    }

    /// Keep the brick holding voxel `v` awake.
    pub fn wake(&mut self, v: IVec3) {
        // A burning brick's voxels wake the same few bricks one after
        // another (a fire's 370, 000 wakes a tick).
        let b = v >> 3;
        if !self.wakes.iter().rev().take(8).any(|&w| w == b) {
            self.wakes.push(b);
        }
    }

    /// Show `e` at voxel `v` when this tick's writes apply (presentation
    /// only: the observer's particle sources, never saved or hashed).
    pub fn emit(&mut self, v: IVec3, e: crate::rules::reactions::Emit) {
        self.emits.push((v, e));
    }

    /// Whether nothing was emitted.
    pub fn is_empty(&self) -> bool {
        self.writes.is_empty()
            && self.schedules.is_empty()
            && self.commands.is_empty()
            && self.wakes.is_empty()
            && self.emits.is_empty()
    }

    /// Forget every output, keeping the allocations.
    pub fn clear(&mut self) {
        self.writes.clear();
        self.schedules.clear();
        self.commands.clear();
        self.wakes.clear();
        self.emits.clear();
    }
}
