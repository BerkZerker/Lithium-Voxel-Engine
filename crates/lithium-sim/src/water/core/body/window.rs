//! A large body's shape re-found inside a window of brick columns
//! (`patch.rs`; water-math §22): the pool, the held groups and the region
//! of the columns that changed, from seeds inside the window only, checked
//! against the stored shape on the window's outer ring of columns (whose
//! voxels did not change). Where the ring agrees, the shape outside the
//! window stands as it was (every path from outside into the window crosses
//! the ring, and the ring is reached the same way from inside); where it
//! does not, the caller refreshes the body whole.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::cells::{F, take_out};
use super::flood::{
    BKey, Cells, Col, Layer, Reader, bkey, flood2, flood3, has, or_row, row, unbkey,
};
use super::shape::{self, Cap, Held, Shape};

/// The brick columns a bounded refresh re-finds: those that changed and
/// a margin of one column around them, over the body's brick rows.
pub(super) struct Window {
    pub(super) cols: BTreeSet<Col>,
    /// Columns of the window beside a column outside it.
    pub(super) ring: Vec<Col>,
    /// Brick rows, inclusive.
    pub(super) by: (i32, i32),
}

impl Window {
    /// The window around the columns `changed` (empty: no window).
    pub(super) fn new(changed: &BTreeSet<Col>, by: (i32, i32)) -> Self {
        let mut cols = BTreeSet::new();
        for c in changed {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    cols.insert((c.0 + dz, c.1 + dx));
                }
            }
        }
        let ring = cols
            .iter()
            .copied()
            .filter(|c| {
                [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|d| !cols.contains(&(c.0 + d.0, c.1 + d.1)))
            })
            .collect();
        Self { cols, ring, by }
    }

    /// Each column's island: the window's columns joined through their
    /// sides, numbered from 0 in column order. Water in one island meets
    /// another's only through columns outside the window.
    pub(super) fn islands(&self) -> BTreeMap<Col, u32> {
        let mut out: BTreeMap<Col, u32> = BTreeMap::new();
        let mut n = 0;
        let mut stack = Vec::new();
        for &c in &self.cols {
            if out.contains_key(&c) {
                continue;
            }
            out.insert(c, n);
            stack.push(c);
            while let Some(p) = stack.pop() {
                for d in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let q = (p.0 + d.0, p.1 + d.1);
                    if self.cols.contains(&q) && !out.contains_key(&q) {
                        out.insert(q, n);
                        stack.push(q);
                    }
                }
            }
            n += 1;
        }
        out
    }

    /// Whether column `c` is inside.
    #[inline]
    pub(super) fn col(&self, c: Col) -> bool {
        self.cols.contains(&c)
    }

    /// Whether brick `k` is inside.
    #[inline]
    pub(super) fn has(&self, k: BKey) -> bool {
        k.1 >= self.by.0 && k.1 <= self.by.1 && self.cols.contains(&(k.0, k.2))
    }

    /// The voxel layers it spans.
    pub(super) fn ys(&self) -> std::ops::RangeInclusive<i32> {
        self.by.0 * 8..=self.by.1 * 8 + 7
    }

    /// Bricks of the window.
    pub(super) fn bricks(&self) -> impl Iterator<Item = BKey> + '_ {
        self.cols
            .iter()
            .flat_map(move |c| (self.by.0..=self.by.1).map(move |y| (c.0, y, c.1)))
    }
}

/// A body's water rows: `inside` (the window's, as re-found) in the
/// window, `owned` (the body's) outside it.
pub(super) struct Own<'a> {
    pub(super) win: &'a Window,
    pub(super) inside: &'a Cells,
    pub(super) owned: &'a Cells,
}

impl Own<'_> {
    /// Row `y` of brick column `c`.
    pub(super) fn row(&self, c: Col, y: i32) -> u64 {
        let k = (c.0, y >> 3, c.1);
        let cells = if self.win.has(k) {
            self.inside
        } else {
            self.owned
        };
        cells.get(&k).map_or(0, |m| row(m, y & 7))
    }
}

/// The stored region's row of column `c` in layer `y`.
pub(super) fn old_row(s: &Shape, c: Col, y: i32) -> u64 {
    let rows = s.rows(y);
    rows.binary_search_by_key(&c, |r| r.0)
        .map_or(0, |i| rows[i].1)
}

/// The pool inside the window, layer by layer from the top (shape.rs
/// step 1 restricted to the window): water with open space above, and
/// the water under the pool above, spread sideways inside the layer.
pub(super) fn pool(rd: &mut Reader<'_>, win: &Window, own: &Own<'_>) -> BTreeMap<i32, Layer> {
    let mut out = BTreeMap::new();
    let mut carry = Layer::new();
    for y in win.ys().rev() {
        let mut s = Layer::new();
        for &c in &win.cols {
            let m = own.row(c, y);
            if m == 0 {
                continue;
            }
            let free = m & rd.layer_free(c, y + 1);
            let under = m & carry.get(&c).copied().unwrap_or(0);
            if free | under != 0 {
                s.insert(c, free | under);
            }
        }
        let (p, _) = flood2(&s, u64::MAX, &mut |c| {
            if win.col(c) { own.row(c, y) } else { 0 }
        });
        if !p.is_empty() {
            out.insert(y, p.clone());
        }
        carry = p;
    }
    out
}

/// Whether the re-found pool agrees with the stored one on the ring: the
/// stored region's water there.
pub(super) fn pool_agrees(
    win: &Window,
    pool: &BTreeMap<i32, Layer>,
    s: &Shape,
    own: &Own<'_>,
) -> bool {
    win.ys().all(|y| {
        let p = pool.get(&y);
        win.ring.iter().all(|&c| {
            let new = p.and_then(|l| l.get(&c)).copied().unwrap_or(0);
            new == old_row(s, c, y) & own.row(c, y)
        })
    })
}

/// The window's pool as voxels.
pub(super) fn cells_of(layers: &BTreeMap<i32, Layer>) -> Cells {
    let mut out = Cells::new();
    for (&y, l) in layers {
        for (&(bz, bx), &r) in l {
            or_row(out.entry((bz, y >> 3, bx)).or_insert([0; 8]), y & 7, r);
        }
    }
    out
}

/// The held groups the window's water belongs to, found again (shape.rs
/// step 2): its water under no pool, flooded in 3D through itself and
/// through the stored groups' voxels outside the window. Returns the new
/// groups and the stored groups they replace (by index).
pub(super) fn held(
    win: &Window,
    inside: &Cells,
    pool: &Cells,
    s: &Shape,
    owned: &Cells,
) -> (Vec<Held>, BTreeSet<usize>) {
    let mut rest = inside.clone();
    take_out(&mut rest, pool);
    let mut out_held = Cells::new();
    let mut drop = BTreeSet::new();
    for (i, h) in s.held.iter().enumerate() {
        if h.cells.keys().any(|k| win.has(*k)) {
            drop.insert(i);
        }
        for (k, m) in h.cells.iter().filter(|(k, _)| !win.has(**k)) {
            out_held.insert(*k, *m);
        }
    }
    let is_pool = |v: IVec3| {
        if win.has(bkey(v >> 3)) {
            has(pool, v)
        } else {
            s.contains(v) && has(owned, v)
        }
    };
    let mut groups = Vec::new();
    let mut pend = rest.clone();
    while let Some((&k, m)) = pend.iter().next() {
        let z = m.iter().position(|w| *w != 0).unwrap_or(0);
        let lo = super::cells::voxel_of(unbkey(k), z, m[z].trailing_zeros());
        let mut seed = Cells::new();
        super::flood::insert(&mut seed, lo);
        let (g, _) = flood3(&seed, u64::MAX, &mut |gb| {
            let k = bkey(gb);
            let src = if win.has(k) { &rest } else { &out_held };
            src.get(&k).copied().unwrap_or([0; 8])
        });
        take_out(&mut pend, &g);
        for (i, h) in s.held.iter().enumerate() {
            if !drop.contains(&i)
                && h.cells
                    .iter()
                    .any(|(k, m)| g.get(k).is_some_and(|n| (0..8).any(|z| n[z] & m[z] != 0)))
            {
                drop.insert(i);
            }
        }
        let mut anchor = i32::MIN;
        for (k, m) in &g {
            let base = unbkey(*k) * 8;
            for (z, &word) in m.iter().enumerate() {
                let mut bits = word;
                while bits != 0 {
                    let i = bits.trailing_zeros() as i32;
                    bits &= bits - 1;
                    let v = base + IVec3::new(i & 7, i >> 3, z as i32);
                    for d in SIX {
                        if is_pool(v + d) {
                            anchor = anchor.max(v.y + d.y);
                        }
                    }
                }
            }
        }
        groups.push(Held {
            count: super::flood::count(&g),
            lowest: super::flood::lowest(&g).unwrap_or(lo),
            cells: g,
            anchor,
            surfaced: false,
        });
    }
    (groups, drop)
}

const SIX: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// What the window's region re-found: its rows per layer (pool and air),
/// and the first layer where it stops early (a spill or a contact found
/// inside the window, under the stored cap).
pub(super) struct Region {
    pub(super) rows: BTreeMap<i32, Layer>,
    pub(super) stop: Option<(i32, Cap)>,
}

/// The region inside the window (shape.rs step 4 restricted to it), from
/// layer `from` up to the stored cap: air over the pool, air over the
/// region below, and, when the level is inside the top pool layer `yt`,
/// the air beside it. `None` when it disagrees with the stored region on
/// the ring or reaches the frontier.
#[allow(clippy::too_many_arguments)] // the window's borrowed context
pub(super) fn region(
    rd: &mut Reader<'_>,
    win: &Window,
    pool: &BTreeMap<i32, Layer>,
    s: &Shape,
    own: &Own<'_>,
    from: i32,
    side_at: Option<i32>,
    max: u64,
) -> Option<Region> {
    let mut rows = BTreeMap::new();
    let mut prev = Layer::new();
    let mut stop = None;
    for y in from..s.cap_y() {
        let mut seeds = Layer::new();
        let mut add = |c: Col, m: u64| {
            if m != 0 {
                *seeds.entry(c).or_insert(0) |= m;
            }
        };
        if let Some(p) = pool.get(&(y - 1)) {
            for (&c, &m) in p {
                add(c, m & rd.layer(c, y).0);
            }
        }
        for (&c, &m) in &prev {
            add(c, m & rd.layer(c, y).0);
        }
        if side_at == Some(y) {
            // The top layer's pool, the window's and the stored one beside it.
            let mut top: Layer = pool.get(&y).cloned().unwrap_or_default();
            for &(bz, bx) in &win.ring {
                for c in [(bz + 1, bx), (bz - 1, bx), (bz, bx + 1), (bz, bx - 1)] {
                    if !win.col(c) {
                        let m = old_row(s, c, y) & own.row(c, y);
                        if m != 0 {
                            top.insert(c, m);
                        }
                    }
                }
            }
            for (c, m) in shape::side(&top) {
                if win.col(c) {
                    add(c, m & rd.layer(c, y).0);
                }
            }
        }
        let (u, over) = flood2(&seeds, max, &mut |c| {
            if win.col(c) { rd.layer(c, y).0 } else { 0 }
        });
        if over || rd.frontier {
            return None;
        }
        let mut contact = None;
        let mut spills = false;
        for (&c, &m) in &shape::side(&u) {
            let foreign = m & rd.layer(c, y).1 & !own.row(c, y);
            if foreign != 0 {
                shape::note(
                    &mut contact,
                    super::flood::voxel(c, y, foreign.trailing_zeros()),
                );
            }
        }
        for (&c, &m) in &u {
            for dy in [1, -1] {
                let (air, water) = rd.layer(c, y + dy);
                let foreign = m & water & !own.row(c, y + dy);
                if foreign != 0 {
                    shape::note(
                        &mut contact,
                        super::flood::voxel(c, y + dy, foreign.trailing_zeros()),
                    );
                }
                if dy == -1 {
                    spills |= m & air & !prev.get(&c).copied().unwrap_or(0) != 0;
                }
            }
        }
        // A spill first, as in `shape::analyse`, where the whole layer
        // first spills.
        if spills {
            if side_at == Some(y) {
                return None;
            }
            let at = first_spill(rd, win, s, &rows, from, y, max)?;
            stop = Some((y, Cap::Spill { at }));
        } else if let Some(at) = contact {
            stop = Some((y, Cap::Contact { at }));
        }
        let mut layer = pool.get(&y).cloned().unwrap_or_default();
        for (&c, &m) in &u {
            *layer.entry(c).or_insert(0) |= m;
        }
        // The ring agrees with the stored region (below a stop only: the
        // stop's layer is not region).
        if stop.is_none()
            && win
                .ring
                .iter()
                .any(|&c| layer.get(&c).copied().unwrap_or(0) != old_row(s, c, y))
        {
            return None;
        }
        if stop.is_some() {
            break;
        }
        rows.insert(y, layer);
        prev = u;
    }
    Some(Region { rows, stop })
}

/// Where layer `y` first spills, flooded whole as `shape::analyse` floods
/// it: from the air over the region's layer `y - 1`, the window's rows
/// `rows` inside the window (from layer `from`) and the stored ones outside
/// it. The flood stops at its first spill, the one the full flood finds
/// first. `None` when it reaches the frontier or `max` voxels first (a full
/// refresh then finds what the shape does).
fn first_spill(
    rd: &mut Reader<'_>,
    win: &Window,
    s: &Shape,
    rows: &BTreeMap<i32, Layer>,
    from: i32,
    y: i32,
    max: u64,
) -> Option<IVec3> {
    let mut under: Layer = s.rows(y - 1).iter().copied().collect();
    if y > from {
        under.retain(|c, _| !win.col(*c));
        under.extend(
            rows.get(&(y - 1))
                .into_iter()
                .flatten()
                .map(|(c, m)| (*c, *m)),
        );
    }
    let seeds: Layer = under
        .iter()
        .map(|(&c, &m)| (c, m & rd.layer(c, y).0))
        .filter(|e| e.1 != 0)
        .collect();
    let (_, over, at) = shape::layer_flood(rd, &seeds, y, &under, max, 0, &|_, _| 0);
    if over || rd.frontier {
        return None;
    }
    at
}

/// Put the window's region rows `rows` (layers `from..` up to the stored
/// cap) into the shape, its counts following; layers under the shape's
/// floor are added.
pub(super) fn splice(s: &mut Shape, win: &Window, rows: &BTreeMap<i32, Layer>, from: i32) {
    if s.region.is_empty() {
        s.y_lo = from;
    }
    while from < s.y_lo {
        s.region.insert(0, Vec::new());
        s.counts.insert(0, 0);
        s.y_lo -= 1;
    }
    let empty = Layer::new();
    for y in from.max(s.y_lo)..s.cap_y() {
        let i = (y - s.y_lo) as usize;
        let new = rows.get(&y).unwrap_or(&empty);
        let old = &s.region[i];
        let changed = old.iter().filter(|r| win.col(r.0)).count() != new.len()
            || old
                .iter()
                .filter(|r| win.col(r.0))
                .any(|r| new.get(&r.0) != Some(&r.1));
        if !changed {
            continue;
        }
        let mut merged = Vec::with_capacity(old.len() + new.len());
        let mut it = new.iter().map(|(c, m)| (*c, *m)).peekable();
        for &r in old.iter().filter(|r| !win.col(r.0)) {
            while let Some(n) = it.next_if(|n| n.0 < r.0) {
                merged.push(n);
            }
            merged.push(r);
        }
        merged.extend(it);
        s.counts[i] = merged.iter().map(|r| r.1.count_ones() as u64).sum();
        s.region[i] = merged;
    }
}

/// Take the shape's region over its cap layer and up (all its columns,
/// as shape.rs step 4 does): the air over the stored top layer and the
/// pool layers `pool` holds there, layer by layer, until it spills,
/// meets other water, is sealed, holds `need` above its top, or reaches
/// the frontier (`sea` as in [`shape::layer_flood`]).
pub(super) fn extend(
    rd: &mut Reader<'_>,
    s: &mut Shape,
    pool: &BTreeMap<i32, Layer>,
    own: &dyn Fn(Col, i32) -> u64,
    need: i64,
    max: u64,
    sea: &dyn Fn(Col, i32) -> u64,
) {
    let mut y = s.cap_y();
    let mut pool: BTreeMap<i32, Layer> = pool.range(y..).map(|(k, l)| (*k, l.clone())).collect();
    let mut prev: Layer = s.rows(y - 1).iter().copied().collect();
    let mut cum = s.below(y);
    let budget = shape::spill_budget(need);
    let frontier = rd.frontier;
    rd.frontier = false;
    loop {
        let mut seeds = Layer::new();
        for (&c, &m) in &prev {
            let a = m & rd.layer(c, y).0;
            if a != 0 {
                seeds.insert(c, a);
            }
        }
        let p = pool.remove(&y).unwrap_or_default();
        if seeds.is_empty() && p.is_empty() && pool.is_empty() {
            s.cap = Some(Cap::Sealed);
            break;
        }
        let (u, over, spill) = shape::layer_flood(rd, &seeds, y, &prev, max, budget, sea);
        if over || rd.frontier || y - s.y_lo > shape::MAX_LAYERS {
            s.cap = Some(Cap::Frontier);
            break;
        }
        let mut contact = None;
        for (&c, &m) in &shape::side(&u) {
            let foreign = m & rd.layer(c, y).1 & !own(c, y);
            if foreign != 0 {
                shape::note(
                    &mut contact,
                    super::flood::voxel(c, y, foreign.trailing_zeros()),
                );
            }
        }
        for (&c, &m) in &u {
            for dy in [1, -1] {
                let foreign = m & rd.layer(c, y + dy).1 & !own(c, y + dy);
                if foreign != 0 {
                    shape::note(
                        &mut contact,
                        super::flood::voxel(c, y + dy, foreign.trailing_zeros()),
                    );
                }
            }
        }
        if let Some(at) = spill {
            s.cap = Some(Cap::Spill { at });
            break;
        }
        if let Some(at) = contact {
            s.cap = Some(Cap::Contact { at });
            break;
        }
        let mut rows = p;
        for (c, m) in &u {
            *rows.entry(*c).or_insert(0) |= m;
        }
        let n: u64 = rows.values().map(|m| m.count_ones() as u64).sum();
        s.region.push(rows.iter().map(|(c, m)| (*c, *m)).collect());
        s.counts.push(n);
        cum += n as i64 * F;
        // The next layer's seeds: the air over this layer's pool and region.
        prev = rows;
        y += 1;
        if y > s.top && pool.is_empty() && cum >= need {
            s.cap = Some(Cap::Explored);
            break;
        }
    }
    rd.frontier |= frontier;
}
