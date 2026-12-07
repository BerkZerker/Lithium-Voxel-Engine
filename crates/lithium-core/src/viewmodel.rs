//! The held view (`docs/systems/view-model.md`, `view-model-math.md`):
//! small voxel models of the hand tools drawn in first person, the hands
//! that hold them and the keyframed animations that move them, from a
//! pack's `viewmodels.toml`.
//!
//! Everything here is presentation: a view-model is not a world object,
//! it is never written, saved, hashed or sent through the command path. A
//! game fills a [`ViewModelSet`] from the file or in code
//! ([`ViewModelSet::register_model`],
//! [`ViewModelSet::register_animation`], [`ViewModelSet::bind_item`]) and
//! poses its models with [`ViewModelSet::pose`]; the renderer draws
//! whatever posed grids it is handed.

use glam::{Mat4, Vec3};

mod anim;
mod file;
mod model;

pub use anim::{Animation, Key, Pose};
pub use file::ViewModelFileError;
pub use model::{MAX_MODEL_EDGE, MAX_MODEL_MATERIALS, ModelBox, VoxelModel};

/// Which hand holds a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hand {
    /// The right hand, bottom right of the view (tools).
    Right,
    /// The left hand, bottom left of the view (the torch).
    Left,
}

impl Hand {
    /// Both hands, in drawing order.
    pub const ALL: [Hand; 2] = [Hand::Right, Hand::Left];

    /// 0 for the right hand, 1 for the left.
    pub fn index(self) -> usize {
        match self {
            Hand::Right => 0,
            Hand::Left => 1,
        }
    }
}

/// What a held model can be doing; each names an animation of the set
/// (per binding, [`HeldBinding::actions`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// Always playing, looped on the clock: a slow sway.
    Idle,
    /// Looped by distance walked, weighted by speed: the walk bob.
    Walk,
    /// Played once per use (left click: break, dig).
    Swing,
    /// Played once when the model comes into the hand.
    Equip,
}

impl Action {
    /// Every action, in [`HeldBinding::actions`] order.
    pub const ALL: [Action; 4] = [Action::Idle, Action::Walk, Action::Swing, Action::Equip];

    /// The default animation name of the action.
    pub fn default_name(self) -> &'static str {
        match self {
            Action::Idle => "idle",
            Action::Walk => "walk",
            Action::Swing => "swing",
            Action::Equip => "equip",
        }
    }

    /// Index into [`HeldBinding::actions`].
    pub fn index(self) -> usize {
        self as usize
    }
}

/// A model in a hand: which model, the hand, a rest pose on top of the
/// hand's and the animation index of each [`Action`] (`None`: the action
/// does not move it).
#[derive(Debug, Clone, PartialEq)]
pub struct HeldBinding {
    /// Index into [`ViewModelSet::models`].
    pub model: usize,
    /// The hand that holds it.
    pub hand: Hand,
    /// Added to the hand's rest pose.
    pub rest: Pose,
    /// Animation per action, by [`Action::index`] (indices into
    /// [`ViewModelSet::animations`]).
    pub actions: [Option<usize>; 4],
}

/// The view-model's own lens and motion settings (`[view]`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewSettings {
    /// Vertical field of view of the held view, degrees (its own, so a
    /// wide world field of view does not stretch the tools).
    pub fov_deg: f32,
    /// Distance walked per walk cycle (two steps), metres.
    pub stride_m: f32,
    /// Walking speed at which the walk bob is at full weight, m/s.
    pub walk_speed: f32,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            fov_deg: 60.0,
            stride_m: 1.6,
            walk_speed: 4.3,
        }
    }
}

/// What a hand's model is doing this frame: seconds since its swing and
/// its equip started (`None`: not playing).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HandClock {
    /// Seconds since the swing started.
    pub swing_s: Option<f32>,
    /// Seconds since the equip started.
    pub equip_s: Option<f32>,
}

/// The motion both hands share this frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Motion {
    /// Presentation seconds (the idle loop's clock).
    pub time_s: f32,
    /// Metres walked (the walk loop's clock).
    pub walked_m: f32,
    /// Walk bob weight, 0 (standing, flying) to 1.
    pub walk_weight: f32,
}

/// The models, animations and bindings of the held view (see the module
/// docs). Items without a binding show nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ViewModelSet {
    /// Lens and motion.
    pub view: ViewSettings,
    /// Rest pose of each hand ([`Hand::index`]).
    pub hands: [Pose; 2],
    /// Models, in registration order (indices are stable for a session).
    models: Vec<VoxelModel>,
    /// Animations, in registration order.
    animations: Vec<Animation>,
    /// Item name to binding, in registration order.
    items: Vec<(String, HeldBinding)>,
    /// What the held torch light shows, in its hand, while it is on.
    pub torch: Option<HeldBinding>,
}

impl ViewModelSet {
    /// Add a model (replacing one of the same name in place); returns its
    /// index.
    pub fn register_model(&mut self, model: VoxelModel) -> usize {
        match self.models.iter().position(|m| m.name == model.name) {
            Some(i) => {
                self.models[i] = model;
                i
            }
            None => {
                self.models.push(model);
                self.models.len() - 1
            }
        }
    }

    /// Add an animation (replacing one of the same name in place; checked
    /// with [`Animation::check`]); returns its index.
    pub fn register_animation(&mut self, a: Animation) -> Result<usize, String> {
        a.check()?;
        Ok(
            match self.animations.iter().position(|x| x.name == a.name) {
                Some(i) => {
                    self.animations[i] = a;
                    i
                }
                None => {
                    self.animations.push(a);
                    self.animations.len() - 1
                }
            },
        )
    }

    /// Show `binding` while item `item` is selected (replacing an earlier
    /// binding of the item).
    pub fn bind_item(&mut self, item: &str, binding: HeldBinding) {
        match self.items.iter_mut().find(|(n, _)| n == item) {
            Some((_, b)) => *b = binding,
            None => self.items.push((item.to_owned(), binding)),
        }
    }

    /// The models.
    pub fn models(&self) -> &[VoxelModel] {
        &self.models
    }

    /// The animations.
    pub fn animations(&self) -> &[Animation] {
        &self.animations
    }

    /// The model called `name`.
    pub fn model_index(&self, name: &str) -> Option<usize> {
        self.models.iter().position(|m| m.name == name)
    }

    /// The animation called `name`.
    pub fn animation_index(&self, name: &str) -> Option<usize> {
        self.animations.iter().position(|a| a.name == name)
    }

    /// The binding of item `item`, if it shows a model.
    pub fn item(&self, item: &str) -> Option<&HeldBinding> {
        self.items.iter().find(|(n, _)| n == item).map(|(_, b)| b)
    }

    /// The item bindings, in registration order.
    pub fn items(&self) -> impl Iterator<Item = (&str, &HeldBinding)> {
        self.items.iter().map(|(n, b)| (n.as_str(), b))
    }

    /// True when nothing would ever be drawn.
    pub fn is_empty(&self) -> bool {
        self.models.is_empty() || (self.items.is_empty() && self.torch.is_none())
    }

    /// The animation `b` plays for `action`.
    pub fn animation(&self, b: &HeldBinding, action: Action) -> Option<&Animation> {
        b.actions[action.index()].and_then(|i| self.animations.get(i))
    }

    /// Whether a once-played `action` started `age_s` seconds ago is
    /// over (true for an action `b` has no animation for).
    pub fn finished(&self, b: &HeldBinding, action: Action, age_s: f32) -> bool {
        self.animation(b, action).is_none_or(|a| age_s >= a.seconds)
    }

    /// The pose of `b` this frame: its hand's rest pose and its own, plus
    /// the idle loop, the walk loop by its weight, and the swing and
    /// equip while they play (view-model-math §3).
    pub fn pose(&self, b: &HeldBinding, clock: &HandClock, motion: &Motion) -> Pose {
        let mut p = self.hands[b.hand.index()].add(b.rest, 1.0);
        if let Some(a) = self.animation(b, Action::Idle) {
            p = p.add(a.sample(motion.time_s / a.seconds), 1.0);
        }
        if let Some(a) = self.animation(b, Action::Walk)
            && motion.walk_weight > 0.0
        {
            let u = motion.walked_m / self.view.stride_m.max(0.01);
            p = p.add(a.sample(u), motion.walk_weight.clamp(0.0, 1.0));
        }
        for (action, age) in [
            (Action::Swing, clock.swing_s),
            (Action::Equip, clock.equip_s),
        ] {
            if let (Some(a), Some(age)) = (self.animation(b, action), age) {
                p = p.add(a.sample(age / a.seconds), 1.0);
            }
        }
        p
    }

    /// The transform from `model`'s grid (voxel units from its corner)
    /// to view space (metres; x right, y up, z forward) at `pose`: the
    /// pivot moved to the pose's offset, turned by its rotation, scaled
    /// by the voxel size (view-model-math §1).
    pub fn grid_to_view(model: &VoxelModel, pose: Pose) -> Mat4 {
        Mat4::from_translation(pose.offset)
            * Mat4::from_quat(pose.quat())
            * Mat4::from_scale(Vec3::splat(model.voxel_m))
            * Mat4::from_translation(-model.pivot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set() -> ViewModelSet {
        let mut s = ViewModelSet::default();
        let m = VoxelModel::from_boxes(
            "stick",
            [2, 10, 2],
            Vec3::new(1.0, 2.0, 1.0),
            0.02,
            &[ModelBox {
                min: [0, 0, 0],
                max: [2, 10, 2],
                material: "wood".into(),
            }],
        )
        .unwrap();
        let model = s.register_model(m);
        let key = |t: f32, y: f32| Key {
            t,
            offset: [0.0, y, 0.0],
            rotation: [0.0; 3],
        };
        let swing = s
            .register_animation(Animation {
                name: "swing".into(),
                seconds: 0.5,
                looping: false,
                keys: vec![key(0.0, 0.0), key(0.5, 0.1), key(1.0, 0.0)],
            })
            .unwrap();
        s.hands[0].offset = Vec3::new(0.3, -0.3, 0.5);
        s.bind_item(
            "pick",
            HeldBinding {
                model,
                hand: Hand::Right,
                rest: Pose::ZERO,
                actions: [None, None, Some(swing), None],
            },
        );
        s
    }

    #[test]
    fn a_swing_moves_the_held_model_and_ends() {
        let s = set();
        let b = s.item("pick").unwrap();
        let rest = s.pose(b, &HandClock::default(), &Motion::default());
        assert_eq!(rest.offset, Vec3::new(0.3, -0.3, 0.5));
        let mid = HandClock {
            swing_s: Some(0.25),
            ..Default::default()
        };
        let p = s.pose(b, &mid, &Motion::default());
        assert!((p.offset.y - (-0.2)).abs() < 1e-5, "{p:?}");
        assert!(!s.finished(b, Action::Swing, 0.25));
        assert!(s.finished(b, Action::Swing, 0.5));
        // No equip animation: an equip is over at once.
        assert!(s.finished(b, Action::Equip, 0.0));
        assert!(s.item("shovel").is_none());
    }

    #[test]
    fn the_grid_transform_holds_the_pivot_at_the_offset() {
        let s = set();
        let m = &s.models()[0];
        let pose = Pose {
            offset: Vec3::new(0.3, -0.3, 0.5),
            rotation: Vec3::new(30.0, 10.0, -20.0),
        };
        let t = ViewModelSet::grid_to_view(m, pose);
        let pivot = t.transform_point3(m.pivot);
        assert!((pivot - pose.offset).length() < 1e-5, "{pivot}");
        // One voxel up the grid is voxel_m metres in view space.
        let up = t.transform_point3(m.pivot + Vec3::Y) - pivot;
        assert!((up.length() - m.voxel_m).abs() < 1e-6);
    }

    #[test]
    fn registering_again_replaces_in_place() {
        let mut s = set();
        let n = s.models().len();
        let mut m = s.models()[0].clone();
        m.voxel_m = 0.05;
        assert_eq!(s.register_model(m), 0);
        assert_eq!(s.models().len(), n);
        assert_eq!(s.models()[0].voxel_m, 0.05);
        assert!(!s.is_empty());
        assert!(ViewModelSet::default().is_empty());
    }
}
