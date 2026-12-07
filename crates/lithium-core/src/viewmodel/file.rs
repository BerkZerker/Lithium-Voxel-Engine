//! `viewmodels.toml`: the held view's models, animations and bindings
//! (`docs/systems/view-model.md` "The file").

use glam::Vec3;
use serde::Deserialize;
use thiserror::Error;

use super::{
    Action, Animation, Hand, HeldBinding, ModelBox, Pose, ViewModelSet, ViewSettings, VoxelModel,
};
use crate::MaterialRegistry;

/// Why `viewmodels.toml` was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ViewModelFileError {
    /// Not valid TOML, or an unknown key.
    #[error("{0}")]
    Parse(String),
    /// A value out of range or a name that resolves to nothing.
    #[error("{0}")]
    Invalid(String),
}

/// A pose as written: offset in metres, rotation in degrees.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PoseRow {
    offset: [f32; 3],
    rotation: [f32; 3],
}

impl PoseRow {
    fn pose(self) -> Pose {
        Pose {
            offset: Vec3::from_array(self.offset),
            rotation: Vec3::from_array(self.rotation),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ViewRow {
    fov_deg: f32,
    voxel_m: f32,
    stride_m: f32,
    walk_speed: f32,
}

impl Default for ViewRow {
    fn default() -> Self {
        let v = ViewSettings::default();
        Self {
            fov_deg: v.fov_deg,
            voxel_m: DEFAULT_VOXEL_M,
            stride_m: v.stride_m,
            walk_speed: v.walk_speed,
        }
    }
}

/// A model voxel's edge when neither the model nor `[view]` names one,
/// metres.
const DEFAULT_VOXEL_M: f32 = 1.0 / 64.0;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct HandsRow {
    right: PoseRow,
    left: PoseRow,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelRow {
    name: String,
    size: [u32; 3],
    pivot: [f32; 3],
    #[serde(default)]
    voxel_m: Option<f32>,
    #[serde(default)]
    light: Option<[f32; 3]>,
    #[serde(default)]
    boxes: Vec<ModelBox>,
}

/// An item's (or the torch's) binding as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingRow {
    /// The item (absent for `[torch]`).
    #[serde(default)]
    name: Option<String>,
    model: String,
    #[serde(default = "right")]
    hand: Hand,
    #[serde(default)]
    offset: [f32; 3],
    #[serde(default)]
    rotation: [f32; 3],
    #[serde(default)]
    idle: Option<String>,
    #[serde(default)]
    walk: Option<String>,
    #[serde(default)]
    swing: Option<String>,
    #[serde(default)]
    equip: Option<String>,
}

fn right() -> Hand {
    Hand::Right
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    view: ViewRow,
    hands: HandsRow,
    model: Vec<ModelRow>,
    animation: Vec<Animation>,
    item: Vec<BindingRow>,
    torch: Option<BindingRow>,
}

impl ViewModelSet {
    /// Parse `viewmodels.toml` (every value and cross reference checked;
    /// material names are checked against a palette by
    /// [`ViewModelSet::check`]).
    pub fn from_toml(text: &str) -> Result<Self, ViewModelFileError> {
        let f: File = toml::from_str(text).map_err(|e| ViewModelFileError::Parse(e.to_string()))?;
        let bad = ViewModelFileError::Invalid;
        let v = &f.view;
        let range = |name: &str, x: f32, lo: f32, hi: f32| {
            if x.is_finite() && (lo..=hi).contains(&x) {
                Ok(())
            } else {
                Err(bad(format!("view.{name} must be in {lo}..={hi}, not {x}")))
            }
        };
        range("fov_deg", v.fov_deg, 20.0, 120.0)?;
        range("stride_m", v.stride_m, 0.1, 10.0)?;
        range("walk_speed", v.walk_speed, 0.1, 50.0)?;
        let mut set = ViewModelSet {
            view: ViewSettings {
                fov_deg: v.fov_deg,
                stride_m: v.stride_m,
                walk_speed: v.walk_speed,
            },
            hands: [f.hands.right.pose(), f.hands.left.pose()],
            ..Default::default()
        };
        for (hand, p) in Hand::ALL.iter().zip(set.hands) {
            if !p.offset.is_finite()
                || p.offset.abs().max_element() > 4.0
                || !p.rotation.is_finite()
            {
                return Err(bad(format!("hands.{hand:?}: offset must be within 4 m")));
            }
        }
        for m in &f.model {
            if set.model_index(&m.name).is_some() {
                return Err(bad(format!("model {:?} is listed twice", m.name)));
            }
            let voxel_m = m.voxel_m.unwrap_or(v.voxel_m);
            let mut model = VoxelModel::from_boxes(
                &m.name,
                m.size,
                Vec3::from_array(m.pivot),
                voxel_m,
                &m.boxes,
            )
            .map_err(bad)?;
            model.light = m.light.map(Vec3::from_array);
            if model.light.is_some_and(|l| !l.is_finite()) {
                return Err(bad(format!("model {:?}: light must be finite", m.name)));
            }
            set.register_model(model);
        }
        for a in f.animation {
            if set.animation_index(&a.name).is_some() {
                return Err(bad(format!("animation {:?} is listed twice", a.name)));
            }
            set.register_animation(a).map_err(bad)?;
        }
        for row in &f.item {
            let Some(name) = row.name.as_deref() else {
                return Err(bad(format!(
                    "an [[item]] for model {:?} has no name",
                    row.model
                )));
            };
            if set.item(name).is_some() {
                return Err(bad(format!("item {name:?} is listed twice")));
            }
            let b = set.binding(row, name)?;
            set.bind_item(name, b);
        }
        if let Some(row) = &f.torch {
            if row.name.is_some() {
                return Err(bad("[torch] takes no name".into()));
            }
            set.torch = Some(set.binding(row, "torch")?);
        }
        Ok(set)
    }

    /// A binding row resolved against the set's models and animations: an
    /// action's animation is the one it names, else the one of its
    /// default name if the set has it, else none.
    fn binding(&self, row: &BindingRow, what: &str) -> Result<HeldBinding, ViewModelFileError> {
        let bad = ViewModelFileError::Invalid;
        let model = self
            .model_index(&row.model)
            .ok_or_else(|| bad(format!("{what}: no model named {:?}", row.model)))?;
        let rest = PoseRow {
            offset: row.offset,
            rotation: row.rotation,
        }
        .pose();
        if !rest.offset.is_finite() || rest.offset.abs().max_element() > 4.0 {
            return Err(bad(format!("{what}: offset must be within 4 m")));
        }
        if !rest.rotation.is_finite() {
            return Err(bad(format!("{what}: rotation must be finite")));
        }
        let named = [&row.idle, &row.walk, &row.swing, &row.equip];
        let mut actions = [None; 4];
        for (slot, (action, name)) in actions.iter_mut().zip(Action::ALL.iter().zip(named)) {
            *slot = match name {
                Some(n) if n.is_empty() => None,
                Some(n) => Some(
                    self.animation_index(n)
                        .ok_or_else(|| bad(format!("{what}: no animation named {n:?}")))?,
                ),
                None => self.animation_index(action.default_name()),
            };
        }
        Ok(HeldBinding {
            model,
            hand: row.hand,
            rest,
            actions,
        })
    }

    /// The first material name a model uses that `materials` lacks.
    pub fn unknown_material<'a>(&'a self, materials: &MaterialRegistry) -> Option<&'a str> {
        self.models
            .iter()
            .flat_map(|m| m.materials.iter())
            .map(String::as_str)
            .find(|n| materials.id_of(n).is_none())
    }

    /// Every model's materials are in `materials`.
    pub fn check(&self, materials: &MaterialRegistry) -> Result<(), ViewModelFileError> {
        match self.unknown_material(materials) {
            Some(n) => Err(ViewModelFileError::Invalid(format!(
                "a model uses {n:?}, which the palette lacks"
            ))),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GpuMaterial;

    const FILE: &str = r#"
[view]
fov_deg = 55.0
voxel_m = 0.02

[hands.right]
offset = [0.3, -0.3, 0.6]
rotation = [20.0, 0.0, -10.0]

[[model]]
name = "pick"
size = [5, 12, 2]
pivot = [2.5, 3.0, 1.0]
boxes = [
    { min = [2, 0, 0], max = [3, 12, 2], material = "wood" },
    { min = [0, 10, 0], max = [5, 12, 2], material = "stone" },
]

[[model]]
name = "torch"
size = [2, 8, 2]
pivot = [1.0, 2.0, 1.0]
voxel_m = 0.03
light = [1.0, 7.0, 1.0]
boxes = [{ min = [0, 0, 0], max = [2, 8, 2], material = "wood" }]

[[animation]]
name = "swing"
seconds = 0.4
keys = [{ t = 0.0 }, { t = 0.5, rotation = [60.0, 0.0, 0.0] }, { t = 1.0 }]

[[animation]]
name = "idle"
seconds = 3.0
looping = true
keys = [{ t = 0.0 }, { t = 0.5, offset = [0.0, 0.004, 0.0] }, { t = 1.0 }]

[[animation]]
name = "jab"
seconds = 0.3
keys = [{ t = 0.0 }, { t = 1.0 }]

[[item]]
name = "pickaxe"
model = "pick"

[[item]]
name = "shovel"
model = "pick"
swing = "jab"
idle = ""

[torch]
model = "torch"
hand = "left"
"#;

    #[test]
    fn the_file_loads_with_defaults_and_overrides() {
        let s = ViewModelSet::from_toml(FILE).unwrap();
        assert_eq!(s.view.fov_deg, 55.0);
        assert_eq!(s.models().len(), 2);
        assert_eq!(s.models()[0].voxel_m, 0.02, "the [view] default");
        assert_eq!(s.models()[1].voxel_m, 0.03);
        assert_eq!(s.models()[1].light, Some(Vec3::new(1.0, 7.0, 1.0)));
        let pick = s.item("pickaxe").unwrap();
        assert_eq!(pick.hand, Hand::Right);
        assert_eq!(
            pick.actions[Action::Swing.index()],
            s.animation_index("swing")
        );
        assert_eq!(
            pick.actions[Action::Idle.index()],
            s.animation_index("idle")
        );
        assert_eq!(
            pick.actions[Action::Walk.index()],
            None,
            "no walk in the file"
        );
        let shovel = s.item("shovel").unwrap();
        assert_eq!(
            shovel.actions[Action::Swing.index()],
            s.animation_index("jab")
        );
        assert_eq!(
            shovel.actions[Action::Idle.index()],
            None,
            "\"\" turns it off"
        );
        let torch = s.torch.as_ref().unwrap();
        assert_eq!(torch.hand, Hand::Left);
        assert_eq!(s.hands[0].offset, Vec3::new(0.3, -0.3, 0.6));
        assert!(ViewModelSet::from_toml("").unwrap().is_empty());
    }

    #[test]
    fn materials_are_checked_against_the_palette() {
        let s = ViewModelSet::from_toml(FILE).unwrap();
        let mut m = MaterialRegistry::empty();
        m.register("wood", GpuMaterial::diffuse([0.5; 3]), Default::default())
            .unwrap();
        assert_eq!(s.unknown_material(&m), Some("stone"));
        assert!(s.check(&m).unwrap_err().to_string().contains("stone"));
        m.register("stone", GpuMaterial::diffuse([0.5; 3]), Default::default())
            .unwrap();
        s.check(&m).unwrap();
    }

    #[test]
    fn broken_files_are_refused() {
        for (text, want) in [
            ("[view]\nfov_deg = 5.0\n", "fov_deg"),
            ("[[item]]\nname = \"x\"\nmodel = \"nope\"\n", "no model"),
            ("[unknown]\n", "unknown"),
            (
                "[[model]]\nname = \"m\"\nsize = [1, 1, 1]\npivot = [0.0, 0.0, 0.0]\n\
                 [[item]]\nname = \"x\"\nmodel = \"m\"\nswing = \"nope\"\n",
                "no animation",
            ),
            (
                "[[model]]\nname = \"m\"\nsize = [1, 1, 1]\npivot = [0.0, 0.0, 0.0]\n\
                 [[model]]\nname = \"m\"\nsize = [1, 1, 1]\npivot = [0.0, 0.0, 0.0]\n",
                "twice",
            ),
            (
                "[[animation]]\nname = \"a\"\nseconds = 1.0\nkeys = [{ t = 0.0 }]\n",
                "two keys",
            ),
        ] {
            let e = ViewModelSet::from_toml(text).unwrap_err().to_string();
            assert!(e.contains(want), "{text}: {e}");
        }
    }
}
