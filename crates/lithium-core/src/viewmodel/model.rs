//! Small voxel models for the held view (`docs/systems/view-model.md`
//! "The file"): a dense grid of palette indices built from boxes.

use glam::{UVec3, Vec3};
use serde::Deserialize;

/// Largest edge of a model's grid, voxels (the GPU walk's step bound is
/// three times this: `VIEW_MODEL_MAX_EDGE` in `common.wgsl`).
pub const MAX_MODEL_EDGE: u32 = 64;
/// Most materials one model names (palette indices are bytes, 0 empty).
pub const MAX_MODEL_MATERIALS: usize = 255;

/// One box of a model as written: voxels `min..max` (exclusive) of
/// `material`, by name; `""` carves the box out again. Later boxes
/// overwrite earlier ones.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelBox {
    /// First voxel of the box.
    pub min: [u32; 3],
    /// One past the last voxel.
    pub max: [u32; 3],
    /// Material name in the pack's palette (`""`: empty).
    pub material: String,
}

/// A small voxel model: a grid of `size` voxels, each empty (0) or an
/// index + 1 into `materials` (names in the pack's palette, resolved by
/// whoever draws it), stored `x + y*size.x + z*size.x*size.y` (the
/// engine's linear index convention). Axes: x right, y up (a tool's
/// handle), z towards the front.
#[derive(Debug, Clone, PartialEq)]
pub struct VoxelModel {
    /// Lookup name.
    pub name: String,
    /// Grid size, voxels.
    pub size: UVec3,
    /// The point the model turns about and is held at (the grip), in
    /// voxels from the grid's corner.
    pub pivot: Vec3,
    /// Edge of one voxel in view space, metres.
    pub voxel_m: f32,
    /// Where the model's light comes from (a torch's flame), voxels from
    /// the grid's corner; `None` for a model that gives no light.
    pub light: Option<Vec3>,
    /// The palette: material names, in order of first use.
    pub materials: Vec<String>,
    /// Palette index + 1 per voxel (0: empty).
    pub voxels: Vec<u8>,
}

impl VoxelModel {
    /// The model of `boxes` in a grid of `size` (every value checked;
    /// the message names what is wrong).
    pub fn from_boxes(
        name: &str,
        size: [u32; 3],
        pivot: Vec3,
        voxel_m: f32,
        boxes: &[ModelBox],
    ) -> Result<Self, String> {
        let s = UVec3::from_array(size);
        if s.min_element() == 0 || s.max_element() > MAX_MODEL_EDGE {
            return Err(format!(
                "model {name:?}: size must be 1..={MAX_MODEL_EDGE} on every axis, not {size:?}"
            ));
        }
        if !(voxel_m.is_finite() && (0.001..=0.25).contains(&voxel_m)) {
            return Err(format!(
                "model {name:?}: voxel_m must be in 0.001..=0.25, not {voxel_m}"
            ));
        }
        if !pivot.is_finite() || pivot.abs().max_element() > 2.0 * MAX_MODEL_EDGE as f32 {
            return Err(format!("model {name:?}: pivot {pivot} is out of range"));
        }
        let mut m = Self {
            name: name.to_owned(),
            size: s,
            pivot,
            voxel_m,
            light: None,
            materials: Vec::new(),
            voxels: vec![0; (s.x * s.y * s.z) as usize],
        };
        for b in boxes {
            let (lo, hi) = (UVec3::from_array(b.min), UVec3::from_array(b.max));
            if hi.cmpgt(s).any() || lo.cmpge(hi).any() {
                return Err(format!(
                    "model {name:?}: box {:?}..{:?} must be non-empty and inside {size:?}",
                    b.min, b.max
                ));
            }
            let v = m.palette_index(&b.material)?;
            for z in lo.z..hi.z {
                for y in lo.y..hi.y {
                    for x in lo.x..hi.x {
                        let i = m.index(UVec3::new(x, y, z));
                        m.voxels[i] = v;
                    }
                }
            }
        }
        Ok(m)
    }

    /// The voxel value (0 empty, palette index + 1) for `material`,
    /// adding it to the palette on first use.
    fn palette_index(&mut self, material: &str) -> Result<u8, String> {
        if material.is_empty() {
            return Ok(0);
        }
        let i = match self.materials.iter().position(|n| n == material) {
            Some(i) => i,
            None => {
                if self.materials.len() == MAX_MODEL_MATERIALS {
                    return Err(format!(
                        "model {:?}: more than {MAX_MODEL_MATERIALS} materials",
                        self.name
                    ));
                }
                self.materials.push(material.to_owned());
                self.materials.len() - 1
            }
        };
        Ok(i as u8 + 1)
    }

    /// The linear index of voxel `p` (inside the grid).
    pub fn index(&self, p: UVec3) -> usize {
        (p.x + p.y * self.size.x + p.z * self.size.x * self.size.y) as usize
    }

    /// The voxel at `p` (0 empty or outside, else palette index + 1).
    pub fn get(&self, p: UVec3) -> u8 {
        if p.cmpge(self.size).any() {
            return 0;
        }
        self.voxels[self.index(p)]
    }

    /// Number of filled voxels.
    pub fn filled(&self) -> usize {
        self.voxels.iter().filter(|&&v| v != 0).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(min: [u32; 3], max: [u32; 3], material: &str) -> ModelBox {
        ModelBox {
            min,
            max,
            material: material.into(),
        }
    }

    #[test]
    fn boxes_fill_overwrite_and_carve() {
        let boxes = [
            b([0, 0, 0], [2, 4, 1], "wood"),
            b([0, 3, 0], [3, 4, 1], "iron"),
            b([1, 0, 0], [2, 1, 1], ""),
        ];
        let m = VoxelModel::from_boxes("t", [3, 4, 1], Vec3::ZERO, 0.02, &boxes).unwrap();
        assert_eq!(m.materials, ["wood", "iron"]);
        assert_eq!(m.get(UVec3::new(0, 0, 0)), 1);
        assert_eq!(m.get(UVec3::new(1, 0, 0)), 0, "carved");
        assert_eq!(m.get(UVec3::new(2, 3, 0)), 2, "iron over the end");
        assert_eq!(m.get(UVec3::new(1, 3, 0)), 2);
        assert_eq!(m.get(UVec3::new(2, 0, 0)), 0);
        assert_eq!(m.get(UVec3::new(9, 0, 0)), 0, "outside");
        assert_eq!(m.filled(), 2 * 4 - 1 + 1);
        // The linear index convention: x + y*sx + z*sx*sy.
        assert_eq!(m.index(UVec3::new(1, 2, 0)), 1 + 2 * 3);
    }

    #[test]
    fn bad_models_are_refused() {
        let ok = [b([0, 0, 0], [1, 1, 1], "wood")];
        let e = |size, voxel_m, boxes: &[ModelBox]| {
            VoxelModel::from_boxes("t", size, Vec3::ZERO, voxel_m, boxes).unwrap_err()
        };
        assert!(e([0, 1, 1], 0.02, &ok).contains("size"));
        assert!(e([65, 1, 1], 0.02, &ok).contains("size"));
        assert!(e([1, 1, 1], 0.0, &ok).contains("voxel_m"));
        assert!(e([1, 1, 1], 0.02, &[b([0, 0, 0], [2, 1, 1], "wood")]).contains("inside"));
        assert!(e([1, 1, 1], 0.02, &[b([0, 0, 0], [0, 1, 1], "wood")]).contains("non-empty"));
    }
}
