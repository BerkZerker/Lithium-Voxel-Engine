//! Finding the step's contacts and struck sleepers on worker threads. The
//! moving bodies, in body (serial) order, are cut into runs; each run is
//! worked by one task into its own buffers, and the runs' results are
//! joined in run order, so the contact list is the same sequence a single
//! thread makes, on any number of threads (merged in key order, never
//! completion order).

use std::ops::Range;

use glam::DVec3;
use rayon::prelude::*;

use super::body::{Body, Role};
use super::broad::BroadPhase;
use super::contacts::{
    Colliders, Contact, Surfaces, box_pair_contacts, grid_contacts, sample_points, world_contacts,
};
use super::{SLEEP_ANGULAR, SLEEP_LINEAR, samples_of};
use crate::world::World;

/// Fewest moving bodies worth a task of their own.
const MIN_RUN: usize = 16;
/// Runs per worker thread, so uneven runs still spread.
const RUNS_PER_THREAD: usize = 4;

/// One run's buffers, kept between steps.
#[derive(Debug, Clone, Default)]
struct Run {
    contacts: Vec<Contact>,
    /// Sample positions of the bodies this run touched; `spans[i]` is body
    /// `i`'s range (`u32::MAX` start: not yet), reset through `touched`.
    points: Vec<DVec3>,
    spans: Vec<(u32, u32)>,
    touched: Vec<u32>,
    near: Vec<u32>,
    /// Sleepers this run's bodies strike.
    struck: Vec<u32>,
}

impl Run {
    fn begin(&mut self, n: usize) {
        self.contacts.clear();
        self.points.clear();
        self.struck.clear();
        for &i in &self.touched {
            self.spans[i as usize] = (u32::MAX, 0);
        }
        self.touched.clear();
        if self.spans.len() < n {
            self.spans.resize(n, (u32::MAX, 0));
        }
    }

    /// Body `i`'s sample positions, computed on first use.
    fn points_of(&mut self, world: &World, bodies: &[Body], i: usize) -> Range<usize> {
        if self.spans[i].0 == u32::MAX {
            let start = self.points.len();
            sample_points(&bodies[i], samples_of(world, &bodies[i]), &mut self.points);
            self.spans[i] = (start as u32, (self.points.len() - start) as u32);
            self.touched.push(i as u32);
        }
        let (s, n) = self.spans[i];
        s as usize..(s + n) as usize
    }
}

/// The step's read-only inputs.
#[derive(Clone, Copy)]
pub(super) struct Scene<'a> {
    pub(super) world: &'a World,
    pub(super) colliders: &'a Colliders,
    pub(super) surfaces: &'a Surfaces,
    pub(super) bodies: &'a [Body],
    pub(super) broad: &'a BroadPhase,
}

/// Contacts of body pair `i`, `j` (both ways, `i`'s samples first),
/// appended to `run.contacts`: exact for two solid boxes, else samples
/// against grids.
fn pair_contacts(s: &Scene, run: &mut Run, i: usize, j: usize) {
    let (bi, bj) = (&s.bodies[i], &s.bodies[j]);
    let (a, b) = (i as u32, j as u32);
    if let (Some(ma), Some(mb)) = (s.colliders.solid_box(bi), s.colliders.solid_box(bj)) {
        box_pair_contacts(s.surfaces, s.bodies, a, b, (ma, mb), &mut run.contacts);
        return;
    }
    let (si, sj) = (samples_of(s.world, bi), samples_of(s.world, bj));
    let pi = run.points_of(s.world, s.bodies, i);
    let pj = run.points_of(s.world, s.bodies, j);
    let (w, c, f, bodies) = (s.world, s.colliders, s.surfaces, s.bodies);
    let out = &mut run.contacts;
    grid_contacts(w, c, f, bodies, a, b, si, &run.points[pi], out);
    grid_contacts(w, c, f, bodies, b, a, sj, &run.points[pj], out);
}

/// Work buffers of the contact search, kept between steps.
#[derive(Debug, Clone, Default)]
pub(super) struct Narrow {
    runs: Vec<Run>,
    movers: Vec<u32>,
    /// The sleepers struck this step, ascending.
    pub(super) struck: Vec<u32>,
}

impl Narrow {
    /// Cut `movers` into runs for the current rayon pool and make room:
    /// (bodies per run, runs).
    fn plan(&mut self, n: usize) -> (usize, usize) {
        let threads = rayon::current_num_threads().max(1);
        let size = (self.movers.len() / (threads * RUNS_PER_THREAD)).max(MIN_RUN);
        let count = self.movers.len().div_ceil(size).max(1);
        if self.runs.len() < count {
            self.runs.resize_with(count, Run::default);
        }
        for r in &mut self.runs[..count] {
            r.begin(n);
        }
        (size, count)
    }

    /// The sleeping bodies that a moving body strikes this step (their
    /// boxes overlap and they touch), ascending, into `self.struck`. A
    /// body settling slower than the sleep thresholds strikes nothing.
    pub(super) fn find_struck(&mut self, s: &Scene) {
        self.movers.clear();
        self.movers.extend((0..s.bodies.len() as u32).filter(|&i| {
            let b = &s.bodies[i as usize];
            b.role == Role::Dynamic && b.moving(SLEEP_LINEAR, SLEEP_ANGULAR)
        }));
        self.struck.clear();
        if self.movers.is_empty() {
            return;
        }
        let (size, count) = self.plan(s.bodies.len());
        let movers = &self.movers;
        self.runs[..count]
            .par_iter_mut()
            .enumerate()
            .for_each(|(r, run)| {
                let from = (r * size).min(movers.len());
                let to = ((r + 1) * size).min(movers.len());
                for &i in &movers[from..to] {
                    let i = i as usize;
                    s.broad.neighbours(i, &mut run.near);
                    for k in 0..run.near.len() {
                        let j = run.near[k] as usize;
                        let o = &s.bodies[j];
                        if !o.sleeping || o.role != Role::Static {
                            continue;
                        }
                        run.contacts.clear();
                        pair_contacts(s, run, i, j);
                        if !run.contacts.is_empty() {
                            run.struck.push(j as u32);
                        }
                    }
                }
            });
        for run in &self.runs[..count] {
            self.struck.extend_from_slice(&run.struck);
        }
        self.struck.sort_unstable();
        self.struck.dedup();
    }

    /// World contacts of every dynamic body, then the contacts of every
    /// pair (at least one dynamic, boxes overlapping) both ways, in body
    /// (serial) order, into `out` (cleared first).
    pub(super) fn find_contacts(&mut self, s: &Scene, out: &mut Vec<Contact>) {
        out.clear();
        self.movers.clear();
        self.movers.extend(
            (0..s.bodies.len() as u32).filter(|&i| s.bodies[i as usize].role == Role::Dynamic),
        );
        if self.movers.is_empty() {
            return;
        }
        let (size, count) = self.plan(s.bodies.len());
        let movers = &self.movers;
        self.runs[..count]
            .par_iter_mut()
            .enumerate()
            .for_each(|(r, run)| {
                let from = (r * size).min(movers.len());
                let to = ((r + 1) * size).min(movers.len());
                for &i in &movers[from..to] {
                    let i = i as usize;
                    let body = &s.bodies[i];
                    if s.colliders.region_may_collide(s.world, body.lo, body.hi) {
                        let pi = run.points_of(s.world, s.bodies, i);
                        let si = samples_of(s.world, body);
                        let (w, c, f) = (s.world, s.colliders, s.surfaces);
                        world_contacts(
                            w,
                            c,
                            f,
                            s.bodies,
                            i as u32,
                            si,
                            &run.points[pi],
                            &mut run.contacts,
                        );
                    }
                    s.broad.neighbours(i, &mut run.near);
                    for k in 0..run.near.len() {
                        let j = run.near[k] as usize;
                        let other = &s.bodies[j];
                        let skip = other.role == Role::Dynamic && j < i;
                        if !skip {
                            pair_contacts(s, run, i, j);
                        }
                    }
                }
            });
        for run in &self.runs[..count] {
            out.extend_from_slice(&run.contacts);
        }
    }
}
