//! The tree cache and the box query: which plants touch a box, grown once
//! per cell and shared by the workers.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use glam::{Vec3, Vec3Swizzles};

use super::super::Terrain;
use super::super::box_cache::box_key;
use super::{SHRUB_REACH, Tree, TreeSet};
use crate::hash::hash2;

/// Grown trees by `(grid, cell x, cell z)` (grid 0: trees, 1: shrubs, 2: closed stands' trees,
/// 3: the coarse stands' trees),
/// shared by the workers: a tree touches many chunks at every level and
/// growing one costs a few hundred hashes. A pure function of the cell,
/// so caching cannot change a world.
#[derive(Debug, Default)]
pub(crate) struct TreeCache {
    shards: [TreeShard; 16],
}

/// One lock's share of the [`TreeCache`]: `(grid, cell x, cell z)` to the
/// cell's plant, if any.
type TreeShard = Mutex<BTreeMap<(u8, i32, i32), Option<Arc<Tree>>>>;

/// Cells kept per shard before it starts over.
const CACHE_PER_SHARD: usize = 1024;

impl TreeCache {
    fn get(&self, key: (u8, i32, i32), make: impl FnOnce() -> Option<Tree>) -> Option<Arc<Tree>> {
        let shard = &self.shards[hash2(key.0 as u32, key.1, key.2) as usize % 16];
        if let Ok(map) = shard.lock()
            && let Some(t) = map.get(&key)
        {
            return t.clone();
        }
        let t = make().map(Arc::new);
        if let Ok(mut map) = shard.lock() {
            if map.len() >= CACHE_PER_SHARD {
                map.clear();
            }
            map.insert(key, t.clone());
        }
        t
    }
}

/// Every cell of a grid of `cell` metres whose plant (within `reach` of
/// its cell) could touch `[lo, hi]`, z-major then x.
fn cells(lo: Vec3, hi: Vec3, cell: f32, reach: f32) -> impl Iterator<Item = (i32, i32)> {
    let c0 = ((lo.x - reach) / cell).floor() as i32;
    let c1 = ((hi.x + reach) / cell).floor() as i32;
    let k0 = ((lo.z - reach) / cell).floor() as i32;
    let k1 = ((hi.z + reach) / cell).floor() as i32;
    (k0..=k1).flat_map(move |cz| (c0..=c1).map(move |cx| (cx, cz)))
}

/// A plant cell: `(grid, cell x, cell z)`, the grids as in [`TreeCache`].
pub(crate) type CellKey = (u8, i32, i32);

/// The plant of `cell`, if any, grown once and shared.
fn plant(t: &Terrain, set: &TreeSet, (grid, cx, cz): CellKey) -> Option<Arc<Tree>> {
    t.tree_cache.get((grid, cx, cz), || match grid {
        0 => Tree::for_cell(t, set, cx, cz),
        1 => Tree::shrub_for_cell(t, set, cx, cz),
        2 => Tree::stand_for_cell(t, set, cx, cz),
        _ => Tree::stand_in_grid(t, set, cx, cz, true),
    })
}

/// Every plant cell whose plant could touch `[lo, hi]` at `lod`, in
/// canonical order: trees, then the closed stands' trees (the coarse
/// stands' at their levels), then shrubs (none past `no_shrubs_from_lod`),
/// each z-major then x.
fn cells_near(set: &TreeSet, lo: Vec3, hi: Vec3, lod: u8) -> impl Iterator<Item = CellKey> {
    let (stand_grid, stand_cell, stand_reach) = if set.coarse_stands(lod) {
        (3, 2.0 * set.stand_cell, 2.0 * set.reach)
    } else {
        (2, set.stand_cell, set.reach)
    };
    let stands = (set.stand_cell > 0.0).then(|| cells(lo, hi, stand_cell, stand_reach));
    let shrubs = set
        .shrubs(lod)
        .then(|| cells(lo, hi, set.shrub_cell, SHRUB_REACH));
    cells(lo, hi, set.tree_cell, set.reach)
        .map(|(x, z)| (0, x, z))
        .chain(
            stands
                .into_iter()
                .flatten()
                .map(move |(x, z)| (stand_grid, x, z)),
        )
        .chain(shrubs.into_iter().flatten().map(|(x, z)| (1, x, z)))
}

/// Whether `tree`'s bounds intersect `[lo, hi]`.
fn meets(tree: &Tree, lo: Vec3, hi: Vec3) -> bool {
    let (a, b) = tree.aabb();
    a.cmple(hi).all() && b.cmpge(lo).all()
}

/// All trees and shrubs whose bounds intersect the box `[lo, hi]`
/// (metres), in canonical order (trees, then shrubs, each z-major then x)
/// so every chunk applies overlapping plants in the same order. Nothing
/// without the `trees` stage.
pub fn trees_in_box(t: &Terrain, lo: Vec3, hi: Vec3, out: &mut Vec<Arc<Tree>>) {
    out.clear();
    let Some(set) = t.trees.as_deref() else {
        return;
    };
    out.extend(
        cells_near(set, lo, hi, 0)
            .filter_map(|c| plant(t, set, c))
            .filter(|p| meets(p, lo, hi)),
    );
}

/// A plant of a chunk column's x-z footprint: its cell and the y range
/// of its bounds.
pub(crate) type ColumnPlant = (CellKey, f32, f32);

/// [`trees_in_box`] for one row of a chunk column: the cells holding a
/// plant within the column's x-z footprint are kept, with the plants'
/// heights, for its other rows, which skip the empty cells (nineteen in
/// twenty) and grow only the plants reaching them. `lod` picks the grids
/// ([`TreeSet::coarse_stands`], [`TreeSet::shrubs`]).
pub(crate) fn trees_in_column(
    t: &Terrain,
    stage: usize,
    lod: u8,
    lo: Vec3,
    hi: Vec3,
    out: &mut Vec<Arc<Tree>>,
) {
    out.clear();
    let Some(set) = t.trees.as_deref() else {
        return;
    };
    // The far levels' grids answer apart from the plain ones.
    let grids = set.coarse_stands(lod) as u32 | (!set.shrubs(lod) as u32) << 1;
    let key = box_key(lo.xz(), hi.xz(), grids as f32, stage);
    if let Some(column) = t.plant_cells.get(&key) {
        out.extend(
            column
                .iter()
                .filter(|&&(_, a, b)| a <= hi.y && b >= lo.y)
                .filter_map(|&(c, _, _)| plant(t, set, c)),
        );
        return;
    }
    let mut column = Vec::new();
    for c in cells_near(set, lo, hi, lod) {
        if let Some(p) = plant(t, set, c) {
            let (a, b) = p.aabb();
            if a.xz().cmple(hi.xz()).all() && b.xz().cmpge(lo.xz()).all() {
                column.push((c, a.y, b.y));
                if a.y <= hi.y && b.y >= lo.y {
                    out.push(p);
                }
            }
        }
    }
    t.plant_cells.put(key, column);
}
