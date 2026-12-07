//! The detached-foliage search of one [`FoliageCheck`] (simulation-math
//! §9c): which foliage near the checked bricks lies farther from wood,
//! in steps through foliage, than its material's reach.
//!
//! 1. **Seeds**: the foliage in the checked bricks and one voxel around
//!    them (where the removed wood was, and what touched it).
//! 2. **Neighbourhood** `E`: a breadth-first walk from the seeds through
//!    foliage (26 neighbours) to depth `2R`, `R` the largest reach. A
//!    foliage voxel `v` at depth at most `R` (the candidates `C`) is held
//!    by a path of at most `R` steps if by any, and every voxel of such a
//!    path lies within `2R` of a seed, so `E` holds all of them.
//! 3. **Wood distance**: a second walk inside `E` from the voxels of `E`
//!    touching wood (distance 1) or an unloaded chunk (what it cannot
//!    see holds), to depth `R`.
//! 4. A candidate whose distance is missing or above its material's
//!    reach is detached.
//!
//! Past [`MAX_FOLIAGE_SEARCH`](super::MAX_FOLIAGE_SEARCH) voxels in `E`
//! the search gives up and detaches nothing (a forest canopy grown
//! together; kept is the safe side). Only lookups go through the hash
//! map; the walks run a layer at a time from seeds in key order, so the
//! result is a function of the world.

mod layers;
#[cfg(test)]
mod walk;

use std::hash::Hasher;

use glam::IVec3;

use super::{FoliageCheck, Tables};
use crate::attr::StructureByte;
use crate::consts::brick_index_v;
use crate::refs::BrickRefKind;
use crate::world::World;

/// What a voxel holds for the search: anything else.
const OTHER: u8 = 0;
/// Wood, or a chunk not loaded: holds foliage. Any other value is foliage
/// that may detach, and its reach.
const HOLDS: u8 = u8::MAX;

/// A hasher for brick coordinates (only looked up, never iterated).
#[derive(Default)]
pub(crate) struct BrickHasher(u64);

impl Hasher for BrickHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u8(b);
        }
    }
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0.rotate_left(21) ^ i as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

/// The search cell of a material of `reach` that is `wood` or not
/// ([`Tables::class`](super::Tables)).
pub(crate) fn class_of(reach: u8, wood: bool) -> u8 {
    if reach > 0 {
        reach
    } else if wood {
        HOLDS
    } else {
        OTHER
    }
}

/// Whether storage brick `b` holds nothing the search reads (no foliage,
/// nothing that holds it), known from its reference alone: an empty
/// brick, or a uniform one of another material, in a resident chunk (a
/// third of a burning forest's pages were such air).
pub(super) fn inert(world: &World, t: &Tables, b: IVec3) -> bool {
    let c = b >> 3;
    world.level0_resident(c)
        && match world
            .brick_ref(0, c, brick_index_v((b & 7).as_uvec3()))
            .kind()
        {
            BrickRefKind::Empty => true,
            BrickRefKind::Uniform(m) => t.class[m as usize] == OTHER,
            BrickRefKind::Pool(_) => false,
        }
}

/// What each voxel of storage brick `b` holds.
fn cells(world: &World, t: &Tables, b: IVec3) -> [u8; 512] {
    let c = b >> 3;
    if !world.level0_resident(c) {
        return [HOLDS; 512];
    }
    let class = |m: u8| t.class[m as usize];
    let mut out = match world
        .brick_ref(0, c, brick_index_v((b & 7).as_uvec3()))
        .kind()
    {
        BrickRefKind::Empty => [OTHER; 512],
        BrickRefKind::Uniform(m) => [class(m); 512],
        BrickRefKind::Pool(i) => world.brick_data(i).voxels.map(class),
    };
    // Placed foliage (the structure byte's built bit: a brush or a
    // placement put it there) stays put and neither detaches nor holds.
    if let Some(page) = world.structure_layer.page(b) {
        for (cell, &byte) in out.iter_mut().zip(page.iter()) {
            if is_foliage(*cell) && StructureByte(byte).is_built() {
                *cell = OTHER;
            }
        }
    }
    out
}

/// The storage bricks the seeds of `regions` (voxel boxes, inclusive) lie
/// in that may hold foliage, in region order then (z, y, x), each with
/// the region's part of it in brick-local voxels (inclusive).
fn seed_bricks<'a>(
    world: &'a World,
    t: &'a Tables,
    regions: &'a [(IVec3, IVec3)],
) -> impl Iterator<Item = (IVec3, IVec3, IVec3)> + 'a {
    regions.iter().flat_map(move |&(lo, hi)| {
        let (blo, bhi) = (lo >> 3i32, hi >> 3i32);
        (blo.z..=bhi.z).flat_map(move |bz| {
            (blo.y..=bhi.y).flat_map(move |by| {
                (blo.x..=bhi.x).filter_map(move |bx| {
                    let gb = IVec3::new(bx, by, bz);
                    let bi = brick_index_v((gb & 7).as_uvec3());
                    let foliage_in = match world.brick_ref(0, gb >> 3, bi).kind() {
                        BrickRefKind::Empty => false,
                        BrickRefKind::Uniform(m) => t.reach[m as usize] > 0,
                        BrickRefKind::Pool(_) => true,
                    };
                    foliage_in
                        .then(|| (gb, (gb * 8).max(lo) - gb * 8, (gb * 8 + 7).min(hi) - gb * 8))
                })
            })
        })
    })
}

/// Whether a voxel holding `cell` is foliage that may detach.
fn is_foliage(cell: u8) -> bool {
    cell != OTHER && cell != HOLDS
}

/// The result of one search.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detached {
    /// The detached voxels, ascending `(z, y, x)`.
    pub voxels: Vec<IVec3>,
    /// Foliage voxels the walk visited (the budget's measure).
    pub visited: usize,
    /// False when the walk passed [`MAX_FOLIAGE_SEARCH`](super::MAX_FOLIAGE_SEARCH) and gave up.
    pub complete: bool,
}

/// Search `check` in `world` (see the module docs).
pub(crate) fn detached(world: &World, t: &Tables, check: &FoliageCheck) -> Detached {
    detached_in(world, t, &[(check.min * 8 - 1, check.max * 8 + 8)])
}

/// Search the storage bricks `bricks` (ascending `(z, y, x)`, no
/// repeats) at once: the detached set is the union of the bricks' own
/// searches, each crown walked once however many of its bricks are named.
pub(crate) fn detached_near(world: &World, t: &Tables, bricks: &[IVec3]) -> Detached {
    let regions: Vec<(IVec3, IVec3)> = bricks.iter().map(|&b| (b * 8 - 1, b * 8 + 8)).collect();
    detached_in(world, t, &regions)
}

/// Search seeded by the foliage in the voxel boxes `regions` (inclusive),
/// a layer at a time. Past
/// [`MAX_FOLIAGE_SEARCH`](super::MAX_FOLIAGE_SEARCH) the queue walk once
/// ran as well, only to give up too: in a burning forest that was half
/// the tick.
fn detached_in(world: &World, t: &Tables, regions: &[(IVec3, IVec3)]) -> Detached {
    if t.max == 0 {
        return Detached {
            complete: true,
            ..Detached::default()
        };
    }
    layers::detached(world, t, regions)
}
