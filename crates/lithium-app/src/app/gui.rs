//! The frame's GUI pass: the menus, the F1 overlay and its panels, the
//! A/B panel, the edit previews and the HUD, painted with egui into the
//! presented frame after the renderer's passes (`docs/systems/gui.md`
//! "When it is drawn").

use std::time::Instant;

use lithium_render::{RendererStats, wgpu};

use super::App;
use crate::edit_overlay::{self, PanelActions, PanelInputs};
use crate::gfx::paint_egui;
use crate::hud::{self, HudInputs, PerfInputs, TopInputs};
use crate::overlay::{self, OverlayInputs};

impl App {
    /// Paint the GUI over `view`; returns what the edit panel, the HUD,
    /// the menus and the console asked for.
    pub(super) fn paint_gui(
        &mut self,
        view: &wgpu::TextureView,
        render_stats: &RendererStats,
        now: Instant,
    ) -> (
        PanelActions,
        hud::HudActions,
        crate::menu::MenuAction,
        crate::console::ui::ConsoleAction,
    ) {
        let Some(gfx) = self.gfx.as_mut() else {
            return Default::default();
        };
        let scene = &mut self.scene;
        self.hud.note_status(&self.edit.status, now);
        let menu_open = self.menu.state.is_open();
        let show_hud = self.hud.perf || (!menu_open && (self.hud.shown || self.hud.inventory));
        if self.hud.perf {
            let renderer = &gfx.renderer;
            self.hud.memory.refresh(now, || renderer.gpu_memory_bytes());
        }
        let light_store = self
            .hud
            .perf
            .then(|| gfx.renderer.light_fill())
            .flatten()
            .map(|fill| hud::LightStore {
                fill,
                ram: gfx.renderer.light_park_stats().bytes,
                ram_budget: (scene.settings.light_park_mb as u64) << 20,
            });
        let water = crate::sim::water_count(scene);
        let mut hud_actions = hud::HudActions::default();
        let show_overlay = self.overlay.visible;
        let show_ab = self.ab.visible;
        if show_ab {
            self.ab.refresh(scene, &mut self.machine);
        }
        let mut actions = PanelActions::default();
        let mut menu_action = crate::menu::MenuAction::None;
        let radial = &self.radial;
        let mut console_action = crate::console::ui::ConsoleAction::default();
        let show_console = self.console.visible(now);
        let console = &mut self.console;
        if show_overlay
            || show_ab
            || show_hud
            || menu_open
            || radial.open
            || show_console
            || self.reload.is_some()
            || self.edit.pick.is_some()
        {
            let inputs = OverlayInputs {
                history: &self.history,
                stats: *render_stats,
                stream: scene.streamer.stats(),
                world: &scene.world,
                camera: &scene.camera,
                physics: self.physics,
                // Only while the F1 overlay shows it: the GUI paints every
                // frame.
                sim: if show_overlay {
                    format!(
                        "{}\n{}\n{}",
                        crate::sim::overlay_line(scene),
                        scene.wind.overlay_line(
                            &scene.world,
                            crate::wind::presentation_time(&scene.world, scene.ahead),
                        ),
                        self.audio.overlay_line()
                    )
                } else {
                    String::new()
                },
                feet: self.player.feet(scene).map(|f| f.0),
                seed: (scene.seed, scene.seed_note),
            };
            let panel_inputs = PanelInputs {
                world: &scene.world,
                stream: scene.streamer.stats(),
                walking: self.walking,
                save_path: &self.save_path.to_string_lossy(),
            };
            let (settings, overlay_state, edit, machine, ab, gui, menu) = (
                &mut scene.settings,
                &mut self.overlay,
                &mut self.edit,
                &mut self.machine,
                &mut self.ab,
                &mut self.hud,
                &mut self.menu,
            );
            let (audio, bindings, prefs) =
                (&mut self.audio, &mut self.actions.bindings, &mut self.prefs);
            let fov_deg = scene.camera.fov_x.to_degrees();
            let seed = scene.seed;
            let (pack, generator, walking) = (&scene.pack, &scene.generator, self.walking);
            let (wind_drawn, sway) = (&mut scene.wind.on, &mut scene.wind.sway_on);
            let theme = gui.theme.clone();
            let reload = &mut self.reload;
            paint_egui(gfx, view, |ctx| {
                if let Some(r) = reload {
                    crate::menu::loading(ctx, &theme, "Applying settings…");
                    r.shown = true;
                }
                crate::hud::radial::paint(ctx, radial, &theme);
                if show_console && !menu_open {
                    console_action = crate::console::ui::paint(ctx, console, &theme, now);
                }
                if menu_open {
                    let mut menu_inputs = crate::menu::MenuInputs {
                        world: inputs.world,
                        seed,
                        dev: crate::menu::DevToggles {
                            overlay: &mut overlay_state.visible,
                            ab: &mut ab.visible,
                            perf: &mut gui.perf,
                        },
                        settings: crate::menu::SettingsInputs {
                            render: settings,
                            machine,
                            audio,
                            bindings,
                            prefs,
                            sway,
                            vsync: &mut overlay_state.vsync,
                            fov_deg,
                            memory_warning: inputs.stats.memory_warning,
                        },
                    };
                    menu_action = crate::menu::ui(ctx, menu, &mut menu_inputs);
                }
                if overlay_state.visible && show_overlay {
                    overlay::ui(ctx, &inputs, settings, overlay_state, machine, wind_drawn);
                    actions = edit_overlay::panel(ctx, edit, &panel_inputs);
                }
                overlay::ab::ui(ctx, ab);
                if !menu_open {
                    edit_overlay::preview(ctx, inputs.camera, edit, &inputs.world.materials);
                    crate::build_overlay::preview(ctx, inputs.camera, &edit.build);
                    if let Some(p) = edit.pick.as_ref().filter(|_| edit.build.tint) {
                        crate::build_overlay::tint(ctx, inputs.camera, inputs.world, p);
                    }
                }
                if show_hud {
                    // While a menu is open only the performance overlay.
                    let (shown, inventory) = (gui.shown, gui.inventory);
                    if menu_open {
                        (gui.shown, gui.inventory) = (false, false);
                    }
                    let mut hud_inputs = HudInputs {
                        items: &pack.items,
                        materials: &inputs.world.materials,
                        edit,
                        top: TopInputs {
                            world: inputs.world,
                            sky: &pack.sky,
                            generator,
                            camera: inputs.camera.position,
                            walking,
                            memory: inputs.stats.memory_warning,
                        },
                        perf: PerfInputs {
                            history: inputs.history,
                            stats: &inputs.stats,
                            stream: inputs.stream,
                            world: inputs.world,
                            water,
                            memory: gui.memory,
                            light: light_store,
                        },
                        now,
                    };
                    hud_actions = hud::ui(ctx, gui, &mut hud_inputs);
                    (gui.shown, gui.inventory) = (shown, inventory);
                }
            });
        }
        (actions, hud_actions, menu_action, console_action)
    }
}
