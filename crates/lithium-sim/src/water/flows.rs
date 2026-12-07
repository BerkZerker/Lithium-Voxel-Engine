//! The rivers' surface flow layer, written for the shader (presentation;
//! water.md "Lips, rivers and still bakes").

use std::collections::BTreeMap;

use lithium_core::World;
use rayon::prelude::*;

use super::WaterSim;
use crate::state::{BrickKey, brick_key, brick_of};

/// The entry count past which the per-column cache of the generator's
/// river flows is trimmed: twice the columns of the window, at least
/// 4096. Clearing it outright at a fixed 4096 recomputed every column each
///       time the window moved once it held more.
fn cache_cap(columns: usize) -> usize {
    (2 * columns).max(4096)
}

/// One chunk column's river flow pages (brick, encoded flow per voxel),
/// in brick key order.
pub(crate) type FlowPages = Vec<(BrickKey, Box<[u16; 512]>)>;

impl WaterSim {
    /// Write the river surface flow of the chunk columns of the level 0
    /// window to the world's display layer (presentation: the shader's
    /// flow scroll).
    pub(super) fn write_flows(&mut self, world: &mut World, pool: &rayon::ThreadPool) {
        let Some(growth) = self.growth.clone() else {
            return;
        };
        let l = &world.levels[0];
        let (lo, hi) = (l.origin, l.origin + l.dims.as_ivec3() - 1);
        let columns: Vec<(i32, i32)> = (lo.z..=hi.z)
            .flat_map(|z| (lo.x..=hi.x).map(move |x| (z, x)))
            .collect();
        if self.flow_cache.len() > cache_cap(columns.len()) {
            self.flow_cache
                .retain(|&(cz, cx), _| (lo.z..=hi.z).contains(&cz) && (lo.x..=hi.x).contains(&cx));
        }
        // A column's pages are built once (rebuilding all pages in reach
        // every step cost ~4 ms per chunk step), the new ones on
        // the pool (a 128 m reach's 4, 489 at a cold start took 38 ms on
        // the main thread). Presentation only.
        let missing: Vec<(i32, i32)> = columns
            .iter()
            .copied()
            .filter(|c| !self.flow_cache.contains_key(c))
            .collect();
        let build = |&(cz, cx): &(i32, i32)| -> FlowPages {
            let mut pages: BTreeMap<BrickKey, Box<[u16; 512]>> = BTreeMap::new();
            growth.river_flows(cx, cz, &mut |v, flow| {
                let speed = (flow.length() * 50.0).round().clamp(1.0, 255.0) as u16;
                let a = flow.y.atan2(flow.x) / std::f32::consts::TAU;
                let angle = ((a.rem_euclid(1.0) * 256.0).round() as u16) & 0xFF;
                let page = pages
                    .entry(brick_key(v >> 3))
                    .or_insert_with(|| Box::new([0; 512]));
                page[lithium_core::consts::brick_index_v((v & 7).as_uvec3())] = angle | speed << 8;
            });
            pages.into_iter().collect()
        };
        // A chunk step's row (27-69 columns) stays on this thread: on the
        // pool it waited for busy threads under load (lakerun's p99).
        let built: Vec<FlowPages> = if missing.len() >= 128 {
            pool.install(|| missing.par_iter().map(build).collect())
        } else {
            missing.iter().map(build).collect()
        };
        self.flow_cache.extend(missing.into_iter().zip(built));
        for c in columns {
            let Some(pages) = self.flow_cache.get(&c) else {
                continue;
            };
            for (k, page) in pages.iter() {
                if crate::state::loaded(world, brick_of(k) >> 3) {
                    world.set_water_flow(brick_of(k), page);
                }
            }
        }
    }
}
