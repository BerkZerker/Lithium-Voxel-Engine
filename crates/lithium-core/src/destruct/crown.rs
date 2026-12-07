//! A felled tree takes its crown with it: the leaves a felled piece's
//! wood held join its debris
//! object, so the tree falls whole, and they shed when it strikes
//! something (`foliage/shed.rs`).
//!
//! **Which leaves.** Generated leaf voxels (a material with a
//! `foliage_reach`, without the structure byte's built bit: placed
//! leaves stay where they were put) counted in 26-neighbour steps
//! through leaves from wood: a leaf goes
//! with the piece whose wood is nearest, at most [`crown_reach`] steps,
//! and stays when wood that stays in the world (the stump, a neighbour's
//! trunk) is as near or nearer. A canopy grown together splits between
//! its trees, and foliage far from any wood is never reached. Two breadth-first walks: from the felled wood to
//! twice the reach, noting the leaves next to wood that stays, then from
//! those through the leaves the first walk found, to the reach (the
//! exactness argument of `simulation-math.md` §9c).
//!
//! Runs on the main thread right after [`World::fell_tall`] (the same
//! world, the plan's writes laid over it), so every machine joins the
//! same leaves and the history's snapshot covers them.

use std::collections::{HashMap, VecDeque};
use std::hash::BuildHasherDefault;

use glam::IVec3;

use super::DestroyPlan;
use crate::attr::StructureByte;
use crate::brick::Brick;
use crate::command::restore::loaded;
use crate::consts::{brick_coord, brick_index_v};
use crate::foliage::search::BrickHasher;
use crate::object::MAX_OBJECT_VOXELS;
use crate::world::World;

/// Steps through leaves from a felled piece's wood within which its
/// leaves go with it, when no leaf material's `foliage_reach` is larger
/// (3 m, past the farthest leaf of a generated crown).
pub const CROWN_REACH: u8 = 48;

/// Most leaf voxels the walks visit; past it no crown joins (the leaves
/// stay as they did before).
pub const MAX_CROWN_VISITS: usize = 1 << 18;

/// What a voxel is to the walks.
const OTHER: u8 = 0;
const LEAF: u8 = 1;
const WOOD_STAYS: u8 = 2;
const WOOD_FELLED: u8 = 3;

/// The crown reach for `world`'s materials: [`CROWN_REACH`] or the
/// largest leaf `foliage_reach`.
pub fn crown_reach(world: &World) -> u8 {
    let mut r = CROWN_REACH;
    for id in 1..=255u8 {
        if is_leaf(world, id) {
            r = r.max(world.materials.physics(id).foliage_reach);
        }
    }
    r.min(120)
}

fn is_leaf(world: &World, m: u8) -> bool {
    m != 0 && world.materials.physics(m).foliage_reach > 0
}

/// One storage brick as the plan leaves it, with the walks' marks.
struct Page {
    brick: Brick,
    cell: [u8; 512],
    /// Steps from the felled wood (0: not reached).
    near: [u8; 512],
    /// The piece whose wood is nearest.
    owner: [u16; 512],
    /// Steps from wood that stays (0: not reached).
    stay: [u8; 512],
}

struct Field<'a> {
    world: &'a World,
    plan: &'a DestroyPlan,
    index: HashMap<IVec3, u32, BuildHasherDefault<BrickHasher>>,
    pages: Vec<Page>,
}

impl Field<'_> {
    /// The page of voxel `v`'s brick and `v`'s index in it.
    fn at(&mut self, v: IVec3) -> (usize, usize) {
        let b = v >> 3i32;
        let i = brick_index_v((v & 7).as_uvec3());
        let n = self.pages.len();
        let p = *self.index.entry(b).or_insert(n as u32) as usize;
        if p == n {
            let brick = match self
                .plan
                .writes
                .bricks
                .binary_search_by_key(&(b.z, b.y, b.x), |(g, _)| (g.z, g.y, g.x))
            {
                Ok(j) => self.plan.writes.bricks[j].1,
                Err(_) if loaded(self.world, 0, b >> 3i32) => self.world.expand_brick(
                    self.world
                        .brick_ref(0, b >> 3i32, brick_index_v((b & 7).as_uvec3())),
                ),
                // What the walks cannot see holds what touches it.
                Err(_) => {
                    self.pages.push(Page {
                        brick: bytemuck::Zeroable::zeroed(),
                        cell: [WOOD_STAYS; 512],
                        near: [0; 512],
                        owner: [0; 512],
                        stay: [0; 512],
                    });
                    return (p, i);
                }
            };
            let mut cell = [OTHER; 512];
            for (c, &m) in cell.iter_mut().zip(brick.voxels.iter()) {
                *c = if is_leaf(self.world, m) {
                    LEAF
                } else if self.world.holds_foliage(m) {
                    WOOD_STAYS
                } else {
                    OTHER
                };
            }
            if let Some(bytes) = self.world.structure_layer.page(b) {
                for (c, &byte) in cell.iter_mut().zip(bytes.iter()) {
                    if *c == LEAF && StructureByte(byte).is_built() {
                        *c = OTHER;
                    }
                }
            }
            self.pages.push(Page {
                brick,
                cell,
                near: [0; 512],
                owner: [0; 512],
                stay: [0; 512],
            });
        }
        (p, i)
    }
}

/// The 26 neighbour offsets, z, y, x from -1 to 1.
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

impl World {
    /// Join to each of `plan`'s debris pieces that holds tree wood the
    /// leaves only it held (see the module docs): they leave the world
    /// in the plan's writes and go into the piece. A piece the leaves
    /// would make longer than an object may be keeps none. Returns the
    /// leaves joined.
    pub(crate) fn join_crowns(&self, plan: &mut DestroyPlan) -> u32 {
        let felled: Vec<(usize, IVec3)> = plan
            .debris
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.voxels
                    .iter()
                    .filter(|(_, m)| self.holds_foliage(*m))
                    .map(move |&(v, _)| (i, v))
            })
            .collect();
        if felled.is_empty() {
            return 0;
        }
        let reach = crown_reach(self);
        let dirs = neighbours();
        let mut f = Field {
            world: self,
            plan,
            index: HashMap::default(),
            pages: Vec::new(),
        };
        // The felled wood is air in the writes: mark it.
        for &(i, v) in &felled {
            let (p, vi) = f.at(v);
            f.pages[p].cell[vi] = WOOD_FELLED;
            f.pages[p].owner[vi] = i as u16;
        }
        // Walk 1: from the felled wood through leaves, to twice the reach.
        let mut queue: VecDeque<(IVec3, u8, u16)> = VecDeque::new();
        let mut seeds: Vec<IVec3> = Vec::new();
        let mut visited = 0usize;
        for &(i, v) in &felled {
            for d in dirs {
                let n = v + d;
                let (p, vi) = f.at(n);
                let pg = &mut f.pages[p];
                if pg.cell[vi] == LEAF && pg.near[vi] == 0 {
                    pg.near[vi] = 1;
                    pg.owner[vi] = i as u16;
                    queue.push_back((n, 1, i as u16));
                }
            }
        }
        while let Some((v, d, i)) = queue.pop_front() {
            visited += 1;
            if visited > MAX_CROWN_VISITS {
                log::debug!("crown: gave up past {MAX_CROWN_VISITS} leaves");
                return 0;
            }
            let mut by_stays = false;
            for dir in dirs {
                let n = v + dir;
                let (p, vi) = f.at(n);
                let pg = &mut f.pages[p];
                match pg.cell[vi] {
                    WOOD_STAYS => by_stays = true,
                    LEAF if pg.near[vi] == 0 && d < 2 * reach.min(127) => {
                        pg.near[vi] = d + 1;
                        pg.owner[vi] = i;
                        queue.push_back((n, d + 1, i));
                    }
                    _ => {}
                }
            }
            if by_stays {
                seeds.push(v);
            }
        }
        // Walk 2: from the leaves next to wood that stays, through the
        // leaves walk 1 found, to the reach.
        let mut queue: VecDeque<(IVec3, u8)> = VecDeque::new();
        for &v in &seeds {
            let (p, vi) = f.at(v);
            f.pages[p].stay[vi] = 1;
            queue.push_back((v, 1));
        }
        while let Some((v, d)) = queue.pop_front() {
            if d >= reach {
                continue;
            }
            for dir in dirs {
                let n = v + dir;
                let (p, vi) = f.at(n);
                let pg = &mut f.pages[p];
                if pg.cell[vi] == LEAF && pg.near[vi] != 0 && pg.stay[vi] == 0 {
                    pg.stay[vi] = d + 1;
                    queue.push_back((n, d + 1));
                }
            }
        }
        // Each piece's crown: nearer its wood than any that stays.
        let mut crowns: Vec<Vec<(IVec3, u8)>> = vec![Vec::new(); plan.debris.len()];
        let mut keys: Vec<(IVec3, u32)> = f.index.iter().map(|(&k, &p)| (k, p)).collect();
        keys.sort_unstable_by_key(|(k, _)| (k.z, k.y, k.x));
        for &(k, p) in &keys {
            let pg = &f.pages[p as usize];
            for vi in 0..512 {
                let d = pg.near[vi];
                if pg.cell[vi] != LEAF || d == 0 || d > reach {
                    continue;
                }
                let s = pg.stay[vi];
                if s != 0 && s <= d {
                    continue;
                }
                let m = pg.brick.get_index(vi);
                crowns[pg.owner[vi] as usize].push((k * 8 + brick_coord(vi).as_ivec3(), m));
            }
        }
        // Which crowns fit (an object spans at most 16 m), and the bricks
        // their leaves leave as air.
        let mut accepted: Vec<(usize, Vec<(IVec3, u8)>)> = Vec::new();
        for (i, crown) in crowns.into_iter().enumerate() {
            if crown.is_empty() {
                continue;
            }
            let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
            for &(v, _) in plan.debris[i].voxels.iter().chain(&crown) {
                lo = lo.min(v);
                hi = hi.max(v);
            }
            if (hi - lo).cmpge(IVec3::splat(MAX_OBJECT_VOXELS)).any() {
                log::debug!("crown: piece {i} with its crown would span {}", hi - lo + 1);
                continue;
            }
            accepted.push((i, crown));
        }
        let mut taken: Vec<IVec3> = accepted
            .iter()
            .flat_map(|(_, c)| c.iter().map(|&(v, _)| v))
            .collect();
        taken.sort_unstable_by_key(|v| {
            let b = *v >> 3i32;
            (b.z, b.y, b.x)
        });
        let mut bricks: Vec<(IVec3, Brick)> = Vec::new();
        for group in taken.chunk_by(|a, b| *a >> 3i32 == *b >> 3i32) {
            let b = group[0] >> 3i32;
            let mut brick = f.pages[f.index[&b] as usize].brick;
            for &v in group {
                brick.set_index(brick_index_v((v & 7).as_uvec3()), crate::materials::AIR);
            }
            bricks.push((b, brick));
        }
        drop(f);
        let mut joined = 0;
        for (i, crown) in accepted {
            joined += crown.len() as u32;
            let piece = &mut plan.debris[i];
            piece.voxels.extend(crown);
            piece.voxels.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
            if let Some(p) = plan.prepared.get_mut(i) {
                *p = None;
            }
        }
        for (b, brick) in bricks {
            match plan
                .writes
                .bricks
                .binary_search_by_key(&(b.z, b.y, b.x), |(g, _)| (g.z, g.y, g.x))
            {
                Ok(j) => plan.writes.bricks[j].1 = brick,
                Err(j) => plan.writes.bricks.insert(j, (b, brick)),
            }
        }
        plan.report.crown_leaves += joined;
        joined
    }
}
