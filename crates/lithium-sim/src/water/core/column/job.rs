//! The columns' water step as a job: the part of a tick that touches only
//! the core's own state (the landings, the solve and its limiter, the lips'
//! pours into the delay lines, the films and the soak, the arrays back into
//! the tiles) runs from the state at a tick boundary, on the pool between
//! ticks or at the start of the next tick, the same bits either way. It
//! never reads the world: what it needs of the bodies is copied at the tick
//! ([`BodyView`]), and a pour whose arc must be traced waits for the next
//! tick's trace ([`crate::water::core::fall::Streams::pour_deferred`]).

use std::collections::BTreeMap;

use glam::IVec3;

use super::form::Prelude;
#[allow(clippy::wildcard_imports)] // the columns' module, which this file splits
use super::*;
use crate::water::FILL;
use crate::water::core::body::Bodies;
use crate::water::core::fall::Streams;
use crate::water::core::fall::arc::{Hit, Q};
use crate::water::core::fluid::Fluid;

/// A body node of the flat form as the step reads it: its level, or the
/// hypsometry its level follows its volume by.
#[derive(Debug, Clone, Default)]
struct NodeBody {
    /// The body exists and is finite (a sea's level is fixed).
    finite: bool,
    /// The body is gone (merged away): level 0, as the tick reads it.
    gone: bool,
    level: i64,
    y_lo: i32,
    counts: Vec<u64>,
    /// Fill its held water keeps out of the free level.
    held: i64,
    /// Fill its region holds up to its cap with its held water, for a body
    /// whose excess would wait for good at a contact with water no body
    /// owns (`Bodies::excess_waits`); `None` takes any fill (its excess
    /// leaves at a spill point, merges at its sill or is found a place by
    /// its refresh; a sea, a gone body).
    capacity: Option<i64>,
}

/// What the water step reads of the bodies, copied at the tick: per body
/// node its level function, and the owner of every voxel a stream in
/// flight lands in (with whether it is finite).
#[derive(Debug, Clone, Default)]
pub(crate) struct BodyView {
    nodes: Vec<NodeBody>,
    ids: Vec<u32>,
    /// Per body node, the volume the step loads (`SEA` for a sea or a
    /// gone body).
    pub(super) volumes: Vec<i64>,
    owners: BTreeMap<(i32, i32, i32), (u32, bool)>,
}

impl BodyView {
    /// The view of `bodies` for the flat form `flat` and the landings of
    /// `streams` due in the `steps` water steps from `first`.
    pub(crate) fn of(
        bodies: &Bodies,
        ids: Vec<u32>,
        streams: &Streams,
        first: u64,
        steps: u32,
    ) -> Self {
        let volumes = ids
            .iter()
            .map(|id| {
                bodies
                    .get(*id)
                    .map_or(SEA, |b| if b.is_infinite() { SEA } else { b.volume() })
            })
            .collect();
        let nodes = ids
            .iter()
            .map(|id| match bodies.get(*id) {
                None => NodeBody {
                    gone: true,
                    ..NodeBody::default()
                },
                Some(b) => NodeBody {
                    finite: !b.is_infinite(),
                    gone: false,
                    level: b.level(),
                    y_lo: b.region_floor(),
                    counts: if b.is_infinite() {
                        Vec::new()
                    } else {
                        b.hypsometry().to_vec()
                    },
                    held: b.held_voxels() as i64 * FILL as i64,
                    capacity: bodies.excess_waits(*id).then(|| b.capacity()),
                },
            })
            .collect();
        let mut owners = BTreeMap::new();
        let end = first + steps as u64;
        for s in streams
            .list
            .values()
            .filter(|s| s.ring.front().is_some_and(|e| e.0 < end))
        {
            if let Some(Hit::Water(v)) = s.arc.hit
                && let Some(id) = bodies.owner(v)
            {
                let finite = bodies.get(id).is_some_and(|b| !b.is_infinite());
                owners.insert((v.x, v.y, v.z), (id, finite));
            }
        }
        Self {
            nodes,
            ids,
            volumes,
            owners,
        }
    }

    /// The level of body node `j` holding `volume` (a sea's is fixed, a
    /// gone body's 0), as [`crate::water::core::Body::level_for`] gives it.
    pub(crate) fn level(&self, j: usize, volume: i64) -> i64 {
        let Some(b) = self.nodes.get(j) else {
            return 0;
        };
        if b.gone {
            return 0;
        }
        if !b.finite {
            return b.level;
        }
        level_of(b.y_lo, &b.counts, volume - b.held)
    }

    /// Of `want` fill, what body node `j` holding `volume` takes over the
    /// columns' water on it: what its region holds up to its cap (a
    /// brim-full pool took a sheet's water as an excess it kept at rest),
    /// or all of it (see [`NodeBody::capacity`]).
    pub(crate) fn room(&self, j: usize, volume: i64, want: i64) -> i64 {
        let want = want.max(0);
        match self.nodes.get(j).and_then(|b| b.capacity) {
            Some(c) => want.min((c - volume).max(0)),
            None => want,
        }
    }

    /// Whether body node `j`'s body exists and is finite.
    pub(crate) fn finite_node(&self, j: usize) -> Option<u32> {
        let b = self.nodes.get(j)?;
        (b.finite && !b.gone).then(|| self.ids[j])
    }

    /// The body owning landing voxel `v` and whether it is finite.
    pub(crate) fn owner(&self, v: IVec3) -> Option<(u32, bool)> {
        self.owners.get(&(v.x, v.y, v.z)).copied()
    }
}

/// The level (fill units over `y = 0`) of `fill` in a region of `counts`
/// voxels per layer from `y_lo`: the body shape's rule
/// (`Shape::level_of`), the excess left out.
fn level_of(y_lo: i32, counts: &[u64], fill: i64) -> i64 {
    let f = FILL as i64;
    let mut cum = 0i64;
    if fill <= 0 {
        return y_lo as i64 * f;
    }
    for (i, &n) in counts.iter().enumerate() {
        let layer = n as i64 * f;
        let y = y_lo as i64 + i as i64;
        if fill <= cum + layer {
            return y * f + (fill - cum) / n.max(1) as i64;
        }
        cum += layer;
    }
    (y_lo as i64 + counts.len() as i64) * f
}

/// The step a tick prepared (see the module docs): its water steps, the
/// first of them, the fluid and the bodies as the step reads them.
#[derive(Debug, Clone)]
pub(crate) struct Step {
    pub(crate) steps: u32,
    pub(crate) first: u64,
    pub(crate) fluid: Fluid,
    pub(crate) view: BodyView,
    /// No tile is awake (or no step is due): only the streams landing in
    /// bodies move.
    pub(crate) idle: bool,
    /// The form's build and the kicks before the first water step (`None`:
    /// idle, or run at the tick).
    pub(crate) prelude: Option<Prelude>,
    /// The players' anchor chunks (the budget's far wakes).
    pub(crate) anchors: std::sync::Arc<[IVec3]>,
}

impl Columns {
    /// Run a tick's water steps at once: [`Columns::prepare`], the step
    /// ([`Columns::run`]), [`Columns::finish`] and the pours left for a
    /// trace (the columns' own tests; the core splits them over the tick
    /// boundary).
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // the tick's borrowed context
    pub(crate) fn tick(
        &mut self,
        world: &World,
        water: u8,
        bodies: &mut Bodies,
        fluid: &Fluid,
        pool: &rayon::ThreadPool,
        steps: u32,
        first: u64,
        streams: &mut Streams,
        impulses: &[Impulse],
        ledger: &mut Ledger,
    ) {
        self.splashes.clear();
        let anchors: std::sync::Arc<[IVec3]> = std::sync::Arc::from(&[IVec3::ZERO][..]);
        let step = self.prepare(
            world, water, bodies, fluid, steps, first, streams, impulses, &anchors, ledger,
        );
        self.run(&step, Some(pool), streams);
        self.finish(bodies, ledger);
        self.pour_deferred(world, water, streams, &fluid.params);
    }

    /// The tick's part of the water step, which reads the world (`steps`
    /// water steps, the first the clock's water step `first`): tiles for
    /// the bodies' outlets, the streams' landings and the impulses,
    /// rebuilds, the body links, the flat form, the state into the
    /// solver's arrays and the impulses' kicks. Returns the step to run
    /// from this state ([`Columns::run`]).
    #[allow(clippy::too_many_arguments)] // the tick's borrowed context
    pub(crate) fn prepare(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        fluid: &Fluid,
        steps: u32,
        first: u64,
        streams: &Streams,
        impulses: &[Impulse],
        anchors: &std::sync::Arc<[IVec3]>,
        ledger: &mut Ledger,
    ) -> Step {
        self.ms = StageMs::default();
        let mut t0 = std::time::Instant::now();
        {
            let mut rd = Reader::new(world, water);
            for b in bodies.list.values() {
                if !self.outlets_need_reach(b) {
                    continue;
                }
                for o in b.outlets() {
                    if self.span_at(o.open).is_none() {
                        self.reach(&mut rd, o.open);
                    }
                }
            }
            for s in streams.list.values().filter(|s| !s.ring.is_empty()) {
                if let Some(Hit::Open(v)) = s.arc.hit {
                    if self.span_at(v).is_none() {
                        self.reach(&mut rd, v);
                    }
                    self.cover_stream(s.from.map(|c| c.div_euclid(Q) as i32).into(), v);
                }
            }
            for i in impulses {
                if self.span_at(i.at).is_none() {
                    self.reach(&mut rd, i.at);
                }
            }
        }
        // The form matched the tiles before this rebuild.
        let kept = !self.stale;
        self.rebuild(world, water, bodies, ledger);
        self.ms.rebuild = lap(&mut t0);
        self.link_bodies(bodies);
        self.ms.links = lap(&mut t0);
        let idle = !self.tiles.values().any(|t| !t.frozen) || steps == 0;
        // The form's build, the arrays and the impulses' kicks run in the
        // step (`form.rs`); the tick copies what they read.
        let (form, ids) = if idle {
            (None, self.flat.bodies.clone())
        } else {
            self.plan_form(bodies, kept)
        };
        let view = BodyView::of(bodies, ids, streams, first, steps);
        let mut prelude = (!idle).then(|| Prelude {
            form,
            impulses: impulses.to_vec(),
        });
        // An impulse's kick reports its splash with this tick's events:
        // a tick with impulses builds the form now.
        if !impulses.is_empty()
            && let Some(p) = prelude.take()
        {
            self.run_prelude(&p, &view.volumes, fluid.params.steps_per_second);
        }
        self.ms.layout = lap(&mut t0);
        Step {
            steps,
            first,
            fluid: fluid.clone(),
            view,
            idle,
            prelude,
            anchors: std::sync::Arc::clone(anchors),
        }
    }

    /// The water step `step` (see `job.rs`; it never reads the world):
    /// each water step lands the streams' water due then, runs the solver
    /// and pours what falls over its lips into the streams; then the
    /// wake points, the soak and the arrays back into the tiles. `pool`
    /// runs the passes (`None`: rayon's global pool; the same bits).
    pub(crate) fn run(
        &mut self,
        step: &Step,
        pool: Option<&rayon::ThreadPool>,
        streams: &mut Streams,
    ) {
        self.stats.steps = 0;
        self.stats.substeps = 0;
        self.stats.work = 0;
        self.rested.clear();
        self.reached.clear();
        self.landed.clear();
        (self.soaked, self.evaporated, self.dried) = (0, 0, 0);
        self.ran = false;
        let mut t0 = std::time::Instant::now();
        let view = &step.view;
        let (steps, first, fluid) = (step.steps, step.first, &step.fluid);
        let mut dry = super::soak::Dry::new(&fluid.params, first, steps);
        if let Some(p) = &step.prelude {
            self.run_prelude(p, &step.view.volumes, fluid.params.steps_per_second);
        }
        if step.idle {
            // Streams landing in bodies still land.
            let mut into = std::mem::take(&mut streams.into_bodies);
            for s in 0..steps as u64 {
                streams.land(first + s, &mut |l| match l.hit {
                    Hit::Water(v) => view.owner(v).is_some_and(|(id, _)| {
                        *into.entry(id).or_default() += l.fill;
                        true
                    }),
                    Hit::Open(_) => false,
                });
            }
            streams.into_bodies = into;
            self.soak_idle(self.clock_steps, &mut dry);
            return;
        }
        self.ran = true;
        let flat = &self.flat;
        let work = &mut self.work;
        let level = |j: usize, v: i64| view.level(j, v);
        let room = |j: usize, v: i64, want: i64| view.room(j, v, want);
        let p = &fluid.params;
        let g = arc::gravity(p.steps_per_second);
        let tiles = &self.tiles;
        let pours = &mut self.pours;
        let classes = &mut self.classes;
        let mut spent = 0u64;
        let spent = &mut spent;
        let mut held = 0u64;
        let held = &mut held;
        let anchors = &step.anchors[..];
        let mut into = std::mem::take(&mut streams.into_bodies);
        let mut landed_wakes = Vec::new();
        for s in 0..steps as u64 {
            // The landings and pours run in key order on this thread, the
            // step's passes on the pool.
            let now = first + s;
            let k0 = work.substeps.max(1);
            fall::land(
                streams,
                tiles,
                flat,
                work,
                view,
                p,
                k0,
                now,
                &mut into,
                &mut landed_wakes,
                &mut self.landed,
            );
            let k = on(pool, || {
                solve::levels(flat, work, &level);
                super::rest::mark(flat, work, p);
                let n = flat.spans();
                work.before[..n].copy_from_slice(&work.vol[..n]);
                let need = classes.needs(flat, work, p);
                #[cfg(test)]
                assert_eq!(need, solve::substeps(flat, work, p), "cached CFL needs");
                let k = super::classes::step_count(need, p);
                let hold = super::classes::Hold {
                    anchors,
                    now,
                    cap: p.budget_work,
                    near_m: p.budget_near_m,
                };
                classes.plan_prepared(flat, work, p, k, Some(hold));
                super::wave_cap::plan(flat, work, p, classes);
                solve::rescale_classes(work, k0, classes);
                for s in 0..k {
                    solve::substep(flat, work, fluid, classes, s, &level, &room);
                }
                solve::to_step(work, classes);
                *spent += classes.node[..flat.spans()]
                    .iter()
                    .map(|&r| r as u64)
                    .sum::<u64>();
                *held += classes.held as u64;
                solve::seam(flat, work, p, classes, &level);
                solve::after_step(flat, work, p, k, classes, &level);
                k
            });
            work.substeps = k;
            fall::lips(flat, work, g, pours);
            fall::pour(streams, pours, tiles, flat, work, now, g);
            self.stats.steps += 1;
            self.stats.substeps += k;
        }
        on(pool, || solve::levels(flat, work, &level));
        self.stats.work = (*spent).min(u32::MAX as u64) as u32;
        self.stats.held = (*held).min(u32::MAX as u64) as u32;
        self.stats.asleep = classes.asleep;
        streams.into_bodies = into;
        self.ms.solve = lap(&mut t0);
        let mut wakes = self.wake_points(view, p, steps);
        wakes.extend(landed_wakes);
        wakes.sort_unstable();
        wakes.dedup();
        // Far wakes wait while the work is high (`budget.rs`).
        let w = self.stats.work as u64 / steps.max(1) as u64;
        wakes.retain(|(_, k)| !far_wake_waits(*k, w, &step.anchors, p));
        // Each place wakes the tiles within `wake_tiles` of it; the wake
        // takes them a budget a tick (`handoff.rs`), and what it left
        // waits here with them.
        let reach = p.wake_tiles as i32;
        for (id, k) in wakes {
            for dz in -reach..=reach {
                for dx in -reach..=reach {
                    self.wakes.push((id, (k.0 + dz, k.1 + dx)));
                }
            }
        }
        self.wakes.sort_unstable();
        self.wakes.dedup();
        self.mark_soaking();
        self.find_rested();
        self.soak(self.clock_steps, &mut dry);
        self.store(p);
        self.find_reached(p);
        self.ms.copy = lap(&mut t0);
    }

    /// The step's results that belong to others, at the tick after
    /// [`Columns::run`]: the fill each body node gained or gave to its body (a sea's to the
    /// ledger's `sea`), its landings' splashes.
    pub(crate) fn finish(&mut self, bodies: &mut Bodies, ledger: &mut Ledger) {
        self.splashes.append(&mut self.landed);
        ledger.evaporated += std::mem::take(&mut self.evaporated);
        if !std::mem::take(&mut self.ran) {
            return;
        }
        let n = self.flat.spans();
        for (j, id) in self.flat.bodies.iter().enumerate() {
            let d = self.work.vol[n + j] - self.work.start[j];
            if d == 0 {
                continue;
            }
            // A sea's gain is water that left into it (the ledger's
            // `sea`, positive); a finite body's is its volume.
            let sea = bodies.get(*id).is_none_or(|b| b.is_infinite());
            if sea || !bodies.add_fill(*id, d) {
                ledger.sea += d;
            }
        }
    }

    /// The pours the step left for a trace (`job.rs`), traced against the
    /// world now, in the order they were poured, each landing on the
    /// columns' water as it stands after the step.
    pub(crate) fn pour_deferred(
        &self,
        world: &World,
        water: u8,
        streams: &mut Streams,
        p: &FluidParams,
    ) {
        if streams.deferred.is_empty() {
            return;
        }
        let g = arc::gravity(p.steps_per_second);
        let mut rd = Reader::new(world, water);
        let surface =
            |v: IVec3| fall::node_at(&self.tiles, &self.flat, v).map(|i| self.work.level[i]);
        streams.pour_deferred(&mut rd, g, &surface);
    }
}

/// Run `f` on `pool`, or where it is called (rayon's global pool runs
/// its passes): the same bits either way (every pass is Jacobi).
fn on<R: Send>(pool: Option<&rayon::ThreadPool>, f: impl FnOnce() -> R + Send) -> R {
    match pool {
        Some(pool) => pool.install(f),
        None => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_levels_a_volume_as_the_shape_does() {
        // Layers of 10, 20 and 40 voxels from y = 2.
        let c = [10, 20, 40];
        let f = FILL as i64;
        assert_eq!(level_of(2, &c, 0), 2 * f);
        assert_eq!(level_of(2, &c, 5 * f), 2 * f + f / 2);
        assert_eq!(level_of(2, &c, 10 * f), 3 * f);
        assert_eq!(level_of(2, &c, 20 * f), 3 * f + f / 2);
        assert_eq!(level_of(2, &c, 70 * f), 5 * f);
        assert_eq!(level_of(2, &c, 99 * f), 5 * f);
    }
}
