//! `patterns.toml` of a content pack: the placement patterns a player can
//! lay, each an instance of an engine family with its parameters and
//! default materials (by name, in slot order).
//!
//! ```toml
//! [[pattern]]
//! name = "brick_running"
//! family = "masonry"        # masonry, stone, plank or pane
//! bond = "running"          # masonry: running, stack or flemish
//! brick = [8, 4, 4]         # masonry: length, height, depth (voxels)
//! mortar = 1                # masonry, stone: joint voxels (0: dry)
//! materials = ["brick", "mortar"]
//!
//! [[pattern]]
//! name = "stone_wall"
//! family = "stone"
//! cell = 6                  # stone: cell edge (voxels, 2-64)
//! materials = ["stone", "mortar"]
//!
//! [[pattern]]
//! name = "plank_floor"
//! family = "plank"
//! width = 4                 # plank: board width, thickness, gap (voxels)
//! thickness = 1
//! gap = 0
//! layout = "floor"          # plank: floor or wall
//! materials = ["plank"]
//!
//! [[pattern]]
//! name = "glass_pane"
//! family = "pane"
//! tile = [4, 4]             # pane: tile width, height (voxels)
//! thickness = 1
//! joint = 0                 # pane: came between tiles (voxels)
//! materials = ["glass"]     # tile, then joint when joint > 0
//! ```
//!
//! Missing parameters take the defaults shown; a parameter of another
//! family, an unknown field or material is an error. Material slots:
//! masonry and stone `[piece, mortar]`, plank `[plank]`, pane `[tile,
//! joint]`.

use std::sync::Arc;

use glam::{IVec2, IVec3};
use serde::Deserialize;
use thiserror::Error;

use super::MAX_PATTERN_MATERIALS;
use super::families::{Bond, Masonry, Pane, Plank, PlankLayout, Stone};
use super::pattern::SharedPattern;
use crate::materials::MaterialRegistry;

/// Why a patterns file was refused.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum PatternFileError {
    /// Not valid TOML or the wrong shape.
    #[error("patterns.toml: {0}")]
    Parse(String),
    /// An entry is inconsistent.
    #[error("patterns.toml: {name:?}: {reason}")]
    Invalid {
        /// The pattern.
        name: String,
        /// Why.
        reason: String,
    },
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    pattern: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    family: String,
    #[serde(default)]
    materials: Vec<String>,
    bond: Option<String>,
    brick: Option<[i32; 3]>,
    mortar: Option<i32>,
    cell: Option<i32>,
    width: Option<i32>,
    thickness: Option<i32>,
    gap: Option<i32>,
    layout: Option<String>,
    tile: Option<[i32; 2]>,
    joint: Option<i32>,
}

impl Entry {
    /// The fields set, by name, for the "applies to" check.
    fn set_fields(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        let mut f = |set: bool, name| {
            if set {
                out.push(name);
            }
        };
        f(self.bond.is_some(), "bond");
        f(self.brick.is_some(), "brick");
        f(self.mortar.is_some(), "mortar");
        f(self.cell.is_some(), "cell");
        f(self.width.is_some(), "width");
        f(self.thickness.is_some(), "thickness");
        f(self.gap.is_some(), "gap");
        f(self.layout.is_some(), "layout");
        f(self.tile.is_some(), "tile");
        f(self.joint.is_some(), "joint");
        out
    }
}

/// Parse `patterns.toml`, naming materials through `materials`. Returns
/// the patterns in file order (register them on
/// [`crate::World::patterns`] before the first step).
pub fn patterns_from_toml(
    text: &str,
    materials: &MaterialRegistry,
) -> Result<Vec<SharedPattern>, PatternFileError> {
    let file: File = toml::from_str(text).map_err(|e| PatternFileError::Parse(e.to_string()))?;
    let mut out: Vec<SharedPattern> = Vec::with_capacity(file.pattern.len());
    for e in file.pattern {
        let bad = |reason: String| PatternFileError::Invalid {
            name: e.name.clone(),
            reason,
        };
        if out.iter().any(|p| p.name() == e.name) {
            return Err(bad("named twice".into()));
        }
        let allowed: &[&str] = match e.family.as_str() {
            "masonry" => &["bond", "brick", "mortar"],
            "stone" => &["cell", "mortar"],
            "plank" => &["width", "thickness", "gap", "layout"],
            "pane" => &["tile", "thickness", "joint"],
            f => return Err(bad(format!("unknown family {f:?}"))),
        };
        if let Some(f) = e.set_fields().into_iter().find(|f| !allowed.contains(f)) {
            return Err(bad(format!(
                "{f} does not apply to the {} family",
                e.family
            )));
        }
        if e.materials.len() > MAX_PATTERN_MATERIALS {
            return Err(bad(format!("more than {MAX_PATTERN_MATERIALS} materials")));
        }
        let mut mats = [0u8; MAX_PATTERN_MATERIALS];
        for (slot, name) in e.materials.iter().enumerate() {
            mats[slot] = materials
                .id_of(name)
                .filter(|&m| m != 0)
                .ok_or_else(|| bad(format!("unknown material {name:?}")))?;
        }
        let name = e.name.clone();
        let pattern: SharedPattern = match e.family.as_str() {
            "masonry" => {
                let bond = match e.bond.as_deref().unwrap_or("running") {
                    "running" => Bond::Running,
                    "stack" => Bond::Stack,
                    "flemish" => Bond::Flemish,
                    b => return Err(bad(format!("unknown bond {b:?}"))),
                };
                let brick = IVec3::from_array(e.brick.unwrap_or([8, 4, 4]));
                let mortar = e.mortar.unwrap_or(1);
                if brick.min_element() < 1 || mortar < 0 {
                    return Err(bad("brick sides at least 1, mortar at least 0".into()));
                }
                Arc::new(Masonry::new(name, brick, mortar, bond, mats))
            }
            "stone" => {
                let (cell, mortar) = (e.cell.unwrap_or(6), e.mortar.unwrap_or(1));
                if !(2..=64).contains(&cell) || mortar < 0 {
                    return Err(bad("cell 2-64 voxels, mortar at least 0".into()));
                }
                Arc::new(Stone {
                    name,
                    cell,
                    mortar,
                    materials: mats,
                })
            }
            "plank" => {
                let layout = match e.layout.as_deref().unwrap_or("floor") {
                    "floor" => PlankLayout::Floor,
                    "wall" => PlankLayout::Wall,
                    l => return Err(bad(format!("unknown layout {l:?}"))),
                };
                let p = Plank {
                    name,
                    width: e.width.unwrap_or(4),
                    thickness: e.thickness.unwrap_or(1),
                    gap: e.gap.unwrap_or(0),
                    layout,
                    materials: mats,
                };
                if p.width < 1 || p.thickness < 1 || p.gap < 0 {
                    return Err(bad("width and thickness at least 1, gap at least 0".into()));
                }
                Arc::new(p)
            }
            _ => {
                let p = Pane {
                    name,
                    tile: IVec2::from_array(e.tile.unwrap_or([4, 4])),
                    thickness: e.thickness.unwrap_or(1),
                    joint: e.joint.unwrap_or(0),
                    materials: mats,
                };
                if p.tile.min_element() < 1 || p.thickness < 1 || p.joint < 0 {
                    return Err(bad("tile and thickness at least 1, joint at least 0".into()));
                }
                Arc::new(p)
            }
        };
        if e.materials.len() < pattern.material_slots() {
            return Err(bad(format!(
                "needs {} materials, has {}",
                pattern.material_slots(),
                e.materials.len()
            )));
        }
        out.push(pattern);
    }
    Ok(out)
}
