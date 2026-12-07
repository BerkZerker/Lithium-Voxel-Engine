//! A large body's first refresh in steps: the refresh of a body that has no
//! shape yet (a sea found again, or a body discovery found) holding at
//! least [`STEP_MIN_BRICKS`] bricks runs over four ticks, one step a tick,
//! instead of 40-85 ms in one:
//!
//! 1. **Found**: its water flooded (or checked whole) and the halo of that
//!    water. Nothing changes: the body stays as it was.
//! 2. **Unshaped**: that water checked again (still water no body owns,
//!    none beside it), the bodies beside it, the merges, the loose water
//!    it takes, the parts that left; a sea's refresh ends here. A finite
//!    body is kept found and not yet shaped (its water as it
//!    is, no region and no outlets).
//! 3. **Shaped**: its shape (`shape::analyse`), the body as it was.
//! 4. Its level written, held groups, outlets, index (`finish.rs`).
//!
//! Until it is done the body acts as it did, as water beyond the reach acts
//! until it is found. What a step found is kept only while it holds: a step
//! that finds the water, or the body, changed since starts again
//! ([`STEP_RESTARTS`] times, then the refresh runs whole). One body steps
//! at a time; other large first refreshes wait their turn. A save's settle
//! runs everything whole, so nothing here is saved.

use std::collections::BTreeSet;

use glam::IVec3;
use lithium_core::World;

use super::cells::within;
use super::flood::{BKey, Cells, body_loaded, count, unbkey};
use super::shape::Shape;
use super::{Bodies, Body};

/// Bricks of water from which a body's first refresh runs in steps, a tick
/// each: about 2 M voxels, whose whole refresh is about 20 ms (a 12,
/// 214-brick lake's 45 ms, a 17, 259-brick river's 85).
pub const STEP_MIN_BRICKS: usize = 4096;

/// Times a first refresh in steps may find its work changed and start
/// again before it runs whole.
pub(super) const STEP_RESTARTS: u32 = 2;

/// A first refresh in steps: the body and what its steps found.
#[derive(Debug)]
pub(crate) struct Steps {
    pub(super) id: u32,
    pub(super) restarts: u32,
    /// A command or rule wrote in or beside the shaped water or region.
    stale: bool,
    /// The body's changed columns and whether it was a sea, at the step.
    changed: usize,
    infinite: bool,
    pub(super) done: Done,
}

/// What the steps so far found.
#[derive(Debug)]
pub(super) enum Done {
    Found(Found),
    /// Its water `w` (all it owns) and its seeds that are open air.
    Unshaped {
        w: Cells,
        air: Vec<IVec3>,
    },
    /// Its water `w` (all it owns) and its shape.
    Shaped {
        w: Cells,
        shape: Shape,
    },
}

/// The first step's flood: the refresh's state where it stops.
#[derive(Debug)]
pub(super) struct Found {
    pub(super) w: Cells,
    /// The halo of `w`.
    pub(super) edge: Cells,
    pub(super) found: Vec<IVec3>,
    pub(super) air: Vec<IVec3>,
    pub(super) over: bool,
    pub(super) others: BTreeSet<u32>,
    pub(super) frontier: bool,
    pub(super) touched: Vec<IVec3>,
}

/// How a refresh runs ([`Bodies::plan`]).
pub(super) enum Plan {
    /// In one tick, as always.
    Whole,
    /// Not this tick: a step ran, or another body steps.
    Wait,
    /// A step: the first (`None`) or the next after what was found, and
    /// the restarts so far.
    Step(Option<Done>, u32),
}

impl Bodies {
    /// The bricks from which a first refresh runs in steps.
    fn step_min(&self) -> usize {
        if self.step_min == 0 {
            STEP_MIN_BRICKS
        } else {
            self.step_min
        }
    }

    /// Whether body `b`'s refresh is a first one (no shape yet) large
    /// enough to run in steps.
    fn steps_apply(&self, b: &Body) -> bool {
        !self.settling
            && b.shape.cap.is_none()
            && b.owned.len() >= self.step_min()
            && !(b.join || b.restored || b.bed || b.keeps_parts())
    }

    /// How body `b`'s refresh runs (it is out of the list): whole, not
    /// this tick, or its next step after the steps kept, if they hold.
    pub(super) fn plan(&mut self, b: &Body, world: &World) -> Plan {
        let mine = self.steps.as_ref().is_some_and(|s| s.id == b.id);
        if !self.steps_apply(b) {
            if mine {
                self.steps = None;
            }
            return Plan::Whole;
        }
        if let Some(s) = &self.steps
            && !mine
        {
            if self.list.contains_key(&s.id) {
                return Plan::Wait;
            }
            self.steps = None;
        }
        if self.stepped {
            return Plan::Wait;
        }
        let Some(s) = self.steps.take() else {
            return Plan::Step(None, 0);
        };
        if self.steps_hold(&s, b, world) {
            return Plan::Step(Some(s.done), s.restarts);
        }
        self.restart(s.restarts)
    }

    /// What a step found changed: the first step again, or the refresh
    /// whole once it started again [`STEP_RESTARTS`] times.
    pub(super) fn restart(&mut self, restarts: u32) -> Plan {
        self.cost.step_restarts += 1;
        if restarts >= STEP_RESTARTS {
            self.stepped = true;
            Plan::Whole
        } else {
            Plan::Step(None, restarts + 1)
        }
    }

    /// Keep what a step of body `b`'s refresh found for the next tick,
    /// the body as it now is (listed and indexed by the caller).
    pub(super) fn keep_steps(&mut self, b: &Body, restarts: u32, done: Done) {
        self.stepped = true;
        self.step_wait.insert(b.id);
        self.steps = Some(Steps {
            id: b.id,
            restarts,
            stale: false,
            changed: b.changed.len(),
            infinite: b.infinite,
            done,
        });
    }

    /// Whether what steps `s` found still holds for body `b`: the body
    /// unchanged but by water joining it from what the flood found, its
    /// chunks still in reach; a shaped body's water exactly what was
    /// shaped. The found water itself is checked by the next step.
    fn steps_hold(&self, s: &Steps, b: &Body, world: &World) -> bool {
        if s.stale || s.infinite != b.infinite || s.changed != b.changed.len() {
            return false;
        }
        match &s.done {
            // Past the cap the flood found its first `cap` voxels: water
            // joining the sea from beyond them is kept as at a cut.
            Done::Found(f) => {
                (f.over || within(&b.owned, &f.w))
                    && in_reach(world, &f.w)
                    && (f.frontier || in_reach(world, &f.edge))
            }
            Done::Unshaped { w, .. } => {
                b.written == count(w) && within(&b.owned, w) && in_reach(world, w)
            }
            Done::Shaped { w, shape } => {
                b.written == count(w)
                    && within(&b.owned, w)
                    && in_reach(world, w)
                    && region_in_reach(world, shape)
            }
        }
    }

    /// A command's or rule's write of the voxels `changed` of brick `k`
    /// (the journal's, booked): a shaped body's steps whose water, region
    /// or held water it touches or borders start again (as such a write
    /// wakes a shaped body, [`Bodies::touch`]).
    pub(super) fn touch_steps(&mut self, k: BKey, changed: &[u64; 8]) {
        let Some(s) = &mut self.steps else {
            return;
        };
        let Done::Shaped { w, shape } = &s.done else {
            return;
        };
        if s.stale || *changed == [0; 8] {
            return;
        }
        let keys = super::seven(k);
        let all: [[u64; 8]; 7] = std::array::from_fn(|i| {
            let k = keys[i];
            let mut m = w.get(&k).copied().unwrap_or([0; 8]);
            for ly in 0..8 {
                let rows = shape.rows(k.1 * 8 + ly);
                if let Ok(j) = rows.binary_search_by_key(&(k.0, k.2), |r| r.0) {
                    super::flood::or_row(&mut m, ly, rows[j].1);
                }
            }
            for h in &shape.held {
                if let Some(c) = h.cells.get(&k) {
                    for z in 0..8 {
                        m[z] |= c[z];
                    }
                }
            }
            m
        });
        if super::and(changed, &super::dilate(&all)) != [0; 8] {
            s.stale = true;
        }
    }

    /// Whether every voxel of `w` is still water no listed body owns (a
    /// flood stopped at the cap: its water is all that is checked).
    pub(super) fn still_water(&self, rd: &mut super::flood::Reader<'_>, w: &Cells) -> bool {
        w.iter().all(|(k, m)| {
            let gb = unbkey(*k);
            let u = self.unowned(gb, rd.brick(gb).water);
            (0..8).all(|z| m[z] & !u[z] == 0)
        })
    }

    /// A save's settle: the steps are dropped and their body and those
    /// waiting their turn refreshed whole.
    pub(super) fn steps_settle(&mut self) {
        self.steps = None;
        let w = std::mem::take(&mut self.step_wait);
        self.dirty.extend(w);
    }
}

/// Whether the chunks of `w`'s bricks are in the bodies' reach (a flood
/// that met no frontier read only such chunks: those of its water and of
/// its halo).
fn in_reach(world: &World, w: &Cells) -> bool {
    let chunks: BTreeSet<(i32, i32, i32)> = w
        .keys()
        .map(|k| {
            let c: IVec3 = unbkey(*k) >> 3;
            (c.z, c.y, c.x)
        })
        .collect();
    chunks
        .into_iter()
        .all(|(z, y, x)| body_loaded(world, IVec3::new(x, y, z)))
}

/// Whether the chunks of `shape`'s region are in the bodies' reach.
fn region_in_reach(world: &World, shape: &Shape) -> bool {
    let mut chunks = BTreeSet::new();
    for (i, rows) in shape.region.iter().enumerate() {
        let cy = (shape.y_lo + i as i32) >> 6;
        for ((bz, bx), _) in rows {
            chunks.insert((bz >> 3, cy, bx >> 3));
        }
    }
    chunks
        .into_iter()
        .all(|(z, y, x)| body_loaded(world, IVec3::new(x, y, z)))
}
