//! The queue walk of [`super`]: one voxel at a time, in queue order. The
//! layered search replaced it; it stays as that search's reference in the
//! tests.

use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use glam::IVec3;

use super::{BrickHasher, Detached, HOLDS, Tables, cells, is_foliage, seed_bricks};
use crate::consts::brick_index_v;
use crate::foliage::MAX_FOLIAGE_SEARCH;
use crate::world::World;

/// The 26 neighbour offsets, in a fixed order.
fn neighbours() -> [IVec3; 26] {
    let mut out = [IVec3::ZERO; 26];
    let mut n = 0;
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    out[n] = IVec3::new(x, y, z);
                    n += 1;
                }
            }
        }
    }
    out
}

/// One storage brick the search touched: what its voxels hold, read once
/// (a burning tree's round looked up 40,000 voxels' 26 neighbours in the
/// world one by one, 80-100 ms), and the walks' marks (0: unset).
struct Page {
    cell: [u8; 512],
    depth: [u8; 512],
    dist: [u8; 512],
}

/// The pages of the bricks the search touched.
struct Field<'a> {
    world: &'a World,
    t: &'a Tables,
    index: HashMap<IVec3, u32, BuildHasherDefault<BrickHasher>>,
    pages: Vec<Page>,
    /// The brick looked up last and its page.
    last: Option<(IVec3, usize)>,
    /// A brick and the pages of it and its 26 neighbours, as looked up
    /// (`usize::MAX`: not yet).
    around: (IVec3, [usize; 27]),
}

impl<'a> Field<'a> {
    fn new(world: &'a World, t: &'a Tables) -> Self {
        Self {
            world,
            t,
            index: HashMap::default(),
            pages: Vec::new(),
            last: None,
            around: (IVec3::MAX, [usize::MAX; 27]),
        }
    }

    /// The page of voxel `v` and `v`'s index in it.
    #[inline]
    fn at(&mut self, v: IVec3) -> (usize, usize) {
        let b = v >> 3;
        let i = brick_index_v((v & 7).as_uvec3());
        if let Some((lb, p)) = self.last
            && lb == b
        {
            return (p, i);
        }
        let n = self.pages.len();
        let p = *self.index.entry(b).or_insert(n as u32) as usize;
        if p == n {
            let cell = cells(self.world, self.t, b);
            self.pages.push(Page {
                cell,
                depth: [0; 512],
                dist: [0; 512],
            });
        }
        self.last = Some((b, p));
        (p, i)
    }

    /// The pages and indices of `v`'s neighbours at `near`, each brick
    /// looked up once while the walk stays in `v`'s brick.
    fn around(&mut self, v: IVec3, near: &[IVec3; 26]) -> [(usize, usize); 26] {
        let b = v >> 3i32;
        if self.around.0 != b {
            self.around = (b, [usize::MAX; 27]);
        }
        let mut out = [(0, 0); 26];
        for (o, slot) in near.iter().zip(&mut out) {
            let n = v + *o;
            let d = (n >> 3i32) - b;
            let j = (d.x + 1 + 3 * (d.y + 1) + 9 * (d.z + 1)) as usize;
            if self.around.1[j] == usize::MAX {
                self.around.1[j] = self.at(n).0;
            }
            *slot = (self.around.1[j], brick_index_v((n & 7).as_uvec3()));
        }
        out
    }

    fn cell(&mut self, v: IVec3) -> u8 {
        let (p, i) = self.at(v);
        self.pages[p].cell[i]
    }

    fn depth(&mut self, v: IVec3) -> u8 {
        let (p, i) = self.at(v);
        self.pages[p].depth[i]
    }

    fn set_depth(&mut self, v: IVec3, d: u8) {
        let (p, i) = self.at(v);
        self.pages[p].depth[i] = d;
    }

    fn dist(&mut self, v: IVec3) -> u8 {
        let (p, i) = self.at(v);
        self.pages[p].dist[i]
    }

    fn set_dist(&mut self, v: IVec3, d: u8) {
        let (p, i) = self.at(v);
        self.pages[p].dist[i] = d;
    }
}

/// [`detached_in`] by the queue walk: the layered search's reference.
pub(super) fn walk(world: &World, t: &Tables, regions: &[(IVec3, IVec3)]) -> Detached {
    let mut out = Detached {
        complete: true,
        ..Detached::default()
    };
    let r = t.max as u32;
    let near = neighbours();
    // 1. Seeds: the foliage in each region, in region order then bricks
    // and voxels (z, y, x); the walk's depths do not depend on the order.
    let mut queue: Vec<IVec3> = Vec::new();
    let mut f = Field::new(world, t);
    for (gb, a, b) in seed_bricks(world, t, regions) {
        for z in a.z..=b.z {
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let v = gb * 8 + IVec3::new(x, y, z);
                    if f.depth(v) == 0 && is_foliage(f.cell(v)) {
                        f.set_depth(v, 1);
                        queue.push(v);
                    }
                }
            }
        }
    }
    if queue.is_empty() {
        return out;
    }
    // 2. The neighbourhood, noting what touches wood.
    let mut sources: Vec<IVec3> = Vec::new();
    let mut head = 0;
    while head < queue.len() {
        let v = queue[head];
        head += 1;
        if queue.len() > MAX_FOLIAGE_SEARCH {
            out.visited = queue.len();
            out.complete = false;
            return out;
        }
        let d = f.depth(v) as u32;
        let mut held = false;
        for ((p, i), o) in f.around(v, &near).into_iter().zip(near) {
            let page = &mut f.pages[p];
            match page.cell[i] {
                HOLDS => held = true,
                c if is_foliage(c) && d <= 2 * r && page.depth[i] == 0 => {
                    page.depth[i] = (d + 1) as u8;
                    queue.push(v + o);
                }
                _ => {}
            }
        }
        if held {
            sources.push(v);
        }
    }
    out.visited = queue.len();
    // 3. Distance from wood inside the neighbourhood.
    for &v in &sources {
        f.set_dist(v, 1);
    }
    let mut head = 0;
    while head < sources.len() {
        let v = sources[head];
        head += 1;
        let d = f.dist(v) as u32;
        if d >= r {
            continue;
        }
        for ((p, i), o) in f.around(v, &near).into_iter().zip(near) {
            let page = &mut f.pages[p];
            if page.depth[i] != 0 && page.dist[i] == 0 {
                page.dist[i] = (d + 1) as u8;
                sources.push(v + o);
            }
        }
    }
    // 4. Candidates past their reach.
    for &v in &queue {
        if f.depth(v) as u32 > r + 1 {
            continue;
        }
        let reach = f.cell(v);
        let d = f.dist(v);
        if d == 0 || d > reach {
            out.voxels.push(v);
        }
    }
    out.voxels.sort_unstable_by_key(|v| (v.z, v.y, v.x));
    out
}
