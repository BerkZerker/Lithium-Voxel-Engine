//! The held view in play (`docs/systems/view-model.md`): the selected
//! item's model in the right hand, the torch in the left while the held
//! light is on (or the torch item is selected), each posed every frame
//! from the pack's `viewmodels.toml` (`lithium_core::viewmodel`) and
//! handed to the renderer, which draws it over the frame.
//!
//! Presentation only: nothing here reaches the world, a save, the world
//! hash or the command path. The swing starts when the primary button
//! goes down (the edit tool's held mode becomes "remove": a break or a
//! dig) and again at each swing of a held break tool (its `swing_s`,
//! `EditTool::swings`), the equip when a hand's model changes; idle and walk loop on
//! the presentation clock and the distance walked. Off by default in
//! offscreen runs and benches (`--view-model` turns it on), so their
//! frames stay those of a renderer without it.

use glam::DVec3;
use lithium_core::MaterialRegistry;
use lithium_core::viewmodel::{Action, Hand, HandClock, HeldBinding, Motion, ViewModelSet};
use lithium_render::Renderer;
use lithium_render::view_model::{
    MAX_VIEW_MODEL_DRAWS, ViewModelColour, ViewModelDraw, ViewModelFrame, ViewModelLight,
    ViewModelShape,
};

/// Held view flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Default, clap::Args)]
pub struct ViewModelArgs {
    /// The held view (the tools and the torch drawn in the hands): on
    /// in play, off offscreen and in benches; `--view-model` alone is on.
    #[arg(long, num_args = 0..=1, default_missing_value = "on", value_parser = crate::wind::parse_on_off)]
    pub view_model: Option<bool>,
    /// Offscreen with `--view-model`: the item in the right hand
    /// (default: the first item with a model).
    #[arg(long, value_name = "NAME")]
    pub view_model_item: Option<String>,
    /// Offscreen with `--view-model`: hold the right hand at ACTION
    /// (`swing` or `equip`) at normalised time T, e.g. `swing:0.4`.
    #[arg(long, value_name = "ACTION:T", value_parser = parse_pose)]
    pub view_model_pose: Option<(HeldAction, f32)>,
}

/// An action `--view-model-pose` can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldAction {
    /// The use (left click) swing.
    Swing,
    /// The equip.
    Equip,
}

fn parse_pose(s: &str) -> Result<(HeldAction, f32), String> {
    let (a, t) = s
        .split_once(':')
        .ok_or_else(|| format!("expected ACTION:T, not {s:?}"))?;
    let action = match a {
        "swing" => HeldAction::Swing,
        "equip" => HeldAction::Equip,
        _ => return Err(format!("unknown action {a:?} (swing or equip)")),
    };
    let t: f32 = t.parse().map_err(|e| format!("{t:?}: {e}"))?;
    if !(0.0..=1.0).contains(&t) {
        return Err(format!("T must be in 0..=1, not {t}"));
    }
    Ok((action, t))
}

/// What a hand shows: an item's binding (by its position in the set) or
/// the held torch's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Item(usize),
    Torch,
}

/// One hand: what it shows and its once-played actions' clocks.
#[derive(Debug, Clone, Copy, Default)]
struct HandState {
    shown: Option<Shown>,
    clock: HandClock,
}

/// This frame's inputs from the app.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeldInputs<'a> {
    /// The selected item's name (`None`: an empty slot).
    pub item: Option<&'a str>,
    /// The held torch light is on.
    pub torch_lit: bool,
    /// The primary button is down (a break or a dig).
    pub using: bool,
    /// The break tool's swings so far (`EditTool::swings`): a new one
    /// replays the swing while the button stays down.
    pub swings: u64,
    /// The player walks (not flying or gliding).
    pub walking: bool,
    /// Drawn this frame (the HUD is shown); the clocks run either way.
    pub visible: bool,
    /// The camera's position.
    pub eye: DVec3,
    /// Seconds since the previous frame.
    pub dt: f32,
}

/// The held view's state (see the module docs).
#[derive(Debug, Clone, Default)]
pub(crate) struct HeldView {
    /// Drawn at all (`--view-model`; off offscreen by default).
    pub on: bool,
    /// The pack's models, hands and animations.
    set: ViewModelSet,
    /// Right and left hand ([`Hand::index`]).
    hands: [HandState; 2],
    /// The shared loops' clocks.
    motion: Motion,
    /// Last frame's eye (the distance walked).
    last_eye: Option<DVec3>,
    /// Last frame's primary button (a swing starts on the press).
    using: bool,
    /// Last frame's swing count ([`HeldInputs::swings`]).
    swings: u64,
    /// `--view-model-pose`: the right hand held at an action's time.
    frozen: Option<(HeldAction, f32)>,
    /// The flame's radiance and the glowing area of the held light.
    light: ([f32; 3], f32),
}

/// A frame moving the eye farther than this is a jump, not a walk.
const MAX_STEP_M: f64 = 2.0;
/// How fast the walk weight follows the speed, 1/s.
const WALK_EASE_PER_S: f32 = 8.0;

impl HeldView {
    /// The held view of `set`; `on` by default in play, off offscreen
    /// unless the flag says otherwise.
    pub(crate) fn new(set: &ViewModelSet, args: &ViewModelArgs, interactive: bool) -> Self {
        Self {
            on: args.view_model.unwrap_or(interactive) && !set.is_empty(),
            set: set.clone(),
            frozen: args.view_model_pose,
            ..Default::default()
        }
    }

    /// Upload the models to `renderer` with their colours from
    /// `materials` (once, when the renderer is made), and note the held
    /// light's flame `flame` (a material name) and glowing edge
    /// `size_m`.
    pub(crate) fn upload(
        &mut self,
        renderer: &mut Renderer,
        materials: &MaterialRegistry,
        flame: &str,
        size_m: f32,
    ) {
        if !self.on {
            return;
        }
        renderer.set_view_models(&shapes(&self.set, materials));
        let radiance = materials
            .id_of(flame)
            .map_or([0.0; 3], |id| materials.get(id).emission);
        self.light = (radiance, size_m * size_m);
    }

    /// The bindings each hand shows for `item` and the torch.
    fn wanted(&self, item: Option<&str>, torch_lit: bool) -> [Option<Shown>; 2] {
        let mut want = [None; 2];
        if let Some(name) = item
            && let Some(i) = self.set.items().position(|(n, _)| n == name)
            && let Some((_, b)) = self.set.items().nth(i)
        {
            want[b.hand.index()] = Some(Shown::Item(i));
        }
        if torch_lit && let Some(b) = &self.set.torch {
            want[b.hand.index()] = Some(Shown::Torch);
        }
        want
    }

    fn binding(&self, shown: Shown) -> Option<&HeldBinding> {
        match shown {
            Shown::Item(i) => self.set.items().nth(i).map(|(_, b)| b),
            Shown::Torch => self.set.torch.as_ref(),
        }
    }

    /// This frame's draws (none while off).
    pub(crate) fn frame(&mut self, input: &HeldInputs<'_>) -> ViewModelFrame {
        let mut frame = ViewModelFrame {
            fov_y_deg: self.set.view.fov_deg,
            ..Default::default()
        };
        if !self.on {
            return frame;
        }
        let dt = input.dt.clamp(0.0, 0.25);
        self.advance(input, dt);
        if !input.visible {
            return frame;
        }
        let want = self.wanted(input.item, input.torch_lit);
        let pressed = (input.using && !self.using) || input.swings != self.swings;
        self.using = input.using;
        self.swings = input.swings;
        for hand in Hand::ALL {
            let i = hand.index();
            let h = &mut self.hands[i];
            if h.shown != want[i] {
                // A new model comes into the hand.
                h.shown = want[i];
                h.clock = HandClock {
                    swing_s: None,
                    equip_s: Some(0.0),
                };
            } else if pressed && hand == Hand::Right {
                h.clock.swing_s = Some(0.0);
            }
        }
        if let Some((action, t)) = self.frozen {
            self.hold_frozen(action, t);
        }
        let mut slot = 0;
        for i in [Hand::Left.index(), Hand::Right.index()] {
            let h = self.hands[i];
            let Some(b) = h.shown.and_then(|s| self.binding(s)) else {
                continue;
            };
            let Some(model) = self.set.models().get(b.model) else {
                continue;
            };
            let pose = self.set.pose(b, &h.clock, &self.motion);
            let grid_to_view = ViewModelSet::grid_to_view(model, pose);
            let lit = model.light.is_none() || input.torch_lit;
            if slot < MAX_VIEW_MODEL_DRAWS {
                frame.draws[slot] = Some(ViewModelDraw {
                    shape: b.model,
                    grid_to_view,
                    glow: if lit { 1.0 } else { 0.0 },
                });
                slot += 1;
            }
            if let Some(l) = model.light
                && input.torch_lit
                && frame.light.is_none()
            {
                frame.light = Some(ViewModelLight {
                    position: grid_to_view.transform_point3(l),
                    radiance: self.light.0,
                    area_m2: self.light.1,
                });
            }
        }
        frame
    }

    /// Move the clocks on by `dt`: the idle clock, the distance walked
    /// and the walk weight, and each hand's once-played actions (dropped
    /// when over).
    fn advance(&mut self, input: &HeldInputs<'_>, dt: f32) {
        self.motion.time_s = (self.motion.time_s + dt) % 3600.0;
        let step = self
            .last_eye
            .map(|e| {
                let d = input.eye - e;
                DVec3::new(d.x, 0.0, d.z).length()
            })
            .filter(|&d| d < MAX_STEP_M)
            .unwrap_or(0.0) as f32;
        self.last_eye = Some(input.eye);
        let speed = if input.walking && dt > 0.0 {
            step / dt
        } else {
            0.0
        };
        let target = (speed / self.set.view.walk_speed.max(0.1)).clamp(0.0, 1.0);
        let k = 1.0 - (-WALK_EASE_PER_S * dt).exp();
        self.motion.walk_weight += (target - self.motion.walk_weight) * k;
        if input.walking {
            let cycle = self.set.view.stride_m.max(0.01);
            self.motion.walked_m = (self.motion.walked_m + step) % (cycle * 1024.0);
        }
        for i in 0..self.hands.len() {
            let h = self.hands[i];
            let Some(b) = h.shown.and_then(|s| self.binding(s)) else {
                continue;
            };
            let next = |age: Option<f32>, action| {
                age.map(|a| a + dt)
                    .filter(|&a| !self.set.finished(b, action, a))
            };
            let clock = HandClock {
                swing_s: next(h.clock.swing_s, Action::Swing),
                equip_s: next(h.clock.equip_s, Action::Equip),
            };
            self.hands[i].clock = clock;
        }
    }

    /// `--view-model-pose`: the right hand at `action`'s normalised time
    /// `t`, the other action not playing.
    fn hold_frozen(&mut self, action: HeldAction, t: f32) {
        let i = Hand::Right.index();
        let Some(b) = self.hands[i].shown.and_then(|s| self.binding(s)) else {
            return;
        };
        let which = match action {
            HeldAction::Swing => Action::Swing,
            HeldAction::Equip => Action::Equip,
        };
        let age = self.set.animation(b, which).map(|a| a.seconds * t);
        self.hands[i].clock = match action {
            HeldAction::Swing => HandClock {
                swing_s: age,
                equip_s: None,
            },
            HeldAction::Equip => HandClock {
                swing_s: None,
                equip_s: age,
            },
        };
    }

    /// The first item with a model in the right hand (offscreen's
    /// default `--view-model-item`).
    pub(crate) fn first_item(&self) -> Option<&str> {
        self.set
            .items()
            .find(|(_, b)| b.hand == Hand::Right)
            .map(|(n, _)| n)
    }
}

/// The held view of an offscreen run: off unless `--view-model`; the
/// right hand holds `--view-model-item` (default: the first item with a
/// model), the left the torch while the held light is on.
#[derive(Debug)]
pub(crate) struct OffscreenHeld {
    view: HeldView,
    item: Option<String>,
}

impl OffscreenHeld {
    /// The run's held view, its models uploaded to `renderer` when on.
    pub(crate) fn new(
        scene: &crate::scene::Scene,
        args: &ViewModelArgs,
        renderer: &mut Renderer,
    ) -> Self {
        let mut view = HeldView::new(&scene.pack.view_models, args, false);
        let t = &scene.pack.torch;
        view.upload(renderer, &scene.world.materials, &t.flame, t.held_size_m);
        let item = args
            .view_model_item
            .clone()
            .or_else(|| view.first_item().map(str::to_owned));
        Self { view, item }
    }

    /// This frame's draws (offscreen frames are 1/60 s apart; the
    /// camera does not walk).
    pub(crate) fn present(&mut self, renderer: &mut Renderer, torch_lit: bool, eye: DVec3) {
        if !self.view.on {
            return;
        }
        let input = HeldInputs {
            item: self.item.as_deref(),
            torch_lit,
            using: false,
            swings: 0,
            walking: false,
            visible: true,
            eye,
            dt: 1.0 / 60.0,
        };
        renderer.set_view_model_frame(self.view.frame(&input));
    }
}

/// The renderer's shapes of `set`'s models, coloured from `materials`
/// (a name the palette lacks draws as mid grey; the content pack refuses
/// such a file, a game's own set might not).
pub(crate) fn shapes(set: &ViewModelSet, materials: &MaterialRegistry) -> Vec<ViewModelShape> {
    set.models()
        .iter()
        .map(|m| ViewModelShape {
            size: m.size,
            voxels: m.voxels.iter().map(|&v| u32::from(v)).collect(),
            palette: m
                .materials
                .iter()
                .map(|name| match materials.id_of(name) {
                    Some(id) => {
                        let g = materials.get(id);
                        ViewModelColour {
                            albedo: g.albedo,
                            emission: g.emission,
                            variation: g.variation,
                        }
                    }
                    None => ViewModelColour {
                        albedo: [0.5; 3],
                        ..Default::default()
                    },
                })
                .collect(),
        })
        .collect()
}

/// The view-space point a draw puts at the screen centre is straight
/// ahead; kept for tests of the hands' placement.
#[cfg(test)]
fn view_ndc(p: glam::Vec3, fov_y_deg: f32, aspect: f32) -> glam::Vec2 {
    let ty = (fov_y_deg.to_radians() * 0.5).tan();
    glam::Vec2::new(p.x / (p.z * ty * aspect), p.y / (p.z * ty))
}

#[cfg(test)]
mod tests;
