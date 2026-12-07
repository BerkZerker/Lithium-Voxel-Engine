//! A boulder's rock: one noise-eroded ellipsoid of a boulder or outcrop
//! ([`super::props`]), filled down to the ground in the strata's rock
//! bands with gravel speckles and moss on its top.

use glam::{IVec3, Vec3};

use super::Terrain;
use super::columns::ColumnGrid;
use super::flora::top_voxel;
use super::props::{BOULDER_EROSION, BOULDER_FILL, PropMaterials, SPECKLE_SALT};
use super::raster::Raster;
use crate::hash::{hash3, unit, value2};

/// One rock ellipsoid of a boulder or outcrop.
pub(super) struct Rock {
    pub(super) centre: Vec3,
    pub(super) r: Vec3,
    pub(super) noise: u32,
    pub(super) mossy: bool,
    pub(super) warp: f32,
}

impl Rock {
    /// Fill the eroded ellipsoid down to the surface (never floating),
    /// at most [`BOULDER_FILL`] below it: rock bands by height with gravel
    /// speckles, moss on the top voxel of each column when mossy.
    pub(super) fn raster(
        &self,
        rs: &mut Raster<'_>,
        cols: &ColumnGrid,
        t: &Terrain,
        mats: PropMaterials,
    ) {
        let (c, r) = (self.centre, self.r);
        let kmax = BOULDER_EROSION;
        for vz in rs.range(c.z - r.z * kmax, c.z + r.z * kmax, 2) {
            let z = rs.centre(vz);
            let dz = (z - c.z) / r.z;
            for vx in rs.range(c.x - r.x * kmax, c.x + r.x * kmax, 0) {
                let x = rs.centre(vx);
                let dx = (x - c.x) / r.x;
                let k = 1.0 + 0.3 * (0.5 - value2(self.noise, x * 2.2, z * 2.2));
                let rem = k * k - dx * dx - dz * dz;
                if rem <= 0.0 {
                    continue;
                }
                let half = r.y * rem.sqrt();
                let lump = 1.0 + 0.2 * (value2(self.noise ^ 1, x * 3.5, z * 3.5) - 0.5);
                let top = c.y + half * lump;
                let col = cols.at(vx - rs.base.x, vz - rs.base.z);
                let ground = (top_voxel(col.h, rs.vs) as f32 + 0.5) * rs.vs;
                let bottom = (c.y - half).min(ground).max(c.y - r.y - BOULDER_FILL);
                let span = rs.range(bottom, top, 1);
                // The boulder's own top voxel, not the chunk's last row
                // (a boulder through a chunk's top wore a band of moss
                // there).
                let last = (top / rs.vs - 0.5).floor() as i32;
                for vy in span {
                    let v = IVec3::new(vx, vy, vz);
                    let m = if self.mossy && vy == last {
                        mats.moss
                    } else if unit(hash3(rs.seed ^ SPECKLE_SALT, vx >> 1, vy >> 1, vz >> 1)) < 0.1 {
                        mats.speckle
                    } else {
                        t.strata.band(rs.centre(vy), self.warp)
                    };
                    rs.solid(v, m);
                }
            }
        }
    }
}
