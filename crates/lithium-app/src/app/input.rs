//! The app's inputs: keys, mouse buttons and the wheel are looked up in
//! the action table (`actions.rs`) and the app does the action (README
//! "Controls", the same rows as `controls.rs`). The hotbar's slot is what
//! the mouse uses: primary digs with the brush or breaks with a break
//! tool, secondary is the item's own use (`hud::use_item`; the objects
//! item takes both, `crate::carry`), and the tool options key is the held
//! item's options.

use std::time::Instant;

use lithium_content::ItemUse;
use winit::event::{ElementState, MouseButton, MouseScrollDelta};
use winit::keyboard::KeyCode;

use super::App;
use crate::actions::{Action, Input, Mods};
use crate::brush::{BrushShape, EditMode};
use crate::hud;
use crate::hud::radial::{RadialChoice, Release};

/// Most held actions one chord can end (one per modifier).
const MAX_ENDED: usize = 4;

/// An action that came while the simulation thread had the world
/// (movement and the look never wait: they touch no world).
#[derive(Debug, Clone, Copy)]
pub(super) enum Waiting {
    Start(Action),
    End(Action),
    Step(Action, f32),
}

impl App {
    /// A keyboard key went down or up (key repeats do nothing).
    /// While the console is open the keys are its (egui's), not the
    /// game's.
    pub(super) fn key(&mut self, code: KeyCode, pressed: bool, repeat: bool) {
        if !repeat && !self.console.open {
            self.input(Input::Key(code), pressed);
        }
    }

    /// A mouse button while the mouse is grabbed.
    pub(super) fn mouse_button(&mut self, button: MouseButton, state: ElementState) {
        self.input(Input::Mouse(button), state == ElementState::Pressed);
    }

    /// The wheel: each direction is an input (by default the hotbar slot,
    /// with Alt the tool's size); the action scales with the notches
    /// turned, fractions included (touchpads).
    pub(super) fn wheel(&mut self, delta: MouseScrollDelta) {
        let steps = match delta {
            MouseScrollDelta::LineDelta(_, y) => y,
            MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
        };
        if steps == 0.0 {
            return;
        }
        let input = if steps > 0.0 {
            Input::WheelUp
        } else {
            Input::WheelDown
        };
        let held = Mods::held(self.modifiers);
        if let Some((action, _)) = self.actions.bindings.lookup(input, held, self.grabbed) {
            self.step(action, steps.abs());
        }
    }

    /// An input went down or up: start or end the action it is bound to.
    fn input(&mut self, input: Input, pressed: bool) {
        if !pressed {
            if let Some(a) = self.actions.release(input) {
                self.end(a);
            }
            return;
        }
        let mut ended = [None; MAX_ENDED];
        let mut n = 0;
        let held = Mods::held(self.modifiers);
        let action = self.actions.press(input, held, self.grabbed, |a| {
            if let Some(slot) = ended.get_mut(n) {
                *slot = Some(a);
                n += 1;
            }
        });
        for a in ended.into_iter().flatten() {
            self.end(a);
        }
        if let Some(a) = action {
            self.start(a);
        }
    }

    /// Do the actions that waited for the world, in order.
    pub(super) fn run_waiting_actions(&mut self) {
        for w in std::mem::take(&mut self.waiting) {
            match w {
                Waiting::Start(a) => self.start(a),
                Waiting::End(a) => self.end(a),
                Waiting::Step(a, amount) => self.step(a, amount),
            }
        }
    }

    /// An action by `amount` steps (the wheel); actions without an
    /// amount happen once.
    fn step(&mut self, action: Action, amount: f32) {
        if !self.scene.world.is_home() {
            self.waiting.push(Waiting::Step(action, amount));
            return;
        }
        let now = Instant::now();
        let changed = match action {
            // Positive wheel turns select the previous hotbar slot.
            Action::HotbarPrev => self.hud.hotbar.scroll(amount, now),
            Action::HotbarNext => self.hud.hotbar.scroll(-amount, now),
            Action::ToolSizeUp => {
                self.edit.brush.scroll(amount);
                false
            }
            Action::ToolSizeDown => {
                self.edit.brush.scroll(-amount);
                false
            }
            other => {
                self.start(other);
                false
            }
        };
        if changed {
            self.reselect();
        }
    }

    /// A held action's input went up.
    fn end(&mut self, action: Action) {
        let held = matches!(
            action,
            Action::Primary | Action::Secondary | Action::ToolOptions
        );
        if held && !self.scene.world.is_home() {
            self.waiting.push(Waiting::End(action));
            return;
        }
        match action {
            Action::Primary | Action::Secondary => self.button(action, false),
            Action::ToolOptions => match self.radial.release() {
                Release::Tap => self.tool_options(),
                Release::Pick(Some(choice)) => self.choose(choice),
                Release::Pick(None) => {}
            },
            other => {
                self.fly.set(other, false);
            }
        }
    }

    /// Do `action` (a press; held actions last until [`App::end`]).
    fn start(&mut self, action: Action) {
        if self.fly.set(action, true) {
            return;
        }
        if !self.scene.world.is_home() {
            self.waiting.push(Waiting::Start(action));
            return;
        }
        if let Some(slot) = action.hotbar_slot() {
            self.hud.hotbar.select(slot, Instant::now());
            self.reselect();
            return;
        }
        match action {
            Action::Primary | Action::Secondary => self.button(action, true),
            Action::HotbarNext | Action::HotbarPrev | Action::ToolSizeUp | Action::ToolSizeDown => {
                self.step(action, 1.0)
            }
            Action::ToolOptions => self.radial.press(Instant::now()),
            Action::ToolAdjustBack => self.turn(-1, false),
            Action::ToolAdjustForward => self.turn(1, false),
            Action::ToolAdjustBackCoarse => self.turn(-1, true),
            Action::ToolAdjustForwardCoarse => self.turn(1, true),
            Action::Inventory => self.set_inventory(!self.hud.inventory),
            Action::Console => self.open_console(),
            Action::Undo => self.edit.undo(&mut self.scene.world),
            Action::Redo => self.edit.redo(&mut self.scene.world),
            Action::Mute => self.edit.status = self.audio.toggle_mute(),
            Action::Music => self.edit.status = self.audio.toggle_music(),
            Action::Pause => self.escape(),
            Action::DevOverlay => self.overlay.visible = !self.overlay.visible,
            Action::DevVsync => self.overlay.vsync = !self.overlay.vsync,
            Action::DevAbPanel => self.ab.visible = !self.ab.visible,
            Action::DevAbFlip => {
                self.ab
                    .flip(&mut self.scene, &mut self.machine, &self.history);
                self.edit.status = self.ab.status.clone();
            }
            Action::DevPerf => self.hud.perf = !self.hud.perf,
            Action::Save => {
                self.save();
            }
            Action::Load => {
                self.load();
            }
            Action::Screenshot => self.screenshot_requested = true,
            Action::FlyToggle => self.toggle_walk(),
            // Mouse motion (`App::device_event`), movement (above).
            Action::Look
            | Action::MoveForward
            | Action::MoveBack
            | Action::MoveLeft
            | Action::MoveRight
            | Action::Up
            | Action::Down
            | Action::Sprint
            | Action::Hotbar1
            | Action::Hotbar2
            | Action::Hotbar3
            | Action::Hotbar4
            | Action::Hotbar5
            | Action::Hotbar6
            | Action::Hotbar7
            | Action::Hotbar8
            | Action::Hotbar9 => {}
        }
    }

    /// The tool options key held long enough: the ring of the held
    /// item's options (none for an item without: the release taps).
    pub(super) fn open_radial(&mut self) {
        use RadialChoice::*;
        let item = self.hud.hotbar.item(&self.scene.pack.items);
        let b = &self.edit.brush;
        match item.map(|i| &i.use_) {
            Some(ItemUse::Brush { .. }) => {
                let shapes = BrushShape::ALL.map(Shape);
                let current = if b.flatten { Flatten } else { Shape(b.shape) };
                self.radial
                    .open_with(shapes.into_iter().chain([Flatten]), Some(current));
            }
            Some(ItemUse::Build) => {
                let snap = self.edit.build.snap;
                self.radial
                    .open_with([Snap(true), Snap(false)], Some(Snap(snap)));
            }
            Some(ItemUse::Torch) => {
                let lit = self.torch.held;
                self.radial
                    .open_with([TorchLit(true), TorchLit(false)], Some(TorchLit(lit)));
            }
            _ => self.radial.open_with([], None),
        }
    }

    /// An option picked on the ring.
    fn choose(&mut self, choice: RadialChoice) {
        let b = &mut self.edit.brush;
        match choice {
            RadialChoice::Shape(s) => {
                b.flatten = false;
                b.shape = s;
                self.edit.status = format!("brush: {}", s.name());
            }
            RadialChoice::Flatten => {
                b.flatten = true;
                self.edit.status = "brush: flatten".into();
            }
            RadialChoice::Snap(snap) => {
                self.edit.build.snap = snap;
                self.edit.status = format!("building: {}", choice.label());
            }
            RadialChoice::TorchLit(lit) => {
                if self.torch.held != lit {
                    let mut status = String::new();
                    self.torch.toggle_held(&mut status);
                    self.edit.status = status;
                }
            }
        }
    }

    /// A tap of the tool options key: a material cycles the brush shape
    /// and flatten, the build item snap and free, the torch carrying it
    /// lit.
    fn tool_options(&mut self) {
        let item = self.hud.hotbar.item(&self.scene.pack.items);
        self.edit.status = match item.map(|i| (&i.use_, i.label.as_str())) {
            Some((ItemUse::Brush { .. }, _)) => self.edit.brush.next_option(),
            Some((ItemUse::Build, _)) => {
                let b = &mut self.edit.build;
                b.snap = !b.snap;
                if b.snap {
                    "building: snap"
                } else {
                    "building: free"
                }
                .into()
            }
            Some((ItemUse::Torch, _)) => {
                let mut status = String::new();
                self.torch.toggle_held(&mut status);
                status
            }
            Some((_, label)) => format!("{label}: no options"),
            None => "empty slot: E opens the inventory".into(),
        };
    }

    /// The tool adjustment: the building tool's turn while it is held.
    fn turn(&mut self, steps: i32, coarse: bool) {
        if self.edit.build.active {
            self.edit.build.turn(steps, coarse);
        }
    }

    /// Set the edit tool up for the selected slot's item.
    pub(super) fn reselect(&mut self) {
        let item = self.hud.hotbar.item(&self.scene.pack.items);
        let objects = item.is_some_and(|i| matches!(i.use_, ItemUse::Objects));
        hud::apply_selection(&mut self.edit, item, &self.scene.world.materials);
        if !objects {
            // Another item: what the objects item carried is dropped.
            crate::carry::drop_held(&mut self.scene, &mut self.edit, self.player.id);
        }
    }

    /// Open or close the inventory: the mouse is released while it is
    /// open and grabbed again on closing if it was grabbed before.
    pub(super) fn set_inventory(&mut self, open: bool) {
        if open == self.hud.inventory {
            return;
        }
        self.hud.inventory = open;
        if open {
            self.hud.regrab = self.grabbed;
            self.set_grab(false);
        } else if std::mem::take(&mut self.hud.regrab) {
            self.set_grab(true);
        }
    }

    /// Primary or secondary went down or up: primary digs or breaks,
    /// secondary uses the held item (the objects item: secondary picks up
    /// or drops, primary throws what it carries).
    fn button(&mut self, action: Action, pressed: bool) {
        if self.edit.build.active {
            self.build_button(action, pressed);
            return;
        }
        if !pressed {
            self.edit.release();
            return;
        }
        let item = self.hud.hotbar.item(&self.scene.pack.items);
        if item.is_some_and(|i| matches!(i.use_, ItemUse::Objects))
            && crate::carry::press(action, &mut self.scene, &mut self.edit, self.player.id)
        {
            return;
        }
        let mode = match action {
            Action::Primary => Some(EditMode::Remove),
            _ => {
                // A copy: the use may change the scene the pack lives in.
                let item = self.hud.hotbar.item(&self.scene.pack.items).cloned();
                let s = &mut self.scene;
                hud::use_item::right_click(item.as_ref(), s, &mut self.edit, &self.torch)
            }
        };
        if let Some(mode) = mode {
            self.edit.press(mode);
        }
    }

    /// Primary or secondary with the building tool held: secondary press,
    /// drag and release lays, primary removes the piece under the
    /// crosshair.
    fn build_button(&mut self, action: Action, pressed: bool) {
        let (scene, edit) = (&mut self.scene, &mut self.edit);
        let status = match action {
            Action::Secondary if pressed => {
                let pick = edit.pick;
                edit.build.press(&scene.world, &scene.camera, pick.as_ref());
                return;
            }
            Action::Secondary => edit.build.release(&mut scene.world, &mut edit.history),
            Action::Primary if pressed => crate::building::BuildTool::remove(
                &mut scene.world,
                &mut edit.history,
                edit.pick.as_ref(),
            ),
            _ => return,
        };
        if !status.is_empty() {
            edit.status = status;
        }
    }
}
