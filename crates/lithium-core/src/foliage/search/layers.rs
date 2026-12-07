//! The search of [`super`] a layer at a time: each walk's next depth is
//! the last one's 26 neighbours, 512 voxels of a brick in eight words (a
//! burning tree's round walked 40,000 voxels one by one, 14 ms).
//! Breadth-first depths are shortest paths, so the sets are the queue
//! walk's (kept as the tests' reference), and both give up exactly when
//! the neighbourhood passes [`MAX_FOLIAGE_SEARCH`].

use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use glam::IVec3;
use rayon::prelude::*;

use super::{BrickHasher, Detached, HOLDS, Tables, cells, inert, is_foliage, seed_bricks};
use crate::foliage::MAX_FOLIAGE_SEARCH;
use crate::world::World;

/// A brick's voxels, a bit each: word `z`, bit `y * 8 + x`.
type Mask = [u64; 8];

const NONE: Mask = [0; 8];
const X0: u64 = 0x0101_0101_0101_0101;
const X7: u64 = X0 << 7;
const Y0: u64 = 0xFF;
const Y7: u64 = Y0 << 56;

/// One storage brick the search touched.
struct Page {
    b: IVec3,
    cell: [u8; 512],
    foliage: Mask,
    holds: Mask,
    /// The neighbourhood `E` so far, and its last depth.
    reached: Mask,
    frontier: Mask,
    /// The candidates: depth at most `R + 1`.
    candidates: Mask,
    /// Distance from wood: reached so far, its last step, and per voxel.
    near: Mask,
    near_frontier: Mask,
    dist: [u8; 512],
    /// The neighbours of the last spread.
    grow: Mask,
}

struct Field<'a> {
    world: &'a World,
    t: &'a Tables,
    index: HashMap<IVec3, u32, BuildHasherDefault<BrickHasher>>,
    pages: Vec<Page>,
    /// A spread's bricks to read, in the order their pages are numbered,
    /// and what it ORs into which page's `grow`.
    missing: Vec<IVec3>,
    adds: Vec<(usize, Mask)>,
}

/// The index's mark for an [`inert`] brick: no page, nothing spreads
/// into it (its growth would meet no foliage, its holds none).
const INERT: u32 = u32::MAX;

/// Fewest bricks a spread reads on the pool.
const READ_ON_POOL: usize = 16;

impl Page {
    /// Brick `b`'s page, read from the world.
    fn read(world: &World, t: &Tables, b: IVec3) -> Self {
        let cell = cells(world, t, b);
        let (mut foliage, mut holds) = (NONE, NONE);
        for (i, &c) in cell.iter().enumerate() {
            foliage[i >> 6] |= (is_foliage(c) as u64) << (i & 63);
            holds[i >> 6] |= ((c == HOLDS) as u64) << (i & 63);
        }
        Page {
            b,
            cell,
            foliage,
            holds,
            reached: NONE,
            frontier: NONE,
            candidates: NONE,
            near: NONE,
            near_frontier: NONE,
            dist: [0; 512],
            grow: NONE,
        }
    }
}

impl Field<'_> {
    /// Brick `b`'s page, read on first use.
    fn page(&mut self, b: IVec3) -> usize {
        let n = self.pages.len();
        let p = *self.index.entry(b).or_insert(n as u32) as usize;
        if p == n {
            self.pages.push(Page::read(self.world, self.t, b));
        }
        p
    }

    /// For each `(p, m)` of `spreads` in turn, OR the 26-neighbourhood of
    /// `m` (page `p`'s, itself included) into the `grow` of `p` and its
    /// neighbour bricks, reading those not yet read when `read` (else
    /// skipping them); push each page whose grow was empty to `touched`.
    /// The bricks to read are numbered in the order the spreads meet them
    /// and read together, on the pool when there are many: the pages and
    /// `touched` come out as one spread after another gives them.
    fn spread(&mut self, spreads: &[(usize, Mask)], read: bool, touched: &mut Vec<usize>) {
        self.adds.clear();
        for &(p, m) in spreads {
            let b = self.pages[p].b;
            for (dx, mx) in spread_x(m) {
                for (dy, my) in spread_y(mx) {
                    for (dz, mz) in spread_z(my) {
                        let nb = b + IVec3::new(dx, dy, dz);
                        let q = if (dx, dy, dz) == (0, 0, 0) {
                            p
                        } else if let Some(&q) = self.index.get(&nb) {
                            if q == INERT {
                                continue;
                            }
                            q as usize
                        } else if read && inert(self.world, self.t, nb) {
                            self.index.insert(nb, INERT);
                            continue;
                        } else if read {
                            let q = self.pages.len() + self.missing.len();
                            self.index.insert(nb, q as u32);
                            self.missing.push(nb);
                            q
                        } else {
                            continue;
                        };
                        self.adds.push((q, mz));
                    }
                }
            }
        }
        let (world, t) = (self.world, self.t);
        if self.missing.len() >= READ_ON_POOL {
            let read: Vec<Page> = self
                .missing
                .par_iter()
                .map(|&b| Page::read(world, t, b))
                .collect();
            self.pages.extend(read);
        } else {
            self.pages
                .extend(self.missing.iter().map(|&b| Page::read(world, t, b)));
        }
        self.missing.clear();
        for &(q, mz) in &self.adds {
            let g = &mut self.pages[q].grow;
            if *g == NONE {
                touched.push(q);
            }
            for (g, w) in g.iter_mut().zip(mz) {
                *g |= w;
            }
        }
    }
}

/// `m` widened by one voxel along x: itself and the parts that cross into
/// the bricks at -x and +x, the empty ones left out.
fn spread_x(m: Mask) -> impl Iterator<Item = (i32, Mask)> {
    let mid = m.map(|w| w | (w & !X7) << 1 | (w & !X0) >> 1);
    let lo = m.map(|w| (w & X0) << 7);
    let hi = m.map(|w| (w & X7) >> 7);
    [(-1, lo), (0, mid), (1, hi)]
        .into_iter()
        .filter(|(_, m)| *m != NONE)
}

/// [`spread_x`] along y.
fn spread_y(m: Mask) -> impl Iterator<Item = (i32, Mask)> {
    let mid = m.map(|w| w | (w & !Y7) << 8 | (w & !Y0) >> 8);
    let lo = m.map(|w| (w & Y0) << 56);
    let hi = m.map(|w| (w & Y7) >> 56);
    [(-1, lo), (0, mid), (1, hi)]
        .into_iter()
        .filter(|(_, m)| *m != NONE)
}

/// [`spread_x`] along z.
fn spread_z(m: Mask) -> impl Iterator<Item = (i32, Mask)> {
    let mid: Mask = std::array::from_fn(|z| {
        m[z] | if z > 0 { m[z - 1] } else { 0 } | if z < 7 { m[z + 1] } else { 0 }
    });
    let mut lo = NONE;
    lo[7] = m[0];
    let mut hi = NONE;
    hi[0] = m[7];
    [(-1, lo), (0, mid), (1, hi)]
        .into_iter()
        .filter(|(_, m)| *m != NONE)
}

/// The voxels of `m` in page brick `b`.
fn voxels(b: IVec3, m: &Mask) -> impl Iterator<Item = (usize, IVec3)> + '_ {
    m.iter().enumerate().flat_map(move |(z, &w)| {
        let mut w = w;
        std::iter::from_fn(move || {
            (w != 0).then(|| {
                let bit = w.trailing_zeros() as usize;
                w &= w - 1;
                let i = z * 64 + bit;
                let l = IVec3::new((bit & 7) as i32, (bit >> 3) as i32, z as i32);
                (i, b * 8 + l)
            })
        })
    })
}

fn popcount(m: &Mask) -> usize {
    m.iter().map(|w| w.count_ones() as usize).sum()
}

/// The search seeded by the foliage in `regions` (see [`super`]);
/// incomplete, with the voxels reached so far, when its neighbourhood
/// passes [`MAX_FOLIAGE_SEARCH`].
pub(super) fn detached(world: &World, t: &Tables, regions: &[(IVec3, IVec3)]) -> Detached {
    let mut out = Detached {
        complete: true,
        ..Detached::default()
    };
    let r = t.max as u32;
    let mut f = Field {
        world,
        t,
        index: HashMap::default(),
        pages: Vec::new(),
        missing: Vec::new(),
        adds: Vec::new(),
    };
    let mut spreads: Vec<(usize, Mask)> = Vec::new();
    // 1. Seeds: depth 1.
    for (gb, lo, hi) in seed_bricks(world, t, regions) {
        let p = f.page(gb);
        let page = &mut f.pages[p];
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let i = (x + y * 8 + z * 64) as usize;
                    page.frontier[i >> 6] |= (page.foliage[i >> 6] >> (i & 63) & 1) << (i & 63);
                }
            }
        }
        page.reached = page.frontier;
    }
    let mut active: Vec<usize> = (0..f.pages.len())
        .filter(|&p| f.pages[p].frontier != NONE)
        .collect();
    let mut total: usize = active.iter().map(|&p| popcount(&f.pages[p].reached)).sum();
    if total == 0 {
        return out;
    }
    // 2. The neighbourhood to depth 2R + 1, the candidates to R + 1.
    let mut touched = Vec::new();
    let mut depth = 1;
    while depth <= 2 * r && !active.is_empty() {
        if depth == r + 1 {
            for page in &mut f.pages {
                page.candidates = page.reached;
            }
        }
        touched.clear();
        spreads.clear();
        for &p in &active {
            spreads.push((p, std::mem::replace(&mut f.pages[p].frontier, NONE)));
        }
        f.spread(&spreads, true, &mut touched);
        active.clear();
        for &p in &touched {
            let page = &mut f.pages[p];
            let mut any = false;
            for k in 0..8 {
                let next = page.grow[k] & page.foliage[k] & !page.reached[k];
                page.frontier[k] = next;
                page.reached[k] |= next;
                any |= next != 0;
            }
            page.grow = NONE;
            if any {
                total += popcount(&page.frontier);
                active.push(p);
            }
        }
        if total > MAX_FOLIAGE_SEARCH {
            out.visited = total;
            out.complete = false;
            return out;
        }
        depth += 1;
    }
    if depth <= r + 1 {
        for page in &mut f.pages {
            page.candidates = page.reached;
        }
    }
    out.visited = total;
    // 3. Distance from wood inside the neighbourhood: 1 for a voxel of
    // `E` beside wood or an unloaded chunk (the bricks around `E` read
    // first), then one more a step.
    let held: Vec<usize> = (0..f.pages.len())
        .filter(|&p| f.pages[p].reached != NONE)
        .collect();
    touched.clear();
    spreads.clear();
    spreads.extend(held.iter().map(|&p| (p, f.pages[p].reached)));
    f.spread(&spreads, true, &mut touched);
    for &p in &touched {
        f.pages[p].grow = NONE;
    }
    touched.clear();
    spreads.clear();
    spreads.extend(
        (0..f.pages.len())
            .map(|p| (p, f.pages[p].holds))
            .filter(|(_, m)| *m != NONE),
    );
    f.spread(&spreads, false, &mut touched);
    active.clear();
    for &p in &touched {
        let page = &mut f.pages[p];
        for k in 0..8 {
            page.near_frontier[k] = page.grow[k] & page.reached[k];
        }
        page.near = page.near_frontier;
        page.grow = NONE;
        if page.near != NONE {
            active.push(p);
        }
    }
    let mut d = 1u8;
    loop {
        for &p in &active {
            let page = &mut f.pages[p];
            for (i, _) in voxels(page.b, &page.near_frontier) {
                page.dist[i] = d;
            }
        }
        if d as u32 >= r || active.is_empty() {
            break;
        }
        touched.clear();
        spreads.clear();
        for &p in &active {
            spreads.push((p, std::mem::replace(&mut f.pages[p].near_frontier, NONE)));
        }
        f.spread(&spreads, false, &mut touched);
        active.clear();
        for &p in &touched {
            let page = &mut f.pages[p];
            let mut any = false;
            for k in 0..8 {
                let next = page.grow[k] & page.reached[k] & !page.near[k];
                page.near_frontier[k] = next;
                page.near[k] |= next;
                any |= next != 0;
            }
            page.grow = NONE;
            if any {
                active.push(p);
            }
        }
        d += 1;
    }
    // 4. Candidates past their reach.
    for page in &f.pages {
        for (i, v) in voxels(page.b, &page.candidates) {
            let d = page.dist[i];
            if d == 0 || d > page.cell[i] {
                out.voxels.push(v);
            }
        }
    }
    out.voxels.sort_unstable_by_key(|v| (v.z, v.y, v.x));
    out
}

#[cfg(test)]
mod tests {
    use glam::UVec3;

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::foliage::search::walk::walk;
    use crate::packed::PackedChunk;
    use crate::testutil::mat::{GRASS_BLADE, LEAVES, STONE, WOOD};

    #[test]
    fn the_layers_detach_what_the_queue_walk_detaches() {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        let top = coords.iter().map(|c| c.x).max().unwrap() * 64 + 63;
        for c in coords {
            w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
        }
        // Two reaches, so a voxel's own reach decides.
        let mut t = Tables::new(&w.materials);
        t.reach[LEAVES as usize] = 3;
        t.reach[GRASS_BLADE as usize] = 6;
        t.derive();
        t.max = 6;
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        // Crowns of random density, the last against the window's edge
        // (the unloaded chunks past it hold).
        for (case, lo) in [
            IVec3::new(-20, 0, -20),
            IVec3::new(5, 3, 9),
            IVec3::new(top - 30, 0, 0),
        ]
        .into_iter()
        .enumerate()
        {
            let fill = [400, 600, 750][case];
            for z in 0..40 {
                for y in 0..40 {
                    for xx in 0..40 {
                        let v = lo + IVec3::new(xx, y, z);
                        if v.x > top {
                            continue;
                        }
                        let m = match next(1000) {
                            r if r < 8 => WOOD,
                            r if r < 12 => STONE,
                            r if r < fill / 2 => LEAVES,
                            r if r < fill => GRASS_BLADE,
                            _ => 0,
                        };
                        w.set_voxel(0, v, m).unwrap();
                    }
                }
            }
            let seeds: Vec<IVec3> = (0..6)
                .map(|_| lo + IVec3::new(next(40) as i32, next(40) as i32, next(40) as i32))
                .collect();
            let regions: Vec<(IVec3, IVec3)> = seeds
                .iter()
                .map(|&v| ((v >> 3) * 8 - 1, (v >> 3) * 8 + 8))
                .chain([(seeds[0], seeds[0] + 11)])
                .collect();
            let fast = detached(&w, &t, &regions);
            let slow = walk(&w, &t, &regions);
            assert!(
                !slow.voxels.is_empty() && slow.visited > 1000,
                "case {case}: {slow:?}"
            );
            assert_eq!(fast, slow, "case {case}");
        }
    }
}
