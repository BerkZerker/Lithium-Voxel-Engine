//! The compute phase: one work item per brick, run on the simulation's
//! thread pool against the world as it was at the start of the tick.
//! Every rule writes into its brick's [`ChangeSink`]; nothing touches the
//! world until the serial apply phase (`tick.rs`).

use std::cell::RefCell;

use glam::IVec3;
use lithium_core::World;
use lithium_core::refs::BrickRefKind;

use crate::mask::{self, Mask};
use crate::rng::{SimRng, draw_index, phase, rule_salt};
use crate::rule::{Activity, Cause, ChangeSink, MaterialSet, RuleMode, RuleRegistry};
use crate::state::{BrickKey, CLASSES_UNKNOWN, HAS_PERIODIC, HAS_RANDOM};
use crate::view::{Hood, SimView, brick_ref};
use crate::wheel::Scheduled;

/// Salt of a budgeted periodic rule's share (`RuleMode::Periodic`'s
/// `budget`): mixed into the rule's own salt.
const BUDGET_SALT: u32 = 0x7A3D_91C5;

/// Run random and periodic rules (the brick is awake).
pub(crate) const AWAKE: u8 = 1;
/// The brick was quiet long enough: probe whether any rule still has
/// work here before it sleeps.
pub(crate) const PROBE: u8 = 2;

/// One brick's work this tick.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Work {
    /// Global level 0 brick.
    pub(crate) brick: IVec3,
    /// Its ordered key.
    pub(crate) key: BrickKey,
    /// [`AWAKE`], [`PROBE`].
    pub(crate) flags: u8,
    /// Tickable classes (`HAS_*`, or `CLASSES_UNKNOWN`).
    pub(crate) tickable: u8,
    /// The brick's disturbed voxels.
    pub(crate) disturbed: Mask,
    /// Voxels a face neighbour of which changed since the last tick.
    pub(crate) neighbour_changed: Mask,
    /// Due entries of this brick: `due[start..end]`.
    pub(crate) due: (u32, u32),
    /// Command writes of this brick: `placed[start..end]`.
    pub(crate) placed: (u32, u32),
}

/// Voxels a command (not the simulation) wrote in one brick, and the
/// clock step of the write (on-place rules).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placed {
    pub(crate) key: BrickKey,
    /// Journal order.
    pub(crate) seq: u32,
    pub(crate) changed: Mask,
    pub(crate) step: u64,
}

/// What one brick's work produced.
#[derive(Debug, Default)]
pub(crate) struct BrickOut {
    pub(crate) sink: ChangeSink,
    pub(crate) activity: Activity,
    pub(crate) entries: u32,
    /// The probe found nothing to do: the brick may sleep.
    pub(crate) idle_probe: bool,
    /// The brick's tickable classes as computed this tick.
    pub(crate) tickable: u8,
}

/// Read-only inputs shared by every work item of a tick.
pub(crate) struct Ctx<'a> {
    pub(crate) world: &'a World,
    pub(crate) rules: &'a RuleRegistry,
    pub(crate) seed: u32,
    pub(crate) tick: u64,
    pub(crate) steps_per_tick: u64,
    pub(crate) draws: u32,
    pub(crate) due: &'a [Scheduled],
    pub(crate) placed: &'a [Placed],
    pub(crate) heat: Option<crate::heat::HeatRead<'a>>,
    pub(crate) water: &'a crate::water::WaterSim,
}

thread_local! {
    /// One neighbourhood copy per worker thread, reused across ticks.
    static HOOD: RefCell<Hood> = RefCell::new(Hood::default());
}

/// Run `f` with this thread's scratch neighbourhood.
pub(crate) fn with_hood<R>(f: impl FnOnce(&mut Hood) -> R) -> R {
    HOOD.with(|h| f(&mut h.borrow_mut()))
}

/// The tickable classes of a brick's voxels.
pub(crate) fn classes(voxels: &Voxels, rules: &RuleRegistry) -> u8 {
    let mut c = 0;
    if voxels.any_in(&rules.random_set) {
        c |= HAS_RANDOM;
    }
    if voxels.any_in(&rules.periodic_set) {
        c |= HAS_PERIODIC;
    }
    c
}

/// The centre brick's voxels.
pub(crate) enum Voxels<'a> {
    Empty,
    Uniform(u8),
    Mixed(&'a [u8; 512]),
}

impl<'a> Voxels<'a> {
    /// The voxels of level 0 brick `gb`.
    pub(crate) fn of(world: &'a World, gb: IVec3) -> Self {
        match brick_ref(world, gb) {
            BrickRefKind::Empty => Voxels::Empty,
            BrickRefKind::Uniform(m) => Voxels::Uniform(m),
            BrickRefKind::Pool(i) => Voxels::Mixed(&world.brick_data(i).voxels),
        }
    }

    #[inline]
    pub(crate) fn get(&self, i: usize) -> u8 {
        match self {
            Voxels::Empty => 0,
            Voxels::Uniform(m) => *m,
            Voxels::Mixed(v) => v[i],
        }
    }

    /// Cells whose material is in `set`.
    pub(crate) fn mask_of(&self, set: &MaterialSet) -> Mask {
        match self {
            Voxels::Empty => mask::EMPTY,
            Voxels::Uniform(m) => {
                if set.contains(*m) {
                    mask::FULL
                } else {
                    mask::EMPTY
                }
            }
            Voxels::Mixed(v) => std::array::from_fn(|z| {
                let mut w = 0u64;
                for (b, &m) in v[z * 64..z * 64 + 64].iter().enumerate() {
                    w |= (set.contains(m) as u64) << b;
                }
                w
            }),
        }
    }

    /// Whether any voxel's material is in `set`.
    pub(crate) fn any_in(&self, set: &MaterialSet) -> bool {
        match self {
            Voxels::Empty => false,
            Voxels::Uniform(m) => set.contains(*m),
            Voxels::Mixed(v) => v.iter().any(|&m| set.contains(m)),
        }
    }
}

/// Whether level 0 brick `gb` may hold a material `pick` takes: from the
/// pool's material summary when it is known, else the voxels.
pub(crate) fn may_hold(world: &World, gb: IVec3, pick: impl Fn(u8) -> bool) -> bool {
    match brick_ref(world, gb) {
        BrickRefKind::Empty => pick(0),
        BrickRefKind::Uniform(m) => pick(m),
        BrickRefKind::Pool(i) => match world.bricks.materials()[i as usize].ids() {
            Some(ids) => ids.iter().any(|&m| pick(m)),
            None => world.brick_data(i).voxels.iter().any(|&m| pick(m)),
        },
    }
}

/// Global voxel of cell `i` of brick `b`.
#[inline]
fn voxel(b: IVec3, i: usize) -> IVec3 {
    b * 8 + mask::coord(i).as_ivec3()
}

/// Run brick `w`'s work into `out`; `hood` is this worker's scratch.
pub(crate) fn run_brick(ctx: &Ctx, w: &Work, out: &mut BrickOut, hood: &mut Hood) {
    out.sink.clear();
    out.sink.tick = ctx.tick;
    out.activity = Activity::Idle;
    out.entries = 0;
    out.idle_probe = false;
    let world = ctx.world;
    let voxels = Voxels::of(world, w.brick);
    let rules = ctx.rules;
    let tick = ctx.tick;
    out.tickable = if w.tickable & CLASSES_UNKNOWN != 0 {
        classes(&voxels, rules)
    } else {
        w.tickable
    };
    let awake = w.flags & AWAKE != 0;
    let probe = w.flags & PROBE != 0;
    let gate_view = SimView {
        world,
        tick,
        seed: ctx.seed,
        hood: None,
        brick: w.brick,
        disturbed: w.disturbed,
        heat: ctx.heat,
        near: std::cell::OnceCell::new(),
        water: Some(ctx.water),
    };
    let periodic_present = !rules.periodic.is_empty() && out.tickable & HAS_PERIODIC != 0;
    // Whether periodic rule `e` could act in this brick: it holds one of
    // the materials the rule may act on here.
    let live =
        |e: &crate::rule::Entry| voxels.any_in(&e.rule.brick_triggers(&gate_view, e.triggers));
    // A periodic rule runs here this tick (its stagger hits).
    let periodic_due = awake
        && periodic_present
        && rules.periodic.iter().any(|&ri| {
            let e = rules.entry(ri as usize);
            let RuleMode::Periodic { every, .. } = e.mode else {
                return false;
            };
            let salt = rule_salt(e.rule.id());
            (tick + phase(ctx.seed, salt, w.brick, every)).is_multiple_of(every as u64) && live(e)
        });
    let periodic_here = periodic_due
        || (probe
            && periodic_present
            && rules
                .periodic
                .iter()
                .any(|&ri| live(rules.entry(ri as usize))));
    let random_here = out.tickable & HAS_RANDOM != 0;
    // The padded neighbourhood is copied once, if a periodic rule runs or
    // the sleep probe needs it.
    if periodic_here {
        hood.build(world, w.brick);
    }
    let hood: &Hood = hood;
    let view = SimView {
        world,
        tick,
        seed: ctx.seed,
        hood: periodic_here.then_some(hood),
        brick: w.brick,
        disturbed: w.disturbed,
        heat: ctx.heat,
        // The sources the gate found (heat-math §4), not searched again.
        near: gate_view.near.clone(),
        water: Some(ctx.water),
    };
    let mut activity = Activity::Idle;

    // Scheduled entries due now, in key order.
    for e in &ctx.due[w.due.0 as usize..w.due.1 as usize] {
        let Some(ri) = rules.index_of(e.rule) else {
            continue;
        };
        let rule = &rules.entry(ri).rule;
        out.sink.rule = e.rule;
        let rng = SimRng::new(ctx.seed, rule_salt(e.rule), e.voxel, tick);
        let cause = Cause::Scheduled { payload: e.payload };
        activity = activity.or(rule.tick(&view, e.voxel, cause, rng, &mut out.sink));
        out.entries += 1;
    }

    // On-place rules: each voxel a command wrote, once, with the step of
    // its last write.
    let placed = &ctx.placed[w.placed.0 as usize..w.placed.1 as usize];
    let mut seen = mask::EMPTY;
    for p in placed.iter().rev() {
        let fresh: Mask = std::array::from_fn(|z| p.changed[z] & !seen[z]);
        seen = mask::or(&seen, &p.changed);
        let write_tick = p.step / ctx.steps_per_tick.max(1);
        for i in mask::iter(&fresh) {
            let m = voxels.get(i);
            for &ri in &rules.on_place[m as usize] {
                let e = rules.entry(ri as usize);
                let id = e.rule.id();
                let v = voxel(w.brick, i);
                let rng = SimRng::new(ctx.seed, rule_salt(id), v, write_tick);
                out.sink.rule = id;
                let cause = Cause::Placed { tick: write_tick };
                activity = activity.or(e.rule.tick(&view, v, cause, rng, &mut out.sink));
            }
        }
    }

    // On-neighbour-change rules: schedule a check after the rule's delay.
    if mask::any(&w.neighbour_changed) && !rules.neighbour_set.is_empty() {
        let cand = mask::and(&w.neighbour_changed, &voxels.mask_of(&rules.neighbour_set));
        for i in mask::iter(&cand) {
            let m = voxels.get(i);
            for &ri in &rules.on_neighbour[m as usize] {
                let e = rules.entry(ri as usize);
                let RuleMode::OnNeighbourChange { delay } = e.mode else {
                    continue;
                };
                let id = e.rule.id();
                out.sink.rule = id;
                let v = voxel(w.brick, i);
                out.sink
                    .schedule_at(v, id, tick + delay.max(1) as u64, 0, m as u16);
                activity = Activity::Active;
            }
        }
    }

    if awake && random_here {
        // Draws with replacement; a voxel drawn twice runs once, so the
        // per-tick probability of a run is exactly 1 - (1 - 1/512)^k.
        let mut drawn = [usize::MAX; 16];
        for j in 0..ctx.draws.min(16) {
            let i = draw_index(ctx.seed, w.brick, tick, j);
            if drawn[..j as usize].contains(&i) {
                continue;
            }
            drawn[j as usize] = i;
            let m = voxels.get(i);
            for &ri in &rules.random[m as usize] {
                let e = rules.entry(ri as usize);
                let RuleMode::Random { threshold } = e.mode else {
                    continue;
                };
                let id = e.rule.id();
                let v = voxel(w.brick, i);
                let rng = SimRng::new(ctx.seed, rule_salt(id), v, tick);
                if rng.passes(0, threshold) {
                    out.sink.rule = id;
                    activity =
                        activity.or(e.rule.tick(&view, v, Cause::Random, rng, &mut out.sink));
                }
            }
        }
    }

    if periodic_due {
        // Rules sharing a neighbour filter share its mask.
        let mut near_cache: Option<(MaterialSet, u8, Mask)> = None;
        for &ri in &rules.periodic {
            let e = rules.entry(ri as usize);
            let RuleMode::Periodic {
                every,
                near,
                reach,
                budget,
            } = e.mode
            else {
                continue;
            };
            let id = e.rule.id();
            let salt = rule_salt(id);
            if !(tick + phase(ctx.seed, salt, w.brick, every)).is_multiple_of(every as u64) {
                continue;
            }
            let triggers = voxels.mask_of(&e.rule.brick_triggers(&view, e.triggers));
            if !mask::any(&triggers) {
                continue;
            }
            let near_mask = match &near_cache {
                Some((n, r, m)) if *n == near && *r == reach => *m,
                _ => {
                    let m = hood.near_mask(&near, reach as i32);
                    near_cache = Some((near, reach, m));
                    m
                }
            };
            let cand = mask::and(&triggers, &near_mask);
            out.sink.rule = id;
            let count = mask::count(&cand);
            if budget == 0 || count <= budget as u32 {
                let cause = Cause::Periodic {
                    weight_q16: 1 << 16,
                };
                for i in mask::iter(&cand) {
                    let v = voxel(w.brick, i);
                    let rng = SimRng::new(ctx.seed, salt, v, tick);
                    activity = activity.or(e.rule.tick(&view, v, cause, rng, &mut out.sink));
                }
                continue;
            }
            // The random tick: `budget` of the candidates, evenly spaced
            // in mask order from a start drawn from (brick, tick), so
            // each candidate runs with odds budget / count.
            let mut list = [0u16; 512];
            for (n, i) in mask::iter(&cand).enumerate() {
                list[n] = i as u16;
            }
            let start = SimRng::new(ctx.seed, salt ^ BUDGET_SALT, w.brick, tick).draw(0) % count;
            let b = budget as u32;
            let cause = Cause::Periodic {
                weight_q16: ((count as u64) << 16).div_ceil(b as u64) as u32,
            };
            for j in 0..b {
                let i = list[((start + j * count / b) % count) as usize] as usize;
                let v = voxel(w.brick, i);
                let rng = SimRng::new(ctx.seed, salt, v, tick);
                activity = activity.or(e.rule.tick(&view, v, cause, rng, &mut out.sink));
            }
        }
    }

    // Before sleeping: would any rule act here with every draw passing?
    if probe && activity == Activity::Idle && out.sink.is_empty() {
        let busy = probe_busy(&view, &voxels, rules, w, periodic_here, hood, &mut out.sink);
        // The probe's outputs are never applied.
        out.sink.clear();
        if busy {
            activity = Activity::Active;
        } else {
            out.idle_probe = true;
        }
    }
    out.activity = activity;
    // Each brick woken once (waking is the same whatever the order; a
    // fire's bricks woke 75, 000 a tick, 10 times as many as there were,
    // for the apply phase's one thread).
    if out.sink.wakes.len() > 1 {
        out.sink.wakes.sort_unstable_by_key(|b| (b.z, b.y, b.x));
        out.sink.wakes.dedup();
    }
}

/// Whether a random or periodic rule would act in the brick if every
/// draw passed (the sleep probe).
fn probe_busy(
    view: &SimView,
    voxels: &Voxels,
    rules: &RuleRegistry,
    w: &Work,
    periodic_here: bool,
    hood: &Hood,
    sink: &mut ChangeSink,
) -> bool {
    if voxels.any_in(&rules.random_set) {
        for i in 0..512 {
            let m = voxels.get(i);
            for &ri in &rules.random[m as usize] {
                let e = rules.entry(ri as usize);
                sink.rule = e.rule.id();
                let v = voxel(w.brick, i);
                let a = e.rule.tick(view, v, Cause::Probe, SimRng::ZERO, sink);
                if a == Activity::Active || !sink.is_empty() {
                    return true;
                }
            }
        }
    }
    if periodic_here {
        for &ri in &rules.periodic {
            let e = rules.entry(ri as usize);
            let RuleMode::Periodic { near, reach, .. } = e.mode else {
                continue;
            };
            let triggers = voxels.mask_of(&e.rule.brick_triggers(view, e.triggers));
            if !mask::any(&triggers) {
                continue;
            }
            let cand = mask::and(&triggers, &hood.near_mask(&near, reach as i32));
            sink.rule = e.rule.id();
            for i in mask::iter(&cand) {
                let v = voxel(w.brick, i);
                let a = e.rule.tick(view, v, Cause::Probe, SimRng::ZERO, sink);
                if a == Activity::Active || !sink.is_empty() {
                    return true;
                }
            }
        }
    }
    false
}
