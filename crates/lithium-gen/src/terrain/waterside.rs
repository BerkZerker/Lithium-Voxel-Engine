//! Whether a point lies near a lake or a river (the trees' waterside
//! strip). Lakes are cached by cell, as the rivers are
//! ([`super::rivers::RiverCache`]): a lake is a pure function of its cell
//! and the config, so the cache cannot change a world.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use glam::Vec2;

use super::Terrain;
use super::rivers::rivers_in_box;
use super::water::Lake;

/// Cells kept before the cache starts over.
const CACHE_CELLS: usize = 4096;

/// Lakes by cell, computed once. Shared by the generator's workers.
#[derive(Debug, Default)]
pub(crate) struct LakeCache {
    cells: RwLock<LakeCells>,
}

/// A lake cell to its lake, if any.
type LakeCells = BTreeMap<(i32, i32), Option<Arc<Lake>>>;

impl LakeCache {
    fn get(&self, cell: (i32, i32), make: impl FnOnce() -> Option<Lake>) -> Option<Arc<Lake>> {
        if let Ok(map) = self.cells.read()
            && let Some(l) = map.get(&cell)
        {
            return l.clone();
        }
        let l = make().map(Arc::new);
        if let Ok(mut map) = self.cells.write() {
            if map.len() >= CACHE_CELLS {
                map.clear();
            }
            map.insert(cell, l.clone());
        }
        l
    }
}

impl Terrain {
    /// Whether `(x, z)` lies within `r` metres of a lake's bank or a
    /// river's (its channel or bank).
    pub fn near_water(&self, x: f32, z: f32, r: f32) -> bool {
        let w = &self.water;
        let p = Vec2::new(x, z);
        if w.lakes_per_km2 > 0 {
            let (reach, cell) = (w.max_lake_reach() + r, w.lake_cell());
            let c0 = ((p - reach) / cell).floor().as_ivec2();
            let c1 = ((p + reach) / cell).floor().as_ivec2();
            for cz in c0.y..=c1.y {
                for cx in c0.x..=c1.x {
                    let lake = self.lakes.get((cx, cz), || {
                        Lake::for_cell(&self.fields, w, &self.collapse, self.seed, cx, cz)
                    });
                    if lake.is_some_and(|l| l.blocks(x, z, r)) {
                        return true;
                    }
                }
            }
        }
        if w.rivers.rivers_per_km2 > 0 {
            let (lo, hi) = (p - r, p + r);
            let mut rivers = Vec::new();
            rivers_in_box(
                &self.fields,
                w,
                &self.collapse,
                self.seed,
                &self.rivers,
                lo,
                hi,
                &mut rivers,
            );
            let mut segs = Vec::new();
            for river in &rivers {
                river.segments_in_box(lo, hi, &mut segs);
                if river.blocks(&segs, x, z, r) {
                    return true;
                }
            }
        }
        false
    }
}
