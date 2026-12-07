//! The wear's GPU copy: a `u32` attribute layer, [`WEAR_LAYER`],
//! holding each worn voxel's [`wear_value`], which the primary pass
//! draws (`material.wgsl` `wear_albedo`) via one shader path whose style
//! is chosen per material class: thin dark cracks on solid materials,
//! chipped speckle on loose ones (soil and foliage tool classes: sand,
//! snow, gravel, leaves). Display only,
//! like the water's levels: derived from [`World::wear`] after every
//! command and every fade, never hashed or saved. The layer is
//! registered on the first wear, so a world nobody has hit has none and
//! renders as before.

use super::material::{MaterialPhysics, ToolClass};
use crate::attr::brick_key;
use crate::consts::{BRICK_VOXELS, brick_index_v};
use crate::world::World;

/// Name of the wear's GPU attribute layer.
pub const WEAR_LAYER: &str = "wear";

/// Bit of a [`wear_value`] whose material chips instead of cracking
/// (`common.wgsl` `WEAR_SPECKLE`).
pub const WEAR_SPECKLE: u32 = 1 << 8;

/// The GPU value of wear `w` on a material of toughness `t`: its share
/// of `t` in 1..=255, 0 for none.
pub fn wear_share(w: u8, t: u8) -> u32 {
    if w == 0 {
        return 0;
    }
    let t = t.max(1) as u32;
    ((w as u32 * 255 + t / 2) / t).clamp(1, 255)
}

/// The GPU value of wear `w` on a material of physics `p`: its
/// [`wear_share`], with [`WEAR_SPECKLE`] for a loose material (tool class
/// soil or foliage); 0 for none.
pub fn wear_value(w: u8, p: &MaterialPhysics) -> u32 {
    let share = wear_share(w, p.toughness);
    let loose = matches!(p.tool_class(), ToolClass::Soil | ToolClass::Foliage);
    if share != 0 && loose {
        share | WEAR_SPECKLE
    } else {
        share
    }
}

impl World {
    /// The GPU attribute layer of the wear, once anything was worn.
    pub fn wear_gpu_layer(&self) -> Option<crate::attr::AttrLayerId> {
        self.wear.gpu
    }

    /// Write the GPU copy of every brick whose wear changed since the
    /// last call. A brick the attribute set refuses (its chunk left, the
    /// pages are full, it emptied) keeps what it had; nothing about it is
    /// state.
    pub(crate) fn mirror_wear(&mut self) {
        if self.wear.gpu_dirty.is_empty() {
            return;
        }
        let dirty = std::mem::take(&mut self.wear.gpu_dirty);
        let mut values: Vec<(usize, u32)> = Vec::with_capacity(BRICK_VOXELS);
        for k in dirty {
            let key = brick_key(&k);
            let page = self.wear.page(key).copied();
            let layer = match (self.wear.gpu, page) {
                (Some(l), _) => l,
                (None, None) => continue,
                (None, Some(_)) => match self.register_attribute_layer(WEAR_LAYER) {
                    Ok(l) => {
                        self.wear.gpu = Some(l);
                        l
                    }
                    Err(e) => {
                        log::debug!("wear: no GPU layer: {e}");
                        return;
                    }
                },
            };
            values.clear();
            match page {
                Some(p) => {
                    let (c, bi) = (key >> 3i32, brick_index_v((key & 7).as_uvec3()));
                    let b = self.expand_brick(self.brick_ref(0, c, bi));
                    for (i, &w) in p.iter().enumerate() {
                        values.push((i, wear_value(w, self.materials.physics(b.voxels[i]))));
                    }
                }
                // Healed: clear what the GPU shows, if it holds a page.
                None if self.attribute(layer, key * 8).is_some() => {
                    values.extend((0..BRICK_VOXELS).map(|i| (i, 0)));
                }
                None => continue,
            }
            if let Err(e) = self.set_attribute_brick(layer, key, &values) {
                log::debug!("wear: GPU page of brick {key}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_is_never_zero_for_wear_and_full_at_toughness() {
        assert_eq!(wear_share(0, 48), 0);
        assert_eq!(wear_share(1, 255), 1);
        assert_eq!(wear_share(12, 48), 64);
        assert_eq!(wear_share(48, 48), 255);
        assert_eq!(wear_share(5, 0), 255);
    }

    #[test]
    fn loose_materials_chip_and_solid_ones_crack() {
        let stone = MaterialPhysics {
            toughness: 48,
            ..MaterialPhysics::default()
        };
        let sand = MaterialPhysics {
            tool: Some(ToolClass::Soil),
            ..stone
        };
        assert_eq!(wear_value(12, &stone), 64);
        assert_eq!(wear_value(12, &sand), 64 | WEAR_SPECKLE);
        assert_eq!(wear_value(0, &sand), 0);
    }
}
