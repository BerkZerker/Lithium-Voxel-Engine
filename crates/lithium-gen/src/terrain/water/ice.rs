//! Frozen lakes (frozen tarns): a lake whose cell's biome names a
//! `lake_ice` keeps its water under a sheet of that material at its
//! surface, `lake_ice_cm` thick and at least one voxel at every level, so
//! it reads as ice from afar too.

use glam::{IVec3, Vec2};

use super::WaterGrid;
use crate::builder::ChunkBuilder;

impl WaterGrid {
    /// Turn the top of the frozen lakes' water in the chunk at `base`
    /// into their ice (after [`WaterGrid::fill`]). A column is frozen
    /// when its surface is a frozen lake's level within the lake's reach
    /// (lakes never overlap; its outlet freezes with it).
    pub fn freeze(&self, base: IVec3, vs: f32, water: u8, out: &mut ChunkBuilder) {
        if !self.lakes.iter().any(|l| l.ice.0 != 0) {
            return;
        }
        for lz in 0..64 {
            for lx in 0..64 {
                let Some(t) = self.top(lx, lz) else {
                    continue;
                };
                let p = Vec2::new(
                    ((base.x + lx) as f32 + 0.5) * vs,
                    ((base.z + lz) as f32 + 0.5) * vs,
                );
                let Some(l) = self.lakes.iter().find(|l| {
                    l.ice.0 != 0
                        && l.level == t
                        && (p - l.centre).length_squared() < l.extent() * l.extent()
                }) else {
                    continue;
                };
                // Voxels whose centre lies in [t - thickness, t).
                let thick = l.ice.1.max(vs);
                let start = ((t - thick) / vs - 0.5).ceil() as i32;
                let end = (t / vs - 0.5).ceil() as i32;
                for gy in start.max(base.y)..end.min(base.y + 64) {
                    let (x, y, z) = (lx as u32, (gy - base.y) as u32, lz as u32);
                    if out.get(x, y, z) == water {
                        out.set(x, y, z, l.ice.0);
                    }
                }
            }
        }
    }
}
