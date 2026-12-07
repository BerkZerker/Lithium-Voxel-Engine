//! One simulation tick (simulation.md §5-§10), one job on the
//! simulation's pool: **prepare** serially (journal, freezes and thaws, due
//! entries, the work list), **compute** in parallel (`exec.rs`, against the
//! world as it was at the start of the tick), **apply** serially in work
//! order (pull writes, then the water, then commands), then the running
//! hash.

use std::sync::Arc;
use std::time::Instant;

use glam::IVec3;
use lithium_core::brick::BrickEdit;
use lithium_core::consts::brick_index_v;
use lithium_core::destruct::SettleCommand;
use lithium_core::journal::{BrickChange, ChangeSource};
use lithium_core::work::Priority;
use lithium_core::{CommandKind, World};
use rayon::prelude::*;

use crate::Simulation;
use crate::exec::{AWAKE, BrickOut, Ctx, Placed, Work, may_hold, run_brick, with_hood};
use crate::mask;
use crate::prepare::{Touch, build_work, collect_touches, packed_brick, record_touches, take_held};
use crate::rule::Activity;
use crate::state::{
    BrickKey, CLASSES_UNKNOWN, Key, SimState, brick_key, brick_of, key, region_loaded, unkey,
};
use crate::wheel::Scheduled;

/// Bricks per parallel job (32-64).
pub const GRAIN: usize = 48;

/// Per-tick buffers, kept between ticks so a tick allocates nothing once
/// they have grown.
#[derive(Default)]
pub(crate) struct Scratch {
    pub(crate) journal: Vec<BrickChange>,
    pub(crate) touches: Vec<Touch>,
    pub(crate) due_order: Vec<(u128, u64)>,
    pub(crate) due_sorted: Vec<Scheduled>,
    pub(crate) raw: Vec<Touch>,
    /// Where each brick's touch sits in `raw` (lookups only).
    pub(crate) raw_index: crate::prepare::TouchIndex,
    pub(crate) order: Vec<(BrickKey, u32)>,
    pub(crate) placed: Vec<Placed>,
    pub(crate) due: Vec<Scheduled>,
    pub(crate) work: Vec<Work>,
    pub(crate) outs: Vec<BrickOut>,
    pub(crate) writes: Vec<(BrickKey, u32, IVec3, u8)>,
    /// The writes' runs per brick (`writes` ranges) and their bricks,
    /// read and written before they are stored.
    pub(crate) write_runs: Vec<(u32, u32)>,
    pub(crate) brick_writes: Vec<BrickWrite>,
    pub(crate) changed: Vec<IVec3>,
    pub(crate) commands: Vec<(Key, u16, u32, u32)>,
    pub(crate) settle: Vec<IVec3>,
    pub(crate) keys: Vec<Key>,
    pub(crate) frozen: Vec<IVec3>,
    pub(crate) booked: Vec<(crate::state::Key, u32, u8)>,
    /// Storage bricks whose rule writes took support from near pieces
    /// (the tick's load checks, `crate::load`).
    pub(crate) load: Vec<IVec3>,
    /// Storage bricks whose writes took wood away (the tick's queued
    /// foliage checks, `crate::foliage`).
    pub(crate) foliage: Vec<IVec3>,
    /// Whether this world's foliage detaches (read once per tick).
    pub(crate) foliage_on: bool,
}

impl Simulation {
    /// Run the tick of the world's current clock step (see the module
    /// docs). The caller makes sure the step starts a tick.
    pub(crate) fn run_tick(&mut self, world: &mut World) {
        self.saved_at = None;
        // The whole tick on the pool's front tier, so its parallel stages
        // (the rules' bricks, the water's) start without waiting for a pool
        // thread to wake each: inline when the world's steps run there
        // already (the session's flight). The water step in flight is
        // joined first; a step no worker started yet runs here
        // (`work::Task::wait`), so a one-thread pool cannot deadlock.
        self.water.join_step();
        let work = Arc::clone(&self.work);
        work.install(Priority::Rules, || self.tick_on_pool(world));
    }

    /// [`Simulation::run_tick`], on the pool.
    fn tick_on_pool(&mut self, world: &mut World) {
        let t = world.clock.step / self.state.config.steps_per_tick().max(1);
        let start = Instant::now();
        self.stats = crate::SimStats {
            tick: t,
            ..Default::default()
        };
        self.prepare(world, t);
        let prepared = Instant::now();
        self.compute(world, t);
        let computed = Instant::now();
        self.apply(world, t);
        let applied = Instant::now();
        self.finish_hash(world, t);
        let done = Instant::now();
        let s = &mut self.stats;
        s.prepare_ms = (prepared - start).as_secs_f32() * 1000.0;
        s.compute_ms = (computed - prepared).as_secs_f32() * 1000.0;
        s.apply_ms = (applied - computed).as_secs_f32() * 1000.0;
        s.hash_ms = (done - applied).as_secs_f32() * 1000.0;
        s.awake_bricks = self.state.awake_bricks();
        s.active_chunks = self.state.active.len() as u32;
        s.pending = self.state.wheel.len() as u32;
    }

    fn prepare(&mut self, world: &mut World, t: u64) {
        let sc = &mut self.scratch;
        let st = &mut self.state;
        if st.wheel.is_empty() && st.wheel.next_tick() != t {
            // A new simulation on an old world, or a load: the wheel's
            // horizon starts now.
            st.wheel.reset(t);
        }
        world.changes.take_into(&mut sc.journal);
        // The touches and the heat field's tick (sources where the journal
        // wrote, the due hot bricks' step, the bricks a hot row could act
        // in) read only the journal and the world, whose residency the
        // freezing below does not change: side by side (a fire's 1 and 1.5
        // ms). The heat's wakes come after.
        let journal = std::mem::take(&mut sc.journal);
        let place = !st.rules.place_set.is_empty();
        match self.heat.as_mut() {
            Some(h) => {
                let (world, st) = (&*world, &*st);
                rayon::join(
                    || collect_touches(sc, &journal, place),
                    || h.tick(world, st, &journal, t),
                );
            }
            None => collect_touches(sc, &journal, place),
        }
        sc.journal = journal;

        // The loaded window: chunks whose neighbourhood unloaded freeze,
        // frozen chunks whose neighbourhood is loaded again thaw.
        sc.keys.clear();
        sc.keys.extend(
            st.active
                .keys()
                .filter(|k| !st.in_region(world, unkey(k)))
                .copied(),
        );
        self.stats.frozen = st.freeze(world, t, &sc.keys);
        sc.frozen.clear();
        sc.frozen.extend(world.edited.frozen());
        for &c in &sc.frozen {
            if !st.in_region(world, c) {
                continue;
            }
            let r = world.edited.take_sim_record(c);
            st.thaw(c, r, t);
            self.stats.thawed += 1;
        }

        // Touches: wake and mark; chunks that cannot simulate keep them in
        // their frozen record. A chunk a command wrote thaws for this
        // tick (its on-place rules run) even where its neighbours are not
        // all loaded.
        let mut i = 0;
        while i < sc.touches.len() {
            let ck = sc.touches[i].key.0;
            let end = i + sc.touches[i..].partition_point(|x| x.key.0 == ck);
            let c = unkey(&ck);
            if !st.active.contains_key(&ck) {
                let commanded = sc.placed.binary_search_by_key(&ck, |p| p.key.0).is_ok();
                if st.in_region(world, c) || (commanded && region_loaded(world, c)) {
                    let r = world.edited.take_sim_record(c);
                    st.thaw(c, r, t);
                    self.stats.thawed += 1;
                } else {
                    let lo = sc.placed.partition_point(|p| p.key.0 < ck);
                    let hi = sc.placed.partition_point(|p| p.key.0 <= ck);
                    record_touches(world, c, t, &sc.touches[i..end], &sc.placed[lo..hi]);
                    i = end;
                    continue;
                }
            }
            let Some(a) = st.active.get_mut(&ck) else {
                i = end;
                continue;
            };
            for tch in &sc.touches[i..end] {
                let b = tch.key.1 as usize;
                mask::set(&mut a.awake, b);
                a.quiet[b] = 0;
                if tch.changed {
                    a.tickable[b] = CLASSES_UNKNOWN;
                }
                let d = a.disturbed.entry(tch.key.1).or_insert(mask::EMPTY);
                *d = mask::or(d, &tch.disturbed);
            }
            i = end;
        }

        // The bricks the heat's tick woke, for this tick's work list.
        if let Some(h) = self.heat.as_ref() {
            for &gb in h.wakes() {
                st.wake_brick(world, gb, t);
            }
        }
        take_held(st, sc, t * st.config.steps_per_tick());

        // Due entries, grouped by brick in key order, each brick's in entry
        // key order ([`Scheduled::key`]; within a brick, voxel order is the
        // order of its local index's z, y, x): one sort of packed keys (two
        // sorts of a fire's 92, 000 entries took 7 ms), on the pool (the
        // keys are unique, so any sort gives one order).
        st.wheel.drain(t, &mut sc.due);
        sc.due_order.clear();
        sc.due_order.extend(sc.due.iter().enumerate().map(|(i, e)| {
            let l = e.voxel & 7;
            let local = (l.z << 6 | l.y << 3 | l.x) as u128;
            let prio = (e.prio as u8 ^ 0x80) as u128;
            let rest = (e.rule.0 as u64) << 48 | (e.payload as u64) << 32 | i as u64;
            (packed_brick(e.voxel >> 3) << 17 | prio << 9 | local, rest)
        }));
        sc.due_order.par_sort_unstable();
        sc.due_sorted.clear();
        sc.due_sorted
            .extend(sc.due_order.iter().map(|&(_, r)| sc.due[r as u32 as usize]));
        std::mem::swap(&mut sc.due, &mut sc.due_sorted);
        for run in sc.due.chunk_by(|a, b| a.chunk() == b.chunk()) {
            if let Some(a) = st.active.get_mut(&key(run[0].chunk())) {
                a.pending = a.pending.saturating_sub(run.len() as u32);
            }
        }
        self.stats.entries_run = sc.due.len() as u32;
        build_work(st, sc);
        self.stats.work = sc.work.len() as u32;
    }

    fn compute(&mut self, world: &World, t: u64) {
        let sc = &mut self.scratch;
        let n = sc.work.len();
        if sc.outs.len() < n {
            sc.outs.resize_with(n, BrickOut::default);
        }
        let st = &self.state;
        let ctx = Ctx {
            world,
            rules: &st.rules,
            seed: st.seed,
            tick: t,
            steps_per_tick: st.config.steps_per_tick(),
            draws: st.config.random_draws as u32,
            due: &sc.due,
            placed: &sc.placed,
            heat: self
                .heat
                .as_ref()
                .map(|field| crate::heat::HeatRead { field }),
            water: &self.water,
        };
        let outs = &mut sc.outs[..n];
        let work = &sc.work[..];
        self.pool.install(|| {
            outs.par_chunks_mut(GRAIN)
                .zip(work.par_chunks(GRAIN))
                .for_each(|(o, w)| {
                    with_hood(|hood| {
                        for (o, w) in o.iter_mut().zip(w) {
                            run_brick(&ctx, w, o, hood);
                        }
                    })
                })
        });
    }

    fn apply(&mut self, world: &mut World, t: u64) {
        let n = self.scratch.work.len();
        let prev = world.changes.set_source(ChangeSource::Simulation);
        world.clear_fixture_marks();

        // 1. Pull writes, grouped by brick, in work order within a brick
        // (a later write to a voxel wins).
        let sc = &mut self.scratch;
        sc.writes.clear();
        let mut seq = 0u32;
        for o in &sc.outs[..n] {
            for &(v, m) in &o.sink.writes {
                sc.writes.push((brick_key(v >> 3), seq, v, m));
                seq += 1;
            }
        }
        self.stats.writes = sc.writes.len() as u32;
        sc.writes.sort_unstable_by_key(|w| (w.0, w.1));
        // Water a rule removes or creates goes to the water's ledger
        // (reactions freezing and melting; heat.md §6): the last write
        // of each voxel against what it held.
        if self.water.is_enabled() && !sc.writes.is_empty() {
            // Only a voxel that held the liquid or took it books anything:
            // without a write of the liquid, the writes to bricks that
            // cannot hold it are skipped (a burning field's 90, 000 writes
            // a tick, none of them water).
            let liquid = self.water.liquid();
            let makes = sc.writes.iter().any(|w| w.3 == liquid);
            sc.booked.clear();
            for run in sc.writes.chunk_by(|a, b| a.0 == b.0) {
                if makes || may_hold(world, run[0].2 >> 3, |m| m == liquid) {
                    sc.booked.extend(run.iter().map(|w| (key(w.2), w.1, w.3)));
                }
            }
            sc.booked.sort_unstable();
            for run in sc.booked.chunk_by(|a, b| a.0 == b.0) {
                let &(k, _, new) = run.last().expect("chunk_by runs are not empty");
                let v = unkey(&k);
                self.water.book_rule_write(world.level0_voxel(v), new, v);
            }
        }
        sc.foliage_on = world.foliage_detaches();
        write_bricks(world, sc);

        // 2. The water automaton (its own colour phases per step).
        let spt = self.state.config.steps_per_tick();
        let sc = &mut self.scratch;
        let water_start = Instant::now();
        self.water.tick(
            world,
            &mut self.state,
            &sc.journal,
            &self.pool,
            t,
            spt,
            &mut sc.changed,
        );
        self.stats.water_ms = water_start.elapsed().as_secs_f32() * 1000.0;

        // Falling foliage: on a round's tick the checks queued since the
        // last, then the jobs' shares, batched with the rest before
        // propagation.
        let every = self.state.config.foliage_check_every.max(1) as u64;
        let budget = lithium_core::foliage::FoliageBudget {
            checks: t.is_multiple_of(every),
            search: self.state.config.foliage_search,
            writes: self.state.config.foliage_writes,
        };
        self.foliage_stats = world.step_foliage(budget, &mut sc.changed);
        self.stats.writes += self.foliage_stats.fell;

        // Wear fading (`lithium_core::destruct::wear`): the worn voxels
        // due by this tick's step lose a stage (no voxel writes).
        world.step_wear(world.clock.step);

        self.stats.changed_bricks = sc.changed.len() as u32;
        if !sc.changed.is_empty()
            && let Err(e) = world.propagate_changed_in(&mut sc.changed)
        {
            log::warn!("sim: propagation failed: {e}");
        }

        // 3. Schedules and wakes, in work order.
        let st = &mut self.state;
        for o in &sc.outs[..n] {
            for run in o.sink.schedules.chunk_by(|a, b| a.chunk() == b.chunk()) {
                st.schedule_run(world, t, run);
            }
        }

        // 4. Serial commands in (origin voxel, rule) order, then the load
        //    checks, fixtures and presentation (the world's), beside 5. the
        //    sleep bookkeeping and the tickable index (the state's: neither
        //    reads what the other writes).
        let never_sleep = st.config.never_sleep;
        rayon::join(
            || {
                // (The tick is the same for all the commands.)
                sc.commands.clear();
                for (oi, o) in sc.outs[..n].iter().enumerate() {
                    for (ci, (v, rule, _)) in o.sink.commands.iter().enumerate() {
                        sc.commands.push((key(*v), rule.0, oi as u32, ci as u32));
                    }
                }
                sc.commands.sort_unstable();
                sc.settle.clear();
                for &(_, _, oi, ci) in &sc.commands {
                    let kind = &sc.outs[oi as usize].sink.commands[ci as usize].2;
                    // The tick's settles run once, merged, after the rest.
                    if let CommandKind::Settle(s) = kind {
                        sc.settle.extend_from_slice(&s.seeds);
                        continue;
                    }
                    match world.apply_consequence(kind) {
                        Ok(_) => self.stats.commands += 1,
                        Err(e) => log::debug!("sim: consequence {kind:?} refused: {e}"),
                    }
                }
                if !sc.settle.is_empty() {
                    let kind = CommandKind::Settle(SettleCommand::new(sc.settle.drain(..)));
                    match world.apply_consequence(&kind) {
                        Ok(_) => self.stats.commands += 1,
                        Err(e) => log::debug!("sim: settle refused: {e}"),
                    }
                }
                // Pieces the rules took support from: their load, after the
                // settle, as an edit's.
                self.stats.commands += crate::load::issue_checks(world, &mut sc.load);
                // Leaves the rules took the wood from: checked next tick.
                world.queue_foliage_checks(&mut sc.foliage);
                // Fixtures (torches) the tick's writes took the support from.
                for pop in world.fixture_pops() {
                    match world.apply_consequence(&CommandKind::Edit(pop)) {
                        Ok(_) => self.stats.commands += 1,
                        Err(e) => log::debug!("sim: fixture removal refused: {e}"),
                    }
                }
                world.changes.set_source(prev);

                // Reactions' presentation (steam): the observer's particle
                // sources, never saved or hashed.
                for o in &sc.outs[..n] {
                    for &(v, e) in &o.sink.emits {
                        let kind = match e {
                            crate::rules::reactions::Emit::Steam => {
                                lithium_core::observe::PUFF_STEAM
                            }
                        };
                        world.observe.record_puff(lithium_core::observe::Puff {
                            position: (v.as_vec3() + 0.5)
                                / lithium_core::consts::VOXELS_PER_METER as f32,
                            kind,
                            step: world.clock.step,
                        });
                    }
                }
            },
            || sleep_bookkeeping(st, &sc.work[..n], &sc.outs[..n], never_sleep),
        );
        st.active.retain(|_, a| !a.is_idle());
    }

    /// `H_t = FNV(H_{t-1}, t, awake bricks, entries run, the voxels this
    /// tick wrote in application order)`, and the world's copy with the
    /// active set and wheel digest folded in (simulation-math §15).
    fn finish_hash(&mut self, world: &mut World, t: u64) {
        let st = &mut self.state;
        let mut h = lithium_core::hash::StableHasher::new();
        h.write_u64(st.hash);
        h.write_u64(t);
        h.write_u32(st.awake_bricks());
        h.write_u32(self.stats.entries_run);
        for e in world.changes.entries() {
            let gb = e.brick;
            h.write_u32(gb.x as u32);
            h.write_u32(gb.y as u32);
            h.write_u32(gb.z as u32);
            let voxels = crate::exec::Voxels::of(world, gb);
            for i in mask::iter(&e.changed) {
                h.write_u32(((i as u32) << 8) | voxels.get(i) as u32);
            }
        }
        st.hash = h.finish();
        world.sim_hash = self.world_hash();
        // The fast water's step of the span that follows runs on the pool
        // while the frames go on; the next tick joins it.
        self.water.launch_step(&self.work);
    }
}

/// The sleep bookkeeping and the tickable index of the tick's `work` and
/// its `outs`: quiet counts, probes that put bricks to sleep, the rules'
/// wakes.
fn sleep_bookkeeping(st: &mut SimState, work: &[Work], outs: &[BrickOut], never_sleep: bool) {
    // A chunk's lookup per run of its bricks (work is in key order, a
    // rule's wakes mostly near its brick: a fire's 7, 700 work items and
    // their wakes took 1.3 ms by one lookup each).
    let mut i = 0;
    while i < work.len() {
        let ck = work[i].key.0;
        let end = i + work[i..].partition_point(|w| w.key.0 == ck);
        if let Some(a) = st.active.get_mut(&ck) {
            for (w, o) in work[i..end].iter().zip(&outs[i..end]) {
                let b = w.key.1 as usize;
                a.tickable[b] = o.tickable;
                let busy = o.activity == Activity::Active || !o.sink.is_empty();
                if busy {
                    a.quiet[b] = 0;
                } else if w.flags & AWAKE != 0 {
                    a.quiet[b] = a.quiet[b].saturating_add(1);
                }
                if o.idle_probe && !never_sleep {
                    mask::clear(&mut a.awake, b);
                    a.quiet[b] = 0;
                }
            }
        }
        i = end;
    }
    let mut at = None;
    for o in outs {
        for &gb in &o.sink.wakes {
            let (ck, b) = brick_key(gb);
            if at.as_ref().is_none_or(|(k, _)| *k != ck) {
                at = Some((ck, st.active.get_mut(&ck)));
            }
            if let Some((_, Some(a))) = &mut at {
                mask::set(&mut a.awake, b as usize);
                a.quiet[b as usize] = 0;
            }
        }
    }
}

/// A brick a tick writes: where, the rewrite if it changes and is loaded
/// (with the new materials, which the pool keeps for the readers that
/// filter by them: a brick the simulation wrote had none, so the fixture
/// and water checks read its voxels), and whether it takes support
/// (`crate::load`) or wood (`crate::foliage`) away.
#[derive(Debug, Clone)]
pub(crate) struct BrickWrite {
    gb: IVec3,
    edit: Option<BrickEdit>,
    support: bool,
    wood: bool,
}

/// Write the tick's `writes` (sorted by brick key, then order) brick by
/// brick, each brick once; push the bricks that changed, and note the
/// bricks whose writes take support (`load`) or wood (`foliage`, when it
/// detaches) away. The bricks are read, noted, written and diffed in
/// parallel (a fire's 3, 600 a tick took 3 ms on one thread), then stored
/// in key order.
pub(crate) fn write_bricks(world: &mut World, sc: &mut Scratch) {
    let (writes, groups) = (&sc.writes, &mut sc.write_runs);
    // Each brick's run of writes, then the runs in parallel straight into
    // their slots.
    groups.clear();
    let mut start = 0;
    for run in writes.chunk_by(|a, b| a.0 == b.0) {
        groups.push((start, start + run.len() as u32));
        start += run.len() as u32;
    }
    {
        let world = &*world;
        let support = !world.structure_layer.is_empty();
        let wood = sc.foliage_on;
        groups
            .par_iter()
            .map(|&(a, b)| {
                let group = &writes[a as usize..b as usize];
                let gb = brick_of(&group[0].0);
                let chunk = gb >> 3;
                let mut w = BrickWrite {
                    gb,
                    edit: None,
                    support: support && crate::load::takes_support(world, gb, group),
                    wood: wood && crate::foliage::takes_wood(world, group),
                };
                // A rule's write into a chunk that is not loaded is
                // dropped (the rules run only where every neighbour is
                // loaded).
                if world.level0_resident(chunk) {
                    let bi = brick_index_v((gb & 7).as_uvec3());
                    let old = world.expand_brick(world.brick_ref(0, chunk, bi));
                    let mut new = old;
                    for &(_, _, v, m) in group {
                        new.set_index(brick_index_v((v & 7).as_uvec3()), m);
                    }
                    w.edit = BrickEdit::of(old, new);
                }
                w
            })
            .collect_into_vec(&mut sc.brick_writes);
    }
    sc.changed.clear();
    sc.load.clear();
    sc.foliage.clear();
    for w in &sc.brick_writes {
        if w.support {
            sc.load.push(w.gb);
        }
        if w.wood {
            sc.foliage.push(w.gb);
        }
        let Some(edit) = &w.edit else {
            continue;
        };
        let (chunk, bi) = (w.gb >> 3, brick_index_v((w.gb & 7).as_uvec3()));
        match world.store_edited_brick(0, chunk, bi, edit) {
            Ok(()) => sc.changed.push(w.gb),
            Err(e) => log::warn!("sim: writing brick {}: {e}", w.gb),
        }
    }
}
