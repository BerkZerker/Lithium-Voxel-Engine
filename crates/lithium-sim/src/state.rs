//! The simulation's persistent state ([`SimState`]): configuration, the
//! active set (awake bricks per level 0 chunk), the tickable index, the
//! timing wheel, anchors and the running hash. Moving chunks between the
//! active set and frozen [`lithium_core::SimRecord`]s is [`freeze`].
//!
//! Where the simulation runs (simulation.md §8): in the level 0 chunks the
//! streamer keeps loaded, nowhere else. A chunk outside the loaded window
//! is not simulated: its rule state waits frozen in the edited store and
//! its water stays as it was, both resuming when the chunk loads again.

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::coords::world_to_chunk;
use lithium_core::{Anchor, World};

use crate::mask::{self, Mask};
use crate::rule::RuleRegistry;
use crate::wheel::{Scheduled, TimerWheel};

mod freeze;

pub(crate) use freeze::record_digest;

/// Simulation ticks per simulated second by default (`SIM_TPS`).
pub const DEFAULT_TPS: u32 = 20;

/// World or session settings of a simulation (the thread count is the one
/// machine knob, given to [`crate::Simulation::new`], and it does not
/// change results).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimConfig {
    /// World seed (all randomness hashes it).
    pub seed: u64,
    /// Simulation ticks per simulated second; must divide the clock's 120
    /// steps per second (`--sim-tps`, default 20).
    pub tps: u32,
    /// Random positions drawn per awake brick per tick (`k`, at most 16).
    pub random_draws: u8,
    /// Quiet ticks before a brick sleeps.
    pub sleep_after: u8,
    /// Debug and tests: bricks never fall asleep.
    pub never_sleep: bool,
    /// The water simulation (`docs/systems/water.md`).
    pub water: crate::water::WaterConfig,
    /// Foliage voxels the queued foliage checks may visit per tick (the
    /// first queued check runs whatever its size).
    pub foliage_search: u32,
    /// Dying foliage voxels that may go per tick, shared by the dying
    /// crowns in serial order
    /// ([`lithium_core::foliage::DEFAULT_FOLIAGE_WRITES`]).
    pub foliage_writes: u32,
    /// Ticks between rounds of the queued foliage checks (a round searches
    /// every brick queued since the last at once).
    pub foliage_check_every: u32,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            tps: DEFAULT_TPS,
            random_draws: 4,
            sleep_after: 40,
            never_sleep: false,
            water: crate::water::WaterConfig::default(),
            foliage_search: lithium_core::foliage::FoliageBudget::default().search,
            foliage_writes: lithium_core::foliage::FoliageBudget::default().writes,
            foliage_check_every: lithium_core::foliage::DEFAULT_CHECK_EVERY,
        }
    }
}

impl SimConfig {
    /// Clock steps per simulation tick (`120 / tps`).
    pub fn steps_per_tick(&self) -> u64 {
        lithium_core::clock::STEPS_PER_SECOND as u64 / self.tps.max(1) as u64
    }

    /// Whether `tps` divides the clock rate (a valid configuration).
    pub fn tps_valid(tps: u32) -> bool {
        tps > 0 && lithium_core::clock::STEPS_PER_SECOND.is_multiple_of(tps)
    }
}

/// Per-tick counters (overlay, benchmarks).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SimStats {
    /// The tick computed.
    pub tick: u64,
    /// Awake bricks after the tick.
    pub awake_bricks: u32,
    /// Chunks in the active set.
    pub active_chunks: u32,
    /// Work items (bricks) computed.
    pub work: u32,
    /// Scheduled entries run.
    pub entries_run: u32,
    /// Entries waiting.
    pub pending: u32,
    /// Voxels written.
    pub writes: u32,
    /// Level 0 bricks changed.
    pub changed_bricks: u32,
    /// Commands applied (settles).
    pub commands: u32,
    /// Chunks frozen this tick.
    pub frozen: u32,
    /// Chunks thawed this tick.
    pub thawed: u32,
    /// Main-thread milliseconds: journal, reach and work list.
    pub prepare_ms: f32,
    /// Wall milliseconds of the parallel compute phase.
    pub compute_ms: f32,
    /// Main-thread milliseconds applying writes, propagation, commands
    /// (and the water's tick).
    pub apply_ms: f32,
    /// Of `apply_ms`, the water's tick (`WaterSim::tick`: sources, river
    /// flows, the core's tick; the play-feel bench's water share).
    pub water_ms: f32,
    /// Milliseconds of the tick's state hash (the running hash and the
    /// water's digest, folded into `World::sim_hash`).
    pub hash_ms: f32,
}

impl SimStats {
    /// Total milliseconds of the tick.
    pub fn total_ms(&self) -> f32 {
        self.prepare_ms + self.compute_ms + self.apply_ms + self.hash_ms
    }
}

/// Tickable class bit: the brick holds a material with a random rule.
pub(crate) const HAS_RANDOM: u8 = 1;
/// Tickable class bit: the brick holds a material with a periodic rule.
pub(crate) const HAS_PERIODIC: u8 = 2;
/// The brick changed since its classes were computed.
pub(crate) const CLASSES_UNKNOWN: u8 = 0x80;

/// One level 0 chunk being simulated.
#[derive(Debug, Clone)]
pub(crate) struct ActiveChunk {
    pub(crate) awake: Mask,
    /// Ticks since a rule last reported activity, per brick.
    pub(crate) quiet: [u8; 512],
    /// The tickable index: which rule classes each brick's materials have
    /// (`HAS_*` bits, [`CLASSES_UNKNOWN`] until computed).
    pub(crate) tickable: [u8; 512],
    pub(crate) disturbed: BTreeMap<u16, Mask>,
    /// Wheel entries in this chunk.
    pub(crate) pending: u32,
    /// Per-voxel rule data pages (carried through freezes and saves
    /// unchanged by material rules).
    pub(crate) attributes: Vec<lithium_core::SimAttributePage>,
    /// Command writes it held while frozen, by brick index: the next tick's
    /// on-place rules see them.
    pub(crate) placed: Vec<(u16, Mask)>,
}

impl Default for ActiveChunk {
    fn default() -> Self {
        Self {
            awake: mask::EMPTY,
            quiet: [0; 512],
            tickable: [CLASSES_UNKNOWN; 512],
            disturbed: BTreeMap::new(),
            pending: 0,
            attributes: Vec::new(),
            placed: Vec::new(),
        }
    }
}

impl ActiveChunk {
    /// Whether nothing keeps the chunk in the active set.
    pub(crate) fn is_idle(&self) -> bool {
        !mask::any(&self.awake)
            && self.pending == 0
            && self.disturbed.is_empty()
            && self.attributes.is_empty()
    }
}

/// Ordered chunk key: (z, y, x).
pub(crate) type Key = (i32, i32, i32);

#[inline]
pub(crate) fn key(c: IVec3) -> Key {
    (c.z, c.y, c.x)
}

#[inline]
pub(crate) fn unkey(k: &Key) -> IVec3 {
    IVec3::new(k.2, k.1, k.0)
}

/// Ordered brick key: chunk key, then brick index in the chunk.
pub(crate) type BrickKey = (Key, u16);

/// The key of global level 0 brick `gb`.
#[inline]
pub(crate) fn brick_key(gb: IVec3) -> BrickKey {
    (
        key(gb >> 3),
        lithium_core::consts::brick_index_v((gb & 7).as_uvec3()) as u16,
    )
}

/// Global brick of a brick key.
#[inline]
pub(crate) fn brick_of(k: &BrickKey) -> IVec3 {
    unkey(&k.0) * 8 + mask::coord(k.1 as usize).as_ivec3()
}

/// Chunk-local voxel index `x + y*64 + z*4096` of global voxel `v`.
#[inline]
pub(crate) fn chunk_voxel(v: IVec3) -> u32 {
    let l = v & 63;
    (l.x + l.y * 64 + l.z * 4096) as u32
}

/// Global voxel of chunk-local index `i` in chunk `c`.
#[inline]
pub(crate) fn from_chunk_voxel(c: IVec3, i: u32) -> IVec3 {
    let i = i as i32;
    c * 64 + IVec3::new(i & 63, (i >> 6) & 63, i >> 12)
}

/// Whether level 0 chunk `c` is loaded for the simulation: inside the
/// level 0 window and loaded there. What the water core and the rule
/// engine read; a chunk that is not loaded reads as a wall.
#[inline]
pub(crate) fn loaded(world: &World, c: IVec3) -> bool {
    world.level0_resident(c)
}

/// Whether level 0 chunk `c` lies inside [`window`] and is loaded: where
/// the water runs (moving water in the window's outer ring of chunks
/// parks while the chunk is still loaded, `water/core/park.rs`) and the
/// bodies read.
#[inline]
pub(crate) fn in_window(world: &World, c: IVec3) -> bool {
    let (lo, hi) = window(world);
    c.cmpge(lo).all() && c.cmple(hi).all() && world.level0_resident(c)
}

/// The chunks of the level 0 window the water runs in, inclusive: those
/// at least one chunk from its faces (an empty box when the window is
/// under three chunks wide). In a world without a chunk base (nothing
/// streams: the loaded chunks are the whole world, as in tests and
/// examples) the whole window.
pub(crate) fn window(world: &World) -> (IVec3, IVec3) {
    let l = &world.levels[0];
    let ring = world.edited.has_chunk_base() as i32;
    (l.origin + ring, l.origin + l.dims.as_ivec3() - 1 - ring)
}

/// Squared distance (voxels) from the nearest of `anchors`' chunk
/// centres to chunk `c`'s box (`i64::MAX` without anchors): the order
/// shared budgets are spent in, nearest first.
pub(crate) fn distance2(anchors: &[IVec3], c: IVec3) -> i64 {
    // Per axis, chunks `d` apart: the centre is `64|d| - 32` voxels from
    // the box (none for the same chunk).
    let gap = |c: i32, a: i32| {
        let g = (64 * (i64::from(c) - i64::from(a)).abs() - 32).max(0);
        g * g
    };
    anchors
        .iter()
        .map(|a| gap(c.x, a.x) + gap(c.y, a.y) + gap(c.z, a.z))
        .min()
        .unwrap_or(i64::MAX)
}

/// Whether chunk `c` and its 26 neighbours are loaded (rules read up to
/// 3 voxels and write up to a blade's height across a chunk face): the
/// rule engine runs there ([`SimState::in_region`]).
pub(crate) fn region_loaded(world: &World, c: IVec3) -> bool {
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                if !world.level0_resident(c + IVec3::new(dx, dy, dz)) {
                    return false;
                }
            }
        }
    }
    true
}

/// The simulation's persistent state: what saves and freezes carry, plus
/// the rule registry, separate from the per-tick scratch.
#[derive(Debug)]
pub struct SimState {
    pub(crate) config: SimConfig,
    pub(crate) seed: u32,
    /// The active set, ordered by chunk key: iteration is "chunks in key
    /// order, bricks in bit order".
    pub(crate) active: BTreeMap<Key, ActiveChunk>,
    pub(crate) wheel: TimerWheel,
    pub(crate) rules: RuleRegistry,
    /// Anchor chunks (level 0; the players' cameras), sorted,
    /// deduplicated: shared budgets are spent nearest them first. They
    /// do not decide where the simulation runs (the loaded window does).
    pub(crate) anchors: Vec<IVec3>,
    /// Running per-tick hash `H_t`.
    pub(crate) hash: u64,
    /// Wrapping sum of [`Scheduled::digest`] over the entries waiting in
    /// frozen records (absolute due ticks): with the wheel's digest, the
    /// pending work wherever it is kept, so a frozen and an active chunk
    /// with the same entries hash the same.
    pub(crate) frozen_digest: u64,
    /// Chunks thawed with held command writes ([`ActiveChunk::placed`])
    /// since the last tick's prepare took them.
    pub(crate) held: Vec<Key>,
}

impl SimState {
    pub(crate) fn new(config: SimConfig, rules: RuleRegistry) -> Self {
        Self {
            seed: crate::rng::seed32(config.seed),
            config,
            active: BTreeMap::new(),
            wheel: TimerWheel::default(),
            rules,
            anchors: Vec::new(),
            hash: 0,
            frozen_digest: 0,
            held: Vec::new(),
        }
    }

    /// The configuration.
    pub fn config(&self) -> &SimConfig {
        &self.config
    }

    /// The rule registry.
    pub fn rules(&self) -> &RuleRegistry {
        &self.rules
    }

    /// Running per-tick hash `H_t` (simulation-math §15).
    pub fn hash(&self) -> u64 {
        self.hash
    }

    /// Awake bricks in the active set.
    pub fn awake_bricks(&self) -> u32 {
        self.active.values().map(|a| mask::count(&a.awake)).sum()
    }

    /// Chunks in the active set.
    pub fn active_chunks(&self) -> usize {
        self.active.len()
    }

    /// Scheduled entries waiting in the wheel.
    pub fn pending(&self) -> usize {
        self.wheel.len()
    }

    /// Whether level 0 brick `gb` is awake.
    pub fn is_awake(&self, gb: IVec3) -> bool {
        let (k, b) = brick_key(gb);
        self.active
            .get(&k)
            .is_some_and(|a| mask::get(&a.awake, b as usize))
    }

    /// Every waiting entry, in key order of (due, entry key).
    pub fn scheduled(&self) -> Vec<Scheduled> {
        let mut v: Vec<Scheduled> = self.wheel.iter().copied().collect();
        v.sort_unstable_by_key(|e| (e.due, e.key()));
        v
    }

    /// What the world's state hash folds in (`World::sim_hash`): the
    /// running hash and every pending entry, active or frozen.
    pub(crate) fn world_hash(&self) -> u64 {
        let pending = self.wheel.digest().wrapping_add(self.frozen_digest);
        lithium_core::hash::mix64(self.hash ^ pending.rotate_left(17))
    }

    /// Set the anchors (quantised to their level 0 chunk).
    pub(crate) fn set_anchors(&mut self, anchors: &[Anchor]) {
        self.anchors.clear();
        self.anchors
            .extend(anchors.iter().map(|a| world_to_chunk(a.pos.as_vec3(), 0)));
        self.anchors.sort_unstable_by_key(|c| key(*c));
        self.anchors.dedup();
    }

    /// Wake level 0 brick `gb` (thawing its chunk when it can be
    /// simulated and is not active); whether it is now awake.
    pub(crate) fn wake_brick(&mut self, world: &mut World, gb: IVec3, t: u64) -> bool {
        let (ck, b) = brick_key(gb);
        if !self.active.contains_key(&ck) {
            let c = unkey(&ck);
            if !self.in_region(world, c) {
                return false;
            }
            let r = world.edited.take_sim_record(c);
            self.thaw(c, r, t);
        }
        match self.active.get_mut(&ck) {
            Some(a) => {
                mask::set(&mut a.awake, b as usize);
                a.quiet[b as usize] = 0;
                true
            }
            None => false,
        }
    }

    /// Whether the rule engine runs in level 0 chunk `c`: it and its 26
    /// neighbours are loaded. What fire, reactions, heat and the water's
    /// rule paths test.
    pub(crate) fn in_region(&self, world: &World, c: IVec3) -> bool {
        region_loaded(world, c)
    }
}
