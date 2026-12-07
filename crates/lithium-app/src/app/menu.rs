//! The app's side of the menus (`crate::menu`): which runs start at the
//! title screen, the mouse and the pause as screens open and close, and
//! doing what a menu asked for.

use winit::event::{ElementState, MouseScrollDelta, WindowEvent};
use winit::keyboard::PhysicalKey;

use crate::actions::{Input, Mods};
use crate::cli::RenderArgs;
use crate::menu::{MenuAction, Screen, Transition};
use anyhow::Context as _;

use super::App;

/// Whether an interactive run starts at the title screen: not when a
/// flag says what to run (benches, flights, timed screenshots, a load, a
/// recording, a fixed camera, a carve, the inventory open) or
/// `--no-title`, so automation behaves as before.
pub(super) fn starts_at_title(args: &RenderArgs) -> bool {
    !(args.no_title
        || args.bench
        || args.offscreen
        || args.fly.is_some()
        || args.exit_after.is_some()
        || !args.screenshot_at.is_empty()
        || args.edit.load.is_some()
        || args.edit.record.is_some()
        || args.camera.is_some()
        || args.carve
        || args.gui.inventory)
}

impl App {
    /// Draw the menus and the HUD with `theme` from now on (the pack's
    /// fonts installed).
    pub(super) fn set_theme(&mut self, theme: crate::menu::theme::Theme) {
        let theme = std::sync::Arc::new(theme);
        self.hud.theme = theme.clone();
        self.menu.theme = theme;
    }

    /// Grab or release the mouse as a transition says; save the
    /// settings when their screen closed with changes.
    pub(super) fn transition(&mut self, t: Transition) {
        match t {
            Transition::None => {}
            Transition::Opened => {
                self.set_inventory(false);
                self.set_grab(false);
            }
            Transition::Closed => self.set_grab(true),
        }
        if self.menu.state.top() != Some(Screen::Settings) {
            if self.menu.dirty {
                self.save_settings();
            }
            // The next frame, with the world home.
            self.menu.apply |= self.machine.apply_pending();
        }
    }

    /// Run the saved machine settings the session takes at Apply (the
    /// Video tab's Apply, or the settings screen closing): the streaming
    /// knobs at once; a view or simulation distance reloads the world at
    /// its new size after the next frame drew the loading screen.
    fn apply_machine(&mut self) {
        self.menu.apply = false;
        let Some((old, new)) = self.machine.apply() else {
            return;
        };
        let gpu = self.gfx.as_mut().map(|g| g.renderer.gpu_world_mut());
        crate::apply::apply_live(&mut self.scene, gpu, &old, &new);
        if crate::apply::needs_reload(&old, &new) {
            self.reload = Some(super::Reload { old, shown: false });
        }
    }

    /// The reload an Apply asked for, once its loading screen is on
    /// screen (or at once without a window) and the world is home (a
    /// frame keeps it from the simulation thread while a reload waits,
    /// `App::frame`). A size that cannot be taken leaves
    /// the old one running and says why.
    fn reload_due(&mut self) {
        if !self.scene.world.is_home()
            || !self
                .reload
                .as_ref()
                .is_some_and(|r| r.shown || self.gfx.is_none())
        {
            return;
        }
        let Some(super::Reload { old, .. }) = self.reload.take() else {
            return;
        };
        let windowed = self.gfx.is_some();
        if let Err(e) = self.reload_world() {
            log::error!("settings: {e:#}");
            let now = &mut self.machine.effective;
            now.view = old.view.clone();
            now.streaming.brick_pool_capacity = old.streaming.brick_pool_capacity;
            now.streaming.chunk_pool_capacity = old.streaming.chunk_pool_capacity;
            self.machine.status = format!("view not applied: {e:#}");
            if windowed && self.gfx.is_none() {
                // Not even the old size could be made again.
                self.error = Some(e);
                self.quit = true;
            }
        }
    }

    /// Reload the world at the running settings' size: the scene, then
    /// the renderer. On error the world and the renderer are at the size
    /// they had (or, if that no longer fits either, there is no
    /// renderer).
    fn reload_world(&mut self) -> anyhow::Result<()> {
        if self.net.is_on() {
            anyhow::bail!(
                "leave the game (/leave) before changing the view or simulation distance"
            );
        }
        let start = std::time::Instant::now();
        let config = crate::scene::machine_world_config(&self.args, &self.machine.effective)?;
        let before = self.scene.world.config.clone();
        self.edit.release();
        self.scene.resize_world(&config)?;
        let mut result = Ok(());
        if let Some(gfx) = self.gfx.take() {
            let dir = self.args.shader_dir.clone();
            let (shell, made) = gfx.remake_renderer(&mut self.scene.world, dir.clone());
            let renderer = match made {
                Ok(r) => r,
                Err(e) => {
                    // The size the GPU held until now.
                    self.scene.resize_world(&before)?;
                    result = Err(e);
                    shell
                        .renderer(&mut self.scene.world, dir)
                        .context("making the renderer again at the old size")?
                }
            };
            self.gfx = Some(shell.with(renderer));
            self.setup_renderer();
        }
        self.world_replaced();
        if result.is_ok() {
            log::info!(
                "settings: the world reloaded at {} levels, simulating {} m, in {:.1} s",
                config.levels.len(),
                self.machine.effective.view.sim_distance_m,
                start.elapsed().as_secs_f64()
            );
        }
        result
    }

    /// The frame put the last resolution and upscaler that fitted in GPU
    /// memory back (`crate::apply::check_targets`): the settings menu and
    /// the saved file take them, and the menu says why.
    fn targets_went_back(&mut self) {
        let render = &mut self.scene.settings;
        if let Some(choice) = crate::settings::UpscalerChoice::of(render) {
            self.machine.set_upscaler(choice, render);
        }
        self.save_settings();
        let why = "the resolution or upscaler picked does not fit in GPU memory: back to the last that did";
        log::warn!("settings: {why}");
        self.machine.status = why.into();
        self.menu.status = why.into();
    }

    /// While the settings change: the field of view and the mouse take
    /// the preferences (the pages write those, not the camera).
    pub(super) fn settings_live(&mut self) {
        self.reload_due();
        if std::mem::take(&mut self.targets_reverted) {
            self.targets_went_back();
        }
        if self.menu.apply && self.scene.world.is_home() {
            self.apply_machine();
        }
        if self.menu.dirty {
            self.prefs.apply_fov(&mut self.scene.camera);
            self.prefs.apply_mouse(&mut self.fly);
            self.player.eye_smoothing = self.prefs.camera.step_smoothing();
        }
    }

    /// Write the machine settings (preset, quality knobs, volumes) and
    /// `prefs.toml` (look choices, camera, mouse, sound switches,
    /// bindings).
    fn save_settings(&mut self) {
        self.menu.dirty = false;
        self.machine.save_from(&self.scene.settings);
        let b = &self.actions.bindings;
        self.prefs.controls = (*b != crate::actions::Bindings::default()).then(|| b.clone());
        self.menu.status = match &self.prefs_path {
            Some(path) => match self.prefs.save(path) {
                Ok(()) => {
                    log::info!("prefs: saved {}", path.display());
                    format!("settings saved ({})", self.machine.status)
                }
                Err(e) => {
                    log::error!("prefs: {e:#}");
                    format!("settings not saved: {e:#}")
                }
            },
            None => "settings kept for this session (no settings file)".into(),
        };
    }

    /// While a rebind waits, the next key, mouse button or wheel turn is
    /// its input (`Menu::capture_input`); returns whether `event` was
    /// taken.
    pub(super) fn capture(&mut self, event: &WindowEvent) -> bool {
        if self.menu.capture.is_none() {
            return false;
        }
        let (input, pressed) = match event {
            WindowEvent::KeyboardInput { event, .. } if !event.repeat => match event.physical_key {
                PhysicalKey::Code(c) => (Input::Key(c), event.state == ElementState::Pressed),
                PhysicalKey::Unidentified(_) => return false,
            },
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => (Input::Mouse(*button), true),
            WindowEvent::MouseWheel { delta, .. } => {
                let up = match delta {
                    MouseScrollDelta::LineDelta(_, y) => *y > 0.0,
                    MouseScrollDelta::PixelDelta(p) => p.y > 0.0,
                };
                (if up { Input::WheelUp } else { Input::WheelDown }, true)
            }
            _ => return false,
        };
        let held = Mods::held(self.modifiers);
        self.menu
            .capture_input(input, pressed, held, &mut self.actions.bindings)
    }

    /// Esc while no text field has the keyboard: the pause menu while
    /// playing, else back (the inventory closes first).
    pub(super) fn escape(&mut self) {
        if self.hud.inventory {
            self.set_inventory(false);
            return;
        }
        let t = if self.menu.state.is_open() {
            self.menu.confirm = None;
            self.menu.state.escape()
        } else {
            self.menu.open(Screen::Pause, &self.save_path)
        };
        self.transition(t);
    }

    /// Do what a menu asked for this frame.
    pub(super) fn menu_action(&mut self, action: MenuAction) {
        let t = match action {
            MenuAction::None => Transition::None,
            MenuAction::Open(screen) => self.menu.open(screen, &self.save_path),
            MenuAction::Back => {
                self.menu.confirm = None;
                self.menu.status.clear();
                self.menu.state.back()
            }
            MenuAction::Play => self.menu.state.play(),
            MenuAction::Continue(path) | MenuAction::Load(path) => {
                if self.load_slot(path) {
                    self.menu.state.play()
                } else {
                    self.menu.status = self.edit.status.clone();
                    Transition::None
                }
            }
            MenuAction::NewWorld(world) => {
                if self.new_world(&world) {
                    self.menu.state.play()
                } else {
                    self.menu.status = self.edit.status.clone();
                    Transition::None
                }
            }
            MenuAction::Save(path) => {
                self.save_path = path;
                self.save();
                self.menu.saves.refresh();
                self.menu.status = self.edit.status.clone();
                Transition::None
            }
            MenuAction::QuitToTitle => {
                self.menu.saves.refresh();
                self.menu.status.clear();
                self.menu.state.back_to_title()
            }
            MenuAction::Quit => {
                self.quit = true;
                Transition::None
            }
            MenuAction::Time(r) => {
                let s = &mut self.scene;
                self.menu.status = if self.net.client().is_some() {
                    "the time of day is the host's".into()
                } else {
                    crate::sky::apply(&mut s.world, &mut s.day, r)
                };
                Transition::None
            }
            MenuAction::Host(port) => match self.start_net(Some(port), None) {
                Ok(msg) => {
                    self.edit.status = msg;
                    self.menu.state.play()
                }
                Err(e) => {
                    self.menu.status = format!("{e:#}");
                    Transition::None
                }
            },
            MenuAction::Join(addr) => match self.start_net(None, Some(&addr)) {
                Ok(msg) => {
                    self.edit.status = msg;
                    self.menu.state.play()
                }
                Err(e) => {
                    self.menu.status = format!("{e:#}");
                    Transition::None
                }
            },
            MenuAction::Leave => {
                self.menu.status = self.leave_net();
                Transition::None
            }
        };
        self.transition(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct TestCli {
        #[command(flatten)]
        render: RenderArgs,
    }

    fn args(flags: &[&str]) -> RenderArgs {
        let mut v = vec!["lithium"];
        v.extend_from_slice(flags);
        TestCli::parse_from(v).render
    }

    #[test]
    fn automation_bypasses_the_title_screen() {
        assert!(starts_at_title(&args(&[])));
        assert!(starts_at_title(&args(&["--seed", "3", "--overlay"])));
        for flags in [
            &["--no-title"][..],
            &["--bench"],
            &["--offscreen"],
            &["--fly", "0,0,-50"],
            &["--exit-after", "20"],
            &["--screenshot-at", "3"],
            &["--load", "saves/x.lith"],
            &["--record", "x.rec"],
            &["--camera", "0,40,0,0,0"],
            &["--carve"],
            &["--inventory"],
        ] {
            assert!(!starts_at_title(&args(flags)), "{flags:?}");
        }
    }
}
