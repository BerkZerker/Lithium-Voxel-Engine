//! The kiln custom command: a game's own world change through the
//! command path.

use glam::IVec3;
use lithium_core::prelude::*;

use crate::Clay;

/// The command's stable name (recordings map ids by it).
pub const KILN: &str = "mod_kiln";

/// Largest kiln radius, voxels.
const MAX_RADIUS: u32 = 48;

/// Fires every wet clay voxel within a radius at once. Payload: the
/// centre voxel (three `i32`) and the radius in voxels (`u32`).
#[derive(Debug, Clone, Copy)]
pub struct Kiln {
    /// The mod's materials.
    pub clay: Clay,
}

impl Kiln {
    /// The command that fires the clay within `radius` voxels of voxel
    /// `centre`, for `world`'s registry (`None` if the kiln is not
    /// registered there).
    pub fn command(world: &World, centre: IVec3, radius: u32) -> Option<CommandKind> {
        let payload = Payload::new().ivec3(centre).u32(radius).finish();
        world.commands.command(KILN, payload)
    }
}

impl CommandHandler for Kiln {
    fn name(&self) -> &str {
        KILN
    }

    fn apply(&self, world: &mut World, payload: &[u8]) -> Result<u64, CommandError> {
        let mut r = PayloadReader::new(payload);
        let (centre, radius) = (r.ivec3()?, r.u32()?);
        if radius == 0 || radius > MAX_RADIUS || !r.is_empty() {
            return Err(CommandError::Invalid("kiln payload"));
        }
        // Refuse whole: every level 0 chunk it touches must be loaded.
        let rm = radius as f32 / 16.0;
        let ball = Edit::Sphere {
            center: (centre.as_dvec3() + 0.5) / 16.0,
            radius: rm,
            material: 0,
        };
        if !world.edit_region_loaded(&ball) {
            return Err(CommandError::Unloaded);
        }
        let ri = radius as i32;
        let (b0, b1): (IVec3, IVec3) = ((centre - ri) >> 3i32, (centre + ri) >> 3i32);
        let mut changed = Vec::new();
        let mut fired = 0u64;
        for bz in b0.z..=b1.z {
            for by in b0.y..=b1.y {
                for bx in b0.x..=b1.x {
                    let gb = IVec3::new(bx, by, bz);
                    let index = brick_index_v((gb & 7).as_uvec3());
                    let wet = self.clay.wet;
                    let to = self.clay.fired;
                    let wrote = world.edit_brick(0, gb >> 3i32, index, |b| {
                        for i in 0..BRICK_VOXELS {
                            let v = gb * 8
                                + IVec3::new(i as i32 & 7, (i as i32 >> 3) & 7, i as i32 >> 6);
                            if b.get_index(i) == wet && (v - centre).length_squared() <= ri * ri {
                                b.set_index(i, to);
                                fired += 1;
                            }
                        }
                    })?;
                    if wrote {
                        changed.push(gb);
                    }
                }
            }
        }
        // Coarser levels follow (the any-rule), as for every command.
        world.propagate_changed(changed)?;
        Ok(fired)
    }
}

impl From<Clay> for Kiln {
    fn from(clay: Clay) -> Self {
        Self { clay }
    }
}
