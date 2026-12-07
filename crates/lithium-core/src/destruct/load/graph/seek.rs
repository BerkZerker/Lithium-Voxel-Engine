//! Where a load check looks (see the parent module's docs): the storage
//! bricks near a structure page, and the bricks holding piece or joint
//! voxels that seed the graph.

use glam::IVec3;

use super::Limits;
use super::Source;
use crate::world::World;

/// Whether storage brick `gb` or one of its 26 neighbours has a
/// structure page (a cheap filter before [`seed_bricks`]).
pub(in crate::destruct::load) fn near_page(world: &World, gb: IVec3) -> bool {
    // Its own page first: a written structure's bricks have one.
    world.structure_layer.page(gb).is_some()
        || (-1..=1).any(|z| {
            (-1..=1).any(|y| {
                (-1..=1).any(|x| {
                    world
                        .structure_layer
                        .page(gb + IVec3::new(x, y, z))
                        .is_some()
                })
            })
        })
}

/// Keep the storage bricks of `keys` that [`near_page`] keeps. Many keys
/// close together (a fire's 3,600 bricks a tick: 27 page lookups each
/// took 2-3 ms) read the pages of their box once into a grid.
pub(in crate::destruct::load) fn retain_near_pages(world: &World, keys: &mut Vec<IVec3>) {
    /// Most grid cells per key.
    const CELLS_PER_KEY: i64 = 64;
    let Some(&first) = keys.first() else {
        return;
    };
    let (mut lo, mut hi) = (first, first);
    for &k in keys.iter() {
        lo = lo.min(k);
        hi = hi.max(k);
    }
    let (lo, hi) = (lo - 1, hi + 1);
    let size = hi - lo + 1;
    let cells = size.x as i64 * size.y as i64 * size.z as i64;
    if cells > keys.len() as i64 * CELLS_PER_KEY {
        keys.retain(|&k| near_page(world, k));
        return;
    }
    let index = |b: IVec3| {
        let l = b - lo;
        (l.x + size.x * (l.y + size.y * l.z)) as usize
    };
    let mut paged = vec![false; cells as usize];
    let (clo, chi) = (lo >> 3i32, hi >> 3i32);
    for z in clo.z..=chi.z {
        for y in clo.y..=chi.y {
            for x in clo.x..=chi.x {
                for (gb, _) in world.structure_layer.pages_in(IVec3::new(x, y, z)) {
                    if gb.cmpge(lo).all() && gb.cmple(hi).all() {
                        paged[index(gb)] = true;
                    }
                }
            }
        }
    }
    keys.retain(|&k| {
        (-1..=1).any(|z| (-1..=1).any(|y| (-1..=1).any(|x| paged[index(k + IVec3::new(x, y, z))])))
    });
}

/// Whether a brick of `lo..=hi` (global storage bricks) holds piece or
/// joint voxels: [`seed_bricks`] not empty. The world's own pages are
/// visited chunk by chunk instead of every brick of the box looked up (a
/// fire's checks found none in 16 boxes for 1.5-2 ms).
pub(in crate::destruct::load) fn any_seed(
    src: Source,
    lo: IVec3,
    hi: IVec3,
    limits: &Limits,
) -> bool {
    if src.over.is_some() {
        return !seed_bricks(src, lo, hi, limits).is_empty();
    }
    let layer = &src.world.structure_layer;
    if layer.is_empty() {
        return false;
    }
    let (clo, chi) = (lo >> 3i32, hi >> 3i32);
    for z in clo.z..=chi.z {
        for y in clo.y..=chi.y {
            for x in clo.x..=chi.x {
                let found = layer.pages_in(IVec3::new(x, y, z)).any(|(gb, _)| {
                    gb.cmpge(lo).all() && gb.cmple(hi).all() && src.holds_structure(gb, limits)
                });
                if found {
                    return true;
                }
            }
        }
    }
    false
}

/// Of `lo..=hi` (global storage bricks), those holding piece or joint
/// voxels, ascending `(z, y, x)`.
pub(in crate::destruct::load) fn seed_bricks(
    src: Source,
    lo: IVec3,
    hi: IVec3,
    limits: &Limits,
) -> Vec<IVec3> {
    let mut out = Vec::new();
    if src.is_empty() {
        return out;
    }
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let gb = IVec3::new(x, y, z);
                if src.holds_structure(gb, limits) {
                    out.push(gb);
                }
            }
        }
    }
    out
}
