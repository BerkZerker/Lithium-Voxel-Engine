//! Contact islands and the parallel solve.
//!
//! Two movable bodies touching are in the same island (union-find, the
//! root is the island's lowest body index); static bodies and the world
//! join none, since the solver never changes their velocities. Contacts
//! are counting-sorted by island (keeping their order within it), and
//! islands, in root order, are packed into batches. Each batch gets its
//! own contiguous run of solver bodies: its movable bodies, then a copy
//! of every static body it touches and of the world. Batches share no
//! movable body, so solving them on any number of threads, in any order,
//! gives the same bits as solving them one after another (results are
//! written back by body index, never by completion order).

use std::ops::Range;

use super::body::{Body, WORLD};
use super::contacts::Contact;
use super::solver::{self, SolverBody, WarmCache};

/// Fewest contacts worth a batch of their own on another thread.
const MIN_BATCH_CONTACTS: usize = 128;
/// Batches per worker thread, so uneven islands still spread.
const BATCHES_PER_THREAD: usize = 4;

/// One unit of parallel work: a run of whole islands.
#[derive(Debug, Clone)]
struct Batch {
    bodies: Range<usize>,
    contacts: Range<usize>,
}

/// The step's islands, batches and solver bodies; buffers kept between
/// steps.
#[derive(Debug, Clone, Default)]
pub(super) struct Islands {
    parent: Vec<u32>,
    count: Vec<u32>,
    sorted: Vec<Contact>,
    /// Per body: the batch (plus one) that last copied it, and where.
    mark: Vec<u32>,
    local: Vec<u32>,
    /// Movable bodies placed, with their solver body index.
    placed: Vec<(u32, u32)>,
    sb: Vec<SolverBody>,
    batches: Vec<Batch>,
}

fn find(parent: &mut [u32], mut i: u32) -> u32 {
    while parent[i as usize] != i {
        let p = parent[parent[i as usize] as usize];
        parent[i as usize] = p;
        i = p;
    }
    i
}

impl Islands {
    /// Solve `contacts` (after dropping those between two immovable
    /// bodies): warm start from `cache` scaled by `warm`, then
    /// `iterations` rounds of sequential impulses per island, on the
    /// current rayon pool. Writes the bodies' velocities back and leaves
    /// `contacts` sorted by island with their impulses.
    pub(super) fn solve(
        &mut self,
        bodies: &mut [Body],
        contacts: &mut Vec<Contact>,
        cache: &WarmCache,
        warm: f32,
        iterations: usize,
    ) {
        let n = bodies.len();
        let movable = |i: u32| i != WORLD && bodies[i as usize].inv_mass > 0.0;
        contacts.retain(|c| movable(c.a) || movable(c.b));
        if contacts.is_empty() {
            return;
        }
        // Islands.
        self.parent.clear();
        self.parent.extend(0..n as u32);
        for c in contacts.iter() {
            if movable(c.a) && movable(c.b) {
                let (ra, rb) = (find(&mut self.parent, c.a), find(&mut self.parent, c.b));
                let (lo, hi) = (ra.min(rb), ra.max(rb));
                self.parent[hi as usize] = lo;
            }
        }
        let root =
            |parent: &mut [u32], c: &Contact| find(parent, if movable(c.a) { c.a } else { c.b });
        // Counting sort by island root, stable.
        self.count.clear();
        self.count.resize(n + 1, 0);
        for c in contacts.iter() {
            let r = root(&mut self.parent, c);
            self.count[r as usize + 1] += 1;
        }
        for i in 0..n {
            self.count[i + 1] += self.count[i];
        }
        self.sorted.clear();
        self.sorted.resize(contacts.len(), contacts[0]);
        for c in contacts.iter() {
            let r = root(&mut self.parent, c) as usize;
            self.sorted[self.count[r] as usize] = *c;
            self.count[r] += 1;
        }
        std::mem::swap(contacts, &mut self.sorted);
        // Batches of whole islands, in island order.
        let threads = rayon::current_num_threads().max(1);
        let target = (contacts.len() / (threads * BATCHES_PER_THREAD)).max(MIN_BATCH_CONTACTS);
        self.batches.clear();
        let mut start = 0;
        let mut k = 0;
        while k < contacts.len() {
            let r = root(&mut self.parent, &contacts[k]);
            let mut end = k + 1;
            while end < contacts.len() && root(&mut self.parent, &contacts[end]) == r {
                end += 1;
            }
            if end - start >= target || end == contacts.len() {
                self.batches.push(Batch {
                    bodies: 0..0,
                    contacts: start..end,
                });
                start = end;
            }
            k = end;
        }
        // Each batch's solver bodies; contact sides become indices into
        // the batch's run.
        self.mark.clear();
        self.mark.resize(n + 1, 0);
        self.local.clear();
        self.local.resize(n + 1, 0);
        self.placed.clear();
        self.sb.clear();
        for (bi, batch) in self.batches.iter_mut().enumerate() {
            let tag = bi as u32 + 1;
            let first = self.sb.len();
            for c in &mut contacts[batch.contacts.clone()] {
                for (side, slot) in [(c.a, &mut c.ia), (c.b, &mut c.ib)] {
                    let i = if side == WORLD { n } else { side as usize };
                    if self.mark[i] != tag {
                        self.mark[i] = tag;
                        self.local[i] = (self.sb.len() - first) as u32;
                        self.sb.push(if side == WORLD {
                            SolverBody::world()
                        } else {
                            SolverBody::of(&bodies[i])
                        });
                        if side != WORLD && movable(side) {
                            self.placed.push((side, self.sb.len() as u32 - 1));
                        }
                    }
                    *slot = self.local[i];
                }
            }
            batch.bodies = first..self.sb.len();
        }
        solve_batches(
            &mut self.sb,
            contacts,
            &self.batches,
            (0, 0),
            cache,
            warm,
            iterations,
        );
        for &(i, at) in &self.placed {
            self.sb[at as usize].store(&mut bodies[i as usize]);
        }
    }
}

/// Solve `batches` (their ranges offset by `base`: solver bodies,
/// contacts) by halves on the rayon pool.
fn solve_batches(
    sb: &mut [SolverBody],
    contacts: &mut [Contact],
    batches: &[Batch],
    base: (usize, usize),
    cache: &WarmCache,
    warm: f32,
    iterations: usize,
) {
    if let [batch] = batches {
        let bodies = batch.bodies.start - base.0..batch.bodies.end - base.0;
        let cs = batch.contacts.start - base.1..batch.contacts.end - base.1;
        let (sb, contacts) = (&mut sb[bodies], &mut contacts[cs]);
        solver::prepare(sb, contacts, cache, warm);
        solver::iterate(sb, contacts, iterations);
        return;
    }
    if batches.is_empty() {
        return;
    }
    let (left, right) = batches.split_at(batches.len() / 2);
    let at = (right[0].bodies.start, right[0].contacts.start);
    let (sb_l, sb_r) = sb.split_at_mut(at.0 - base.0);
    let (c_l, c_r) = contacts.split_at_mut(at.1 - base.1);
    rayon::join(
        || solve_batches(sb_l, c_l, left, base, cache, warm, iterations),
        || solve_batches(sb_r, c_r, right, at, cache, warm, iterations),
    );
}
