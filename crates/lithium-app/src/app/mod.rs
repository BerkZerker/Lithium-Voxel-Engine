//! The interactive app: one winit window, a wgpu surface, the renderer,
//! the streamer, fly camera and egui overlay (ARCHITECTURE §9).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use lithium_render::RenderTarget;
use lithium_render::wgpu;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{ModifiersState, PhysicalKey};
use winit::window::{CursorGrabMode, WindowId};

use crate::ab::panel::AbPanel;
use crate::bench::{FlightBench, FrameSample};
use lithium_core::object::physics::PhysicsReport;

use crate::carve::carve_at_look;
use crate::cli::RenderArgs;
use crate::editing::EditTool;
use crate::fly::FlyController;
use crate::gfx::{Gfx, present_mode, save_screenshot};
use crate::hud::{self, Hud};
use crate::overlay::OverlayState;
use crate::persist::DEFAULT_SAVE_PATH;
use crate::player::PlayerView;
use crate::profile::{CpuStages, FrameHistory, FrameRecord};
use crate::scene::Scene;
use crate::settings::{LiveSettings, MachineSettings};

/// Run the interactive app until the window closes.
/// Two Space presses closer than this switch walking and flying.
mod console;
mod files;
mod gui;
mod input;
mod menu;
mod net;

/// How long a frame waits for a step that is running before it is drawn
/// without the world: half a step, so a step of heavy physics (2 to 3
/// ms) costs the frame that wait and not a frame of the world standing;
/// only a tick or step longer than this shows.
const WORLD_WAIT: Duration = Duration::from_millis(4);

/// How far behind the world's last step the camera shows the player, in
/// steps beyond the one it interpolates over: a step may start this late
/// (4 ms) without the camera running out of steps to show.
const CAMERA_SLACK_STEPS: f64 = 0.5;

pub(crate) fn run(args: &RenderArgs) -> Result<()> {
    let (session, random) = args.with_session_seed();
    let args = &session;
    if random {
        log::info!(
            "world seed {} (random for this session; reproduce it with --seed {})",
            args.world_seed(),
            args.world_seed()
        );
    }
    let machine = LiveSettings::interactive(args)?;
    let mut scene = Scene::build(args, &machine.effective)?;
    if random {
        scene.seed_note = "random this session";
    }
    if let Some(path) = &args.edit.load {
        scene.load_from(path, args.camera.is_some())?;
    }
    if let Some(path) = &args.edit.record {
        scene.start_recording(path);
    }
    if args.preload {
        scene.stream_in(Duration::from_secs_f32(args.stream_timeout.max(0.1)));
    }
    // The player's preferences (prefs.toml beside the settings file;
    // none for --no-settings and benches): look choices, field of view,
    // vsync, mouse, sound switches and bindings.
    let prefs_path = crate::settings::prefs::path_beside(machine.path.as_deref());
    let prefs = prefs_path
        .as_deref()
        .map(crate::settings::prefs::Prefs::load)
        .unwrap_or_default();
    let vsync = prefs.apply_at_start(
        args,
        &mut scene.settings,
        &mut scene.wind.sway_on,
        &mut scene.camera,
    );
    let mut fly = FlyController::default();
    prefs.apply_mouse(&mut fly);
    let mut actions = crate::actions::ActionInput::default();
    actions.bindings = prefs.bindings();
    let mut audio =
        crate::audio::AudioView::interactive(&args.audio, &machine.effective.audio, &mut scene)?;
    if prefs.audio.muted {
        audio.toggle_mute();
    }
    if !prefs.audio.music {
        audio.toggle_music();
    }
    let ab = AbPanel::new(&scene, args.ab_panel);
    let event_loop = EventLoop::new().context("creating the event loop")?;
    let edit = EditTool::with_tools(&scene.pack.tools, &scene.pack.gusts, &scene.pack.materials);
    let torch = crate::torch::TorchTool::new(&scene.pack.torch, args.torch.held_torch);
    let held_view =
        crate::view_model::HeldView::new(&scene.pack.view_models, &args.view_model, !args.bench);
    let mut hud = Hud::new(
        &scene.pack.items,
        &scene.pack.id.name,
        machine.path.as_deref(),
        !args.gui.no_hud,
    );
    hud.perf = args.gui.perf_overlay.unwrap_or(true);
    let theme = std::sync::Arc::new(crate::menu::theme::Theme::new(
        &scene.pack.ui,
        &scene.pack.id.name,
        crate::menu::theme::Fonts::default(),
    ));
    hud.theme = theme.clone();
    let save_path = args
        .edit
        .save
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_SAVE_PATH));
    let saves_dir = save_path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    let title = menu::starts_at_title(args);
    let menu = crate::menu::Menu::new(theme, title, &saves_dir);
    let console =
        crate::console::ConsoleState::new(crate::console::registry(&scene), args.commands.clone());
    hud.inventory = args.gui.inventory;
    let player = PlayerView::with_smoothing(prefs.camera.step_smoothing());
    let host =
        lithium_core::Host::start(player.publisher()).context("starting the simulation thread")?;
    let mut app = App {
        args: args.clone(),
        scene,
        gfx: None,
        fly,
        overlay: OverlayState {
            visible: args.overlay,
            vsync,
            reset_history: false,
            time_request: None,
        },
        history: FrameHistory::default(),
        last_frame: Instant::now(),
        prev_busy_ms: 0.0,
        started: Instant::now(),
        started_step: 0,
        flown_m: 0.0,
        reload: None,
        good_targets: None,
        targets_reverted: false,
        carve_pending: args.carve,
        bench_drops: None,
        bench: args.bench.then(FlightBench::default),
        edit,
        player,
        walking: args.bench_walk.is_some()
            || !(args.flying
                || args.offscreen
                || args.bench
                || args.fly.is_some()
                || args.camera.is_some()),
        actions,
        modifiers: ModifiersState::empty(),
        save_path,
        grabbed: false,
        screenshot_requested: false,
        physics: PhysicsReport::default(),
        error: None,
        machine,
        pipeline_builds: 0,
        torch,
        held_view,
        audio,
        ab,
        hud,
        menu,
        quit: false,
        prefs,
        prefs_path,
        radial: Default::default(),
        console,
        waiting: Vec::new(),
        host,
        net: crate::net::Net::Off,
        outbox: Default::default(),
        figures: Vec::new(),
        invites: None,
    };
    app.reselect();
    // After --load and --record: the spawn is in the recording, a loaded
    // save's player is taken over.
    if app.args.net.join.is_none() {
        app.player.attach(&mut app.scene)?;
        crate::carry::adopt(&app.scene, &mut app.edit, app.player.id);
    }
    if app.args.net.host.is_some() || app.args.net.join.is_some() {
        let (host, join) = (app.args.net.host, app.args.net.join.clone());
        app.edit.status = app.start_net(host, join.as_deref())?;
    }
    if let Some(path) = app.args.net.invite.clone() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading the invite {}", path.display()))?;
        app.edit.status = app.join_invite(&text)?;
    }
    if app.walking {
        log::info!("walk mode (F to fly)");
    }
    event_loop.run_app(&mut app).context("event loop")?;
    app.host
        .take(&mut app.scene.world, &mut app.scene.session, None);
    app.scene.finish_recording()?;
    if let Some(b) = &app.bench {
        let report = b.report(&app.args, app.flown_m);
        report.print();
        // Whether the world kept up with real time.
        let real = app.started.elapsed().as_secs_f64();
        let sim = (app.scene.world.clock.step - app.started_step) as f64
            / lithium_core::clock::STEPS_PER_SECOND as f64;
        println!(
            "simulation clock: {sim:.1} s simulated in {real:.1} s real ({:.0} % of real time)",
            100.0 * sim / real.max(1e-9)
        );
        app.audio.print_timings();
        if let Some(path) = &app.args.bench_frames {
            b.write_frames(path)?;
        }
        if let Some(path) = &app.args.bench_json {
            report.write_json(path)?;
        }
    }
    match app.error.take() {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App {
    args: RenderArgs,
    scene: Scene,
    gfx: Option<Gfx>,
    fly: FlyController,
    overlay: OverlayState,
    /// Frame times and CPU stages for the overlay.
    history: FrameHistory,
    last_frame: Instant,
    /// The last frame's time from its start to its bench record (the
    /// bench's time outside frames).
    prev_busy_ms: f32,
    /// When the window appeared (for `--exit-after`).
    started: Instant,
    /// The world's clock step when `started` was set (the bench's
    /// simulated-time line).
    started_step: u64,
    /// Distance moved by `--fly`.
    flown_m: f64,
    /// `--carve` waits until the view has streamed in.
    carve_pending: bool,
    /// `--bench-objects`: where the boxes drop, when next and the round.
    bench_drops: Option<(glam::DVec3, Instant, u32)>,
    bench: Option<FlightBench>,
    /// Brush, pick, painting and undo history.
    edit: EditTool,
    /// Torches: the torch item places one, Q with it held toggles the held
    /// light.
    torch: crate::torch::TorchTool,
    /// The tools and the torch drawn in the hands (presentation only).
    held_view: crate::view_model::HeldView,
    /// The player entity and the camera placed from it.
    player: PlayerView,
    /// Walk (true) or fly (F toggles): the player's input mode.
    walking: bool,
    /// The action table and the held inputs (`actions.rs`).
    actions: crate::actions::ActionInput,
    /// Keyboard modifiers (chords such as Ctrl+Z).
    modifiers: ModifiersState,
    /// F5 / F9 file.
    save_path: PathBuf,
    grabbed: bool,
    screenshot_requested: bool,
    /// What the last physics update did (overlay).
    physics: PhysicsReport,
    error: Option<anyhow::Error>,
    /// Machine settings: presets, the settings file, calibration.
    machine: LiveSettings,
    /// The world reload an Apply is waiting to run.
    reload: Option<Reload>,
    /// The render target settings of the last frame that fitted in GPU
    /// memory, and whether a frame just went back to them
    /// (`crate::apply::check_targets`).
    good_targets: Option<crate::apply::Targets>,
    targets_reverted: bool,
    /// The renderer's pipeline build count last frame (a change interrupts
    /// calibration).
    pipeline_builds: u64,
    /// The sound engine.
    audio: crate::audio::AudioView,
    /// The A/B panel (F3) and its flip key (F4).
    ab: AbPanel,
    /// The hotbar, top line, performance overlay and inventory.
    hud: Hud,
    /// The title, pause, settings, world, save and load screens.
    menu: crate::menu::Menu,
    /// A menu's Quit was clicked: the event loop exits after this frame.
    quit: bool,
    /// The player's preferences (`settings/prefs.rs`).
    prefs: crate::settings::prefs::Prefs,
    /// The hold-Q radial menu of the held item's options.
    radial: crate::hud::radial::Radial,
    /// `prefs.toml`, `None` when this session keeps no files.
    prefs_path: Option<PathBuf>,
    /// The console (`/`, T) and the `--command` lines waiting to run.
    console: crate::console::ConsoleState,
    /// Actions that came while the simulation thread had the world, done
    /// in order at the next frame with it.
    waiting: Vec<input::Waiting>,
    /// The simulation thread, which steps the world between the frames'
    /// work on it (`lithium_core::Host`).
    host: lithium_core::Host,
    /// Multiplayer: off, hosting or joined (`crate::net`).
    net: crate::net::Net,
    /// A client's requests waiting to be sent (`crate::net::Authority`).
    outbox: crate::net::Outbox,
    /// Remote players' figures this frame (scratch, `crate::net::avatars`).
    figures: Vec<lithium_core::particle::ParticlePoint>,
    /// A secure host's key and the addresses its invites name
    /// (`--public-address`).
    invites: Option<(lithium_net::HostKey, Vec<std::net::SocketAddr>)>,
}

impl App {
    fn set_grab(&mut self, grab: bool) {
        let Some(gfx) = &self.gfx else {
            return;
        };
        let w = &gfx.window;
        if grab {
            let ok = w
                .set_cursor_grab(CursorGrabMode::Locked)
                .or_else(|_| w.set_cursor_grab(CursorGrabMode::Confined));
            if let Err(e) = ok {
                log::warn!("cursor grab failed: {e}");
                return;
            }
            w.set_cursor_visible(false);
        } else {
            if let Err(e) = w.set_cursor_grab(CursorGrabMode::None) {
                log::warn!("cursor release failed: {e}");
            }
            w.set_cursor_visible(true);
            self.fly.release_all();
            self.actions.release_all();
            self.radial.cancel();
            self.edit.release();
        }
        self.grabbed = grab;
    }

    /// Switch between flying and walking (F): the
    /// player's next input carries the mode, and its controller puts the
    /// body down or lifts it off at that step.
    fn toggle_walk(&mut self) {
        self.walking = !self.walking;
        log::info!("{} mode", if self.walking { "walk" } else { "fly" });
    }

    fn frame(&mut self) {
        // Frame pacing: wait for the GPU before the clock and the input, so
        // the frame's work after the wait overlaps the frames queued ahead
        // and the frame starts follow the GPU's cadence.
        let paced = Instant::now();
        if let Some(gfx) = &self.gfx {
            gfx.renderer.wait_for_frame(crate::gfx::FRAMES_AHEAD);
        }
        let pace_ms = paced.elapsed().as_secs_f32() * 1000.0;
        let now = Instant::now();
        let interval = now - self.last_frame;
        let dt = interval.as_secs_f32().min(0.1);
        self.last_frame = now;
        // The swapchain image before the world: the wait for it (a whole
        // frame time where presents are synchronised) must not hold the
        // world, which stays with the simulation thread until the frame's
        // work on it starts.
        let surface = self.acquire();
        let acquire_ms = now.elapsed().as_secs_f32() * 1000.0;
        let mut cpu = CpuStages::default();
        let mut mark = Instant::now();
        // Milliseconds since the previous mark; moves the mark.
        let mut lap = || {
            let t = Instant::now();
            let ms = (t - mark).as_secs_f32() * 1000.0;
            mark = t;
            ms
        };
        // The world comes home for the frame's work on it, unless a long
        // step is running: that frame is drawn without it ("held"): no
        // input reaches the world (the actions wait), no streaming, the
        // GPU mirror as the last frame left it, the camera's look live.
        let home = self.host.take(
            &mut self.scene.world,
            &mut self.scene.session,
            Some(WORLD_WAIT),
        );
        cpu.sim = lap();
        let sim = self.host.take_stats();
        if let Some(report) = sim.physics {
            self.physics = report;
        }
        let beat = self.host.beat();
        self.scene.ahead = beat.map_or(0.0, |b| b.ahead(Instant::now()));
        'frame: {
            if home {
                self.net_poll();
            }
            // The player's input from its next step on (a command when it
            // changed); the camera follows the player's steps.
            // An open menu pauses the world (single player): no input, no
            // steps, no painting; streaming and drawing go on.
            // A networked world never pauses: others play in it.
            let paused = self.menu.state.pauses_sim() && !self.net.is_on();
            if self.radial.due(now) && self.grabbed && !paused && home {
                self.open_radial();
            }
            let held = if let Some(deg) = self.args.bench_walk {
                self.scene.camera.yaw += deg.to_radians() * dt;
                let mut k = FlyController::default();
                k.set(crate::actions::Action::MoveForward, true);
                k
            } else if self.grabbed {
                self.fly
            } else {
                FlyController::default()
            };
            if !paused && home {
                self.net_send_input(&held);
            }
            if let Some(v) = self.args.fly.filter(|_| self.ab.frozen.is_none()) {
                self.scene.fly(v, dt);
                self.flown_m += (v.length() * dt) as f64;
            }
            self.scene.keep_camera_in_world();

            cpu.update += lap();
            let scene = &mut self.scene;
            if home {
                // Streaming: never waits for the workers; inserts are budgeted.
                scene
                    .streamer
                    .update(&mut scene.world, scene.camera.position);
            }
            cpu.streaming = lap();
            if home {
                if paused {
                    // The simulation thread's clock starts anew after the
                    // pause.
                    scene.session.reset_pacing();
                }
                self.net_after_steps();
                self.net_predict();
                crate::record::print_step_hashes(&mut self.scene.session);
            }
            let scene = &mut self.scene;
            if let Some(c) = self.ab.frozen {
                // The A/B panel holds the view (the look may change the fov).
                let cam = &mut scene.camera;
                (cam.position, cam.yaw, cam.pitch) = (c.position, c.yaw, c.pitch);
            } else if self.args.fly.is_none() {
                // Between the player's steps by real time, half a step
                // behind the last: a step that ran late (the frame held the
                // world, the thread woke late) is still there when the
                // camera reaches it, so the motion is even at any frame rate.
                let alpha = scene.ahead - CAMERA_SLACK_STEPS;
                if home {
                    self.player.place_camera(scene, dt, alpha);
                } else if let Some(b) = beat {
                    self.player.follow_held(&mut scene.camera, b.step, alpha);
                }
                scene.keep_camera_in_world();
            }
            if home {
                // The world has caught up with the player: what waited for it.
                self.run_waiting_actions();
                let scene = &mut self.scene;
                scene.note_anchor();
                // The wind's CPU side: emitter lifetimes.
                scene.wind.update(&mut scene.world);
                let walker = self.player.walker(scene);
                let audio = Instant::now();
                self.audio.update(scene, dt, walker);
                cpu.audio = audio.elapsed().as_secs_f32() * 1000.0;
                cpu.update += lap() - cpu.audio;
                if self.carve_pending && scene.streamer.stats().fully_loaded() {
                    self.carve_pending = false;
                    carve_at_look(&mut scene.world, &scene.camera, self.args.carve_radius);
                }
                self.run_pending_commands();
                self.bench_drop(now);
                crate::carry::update(&mut self.scene, &mut self.edit, self.player.id);
                let scene = &mut self.scene;
                // This frame's foliage sway: drawn, and seen by the pick.
                let wind_time = crate::wind::presentation_time(&scene.world, scene.ahead);
                scene
                    .wind
                    .present(&scene.world, &scene.pack.sway, wind_time);
                // Pick under the crosshair; paint while a button is held.
                crate::building::movers(scene, &mut self.edit.build.movers);
                let settings = &scene.settings;
                // The moving water the last frame drew: the pick stops at it.
                let moving = self.gfx.as_mut().map(|g| &g.renderer.water_input().moving);
                if !paused {
                    self.edit.update(
                        &mut scene.world,
                        &scene.camera,
                        now,
                        |l, d| settings.trace_distance(l, d),
                        &scene.wind.sway,
                        moving,
                    );
                }
            } else {
                cpu.update += lap();
            }

            // Without an image (the window is hidden) nothing is drawn.
            let (Some(gfx), Some((frame, suboptimal))) = (self.gfx.as_mut(), surface) else {
                break 'frame;
            };
            let view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            let scene = &mut self.scene;
            let target = RenderTarget::View {
                view: &view,
                format: gfx.config.format,
            };
            gfx.renderer.set_delta_time(dt);
            // The carried object where the camera holds it (presentation).
            gfx.renderer
                .set_carried(self.edit.carry.shift(&scene.camera));
            let held = crate::view_model::HeldInputs {
                item: self
                    .hud
                    .hotbar
                    .item(&scene.pack.items)
                    .map(|i| i.name.as_str()),
                torch_lit: self.torch.held,
                using: self.edit.held_mode() == Some(crate::brush::EditMode::Remove),
                swings: self.edit.swings,
                walking: self.walking,
                visible: self.hud.shown,
                eye: scene.camera.position,
                dt,
            };
            gfx.renderer
                .set_view_model_frame(self.held_view.frame(&held));
            if home {
                let wind_time = crate::wind::presentation_time(&scene.world, scene.ahead);
                gfx.renderer
                    .set_wind(scene.wind.uniform(&scene.world, wind_time));
                gfx.renderer.set_sky_time(wind_time);
                gfx.renderer
                    .set_torches(self.torch.lights(scene, &scene.camera));
                gfx.renderer.set_sway(scene.wind.sway);
                let feet = self.player.feet(scene).map(|f| f.0);
                crate::water::present(scene, &mut gfx.renderer, dt, wind_time, feet);
                if self.net.is_on()
                    && let Some(sys) = scene.session.entities_as::<lithium_entity::EntitySystem>()
                {
                    // Remote players first: the particle pass keeps the
                    // first points when there are too many.
                    let input = gfx.renderer.water_input();
                    let alpha = scene.ahead.clamp(0.0, 1.0);
                    self.figures.clear();
                    crate::net::avatars::draw(
                        sys,
                        self.player.id,
                        alpha,
                        input.anchor,
                        &mut self.figures,
                    );
                    input.spray.splice(0..0, self.figures.drain(..));
                }
                gfx.renderer
                    .render_frame(&mut scene.world, &scene.camera, &scene.settings, target);
            } else {
                // The world's time stands while a step holds it; the held
                // torch follows the camera.
                gfx.renderer
                    .set_torches(self.torch.lights(scene, &scene.camera));
                gfx.renderer
                    .render_held(&scene.camera, &scene.settings, target);
            }
            let render_stats = gfx.renderer.stats();
            // A resolution or upscaler that did not fit in GPU memory goes
            // back to the last one that did (`App::settings_live` saves it).
            self.targets_reverted |= crate::apply::check_targets(
                &mut self.good_targets,
                &mut scene.settings,
                render_stats.out_of_memory,
            );
            cpu.upload = render_stats.cpu_upload_ms;
            cpu.encode = render_stats.cpu_encode_ms;
            let gui_shot = self.args.gui.screenshot_gui;
            if !gui_shot && std::mem::take(&mut self.screenshot_requested) {
                save_screenshot(&gfx.renderer, &frame.texture);
            }
            let render_ms = lap();
            let (actions, hud_actions, menu_action, console_action) = if home {
                self.paint_gui(&view, &render_stats, now)
            } else {
                crate::gfx::repaint_egui(gfx, &view);
                Default::default()
            };
            let scene = &mut self.scene;
            let Some(gfx) = self.gfx.as_mut() else {
                break 'frame;
            };
            if gui_shot && std::mem::take(&mut self.screenshot_requested) {
                save_screenshot(&gfx.renderer, &frame.texture);
            }
            if home {
                if std::mem::take(&mut self.ab.freeze_requested) {
                    self.ab.toggle_freeze(&scene.camera);
                }
                if std::mem::take(&mut self.ab.copy_requested) {
                    self.ab.copy_look(scene, &mut self.machine);
                }
                if std::mem::take(&mut self.ab.save_requested) {
                    self.ab.save_to_pack(scene, &mut self.machine);
                }
                self.ab
                    .apply_request(scene, &mut self.machine, &self.history);
            }
            cpu.overlay = lap();
            if std::mem::take(&mut self.overlay.reset_history) {
                gfx.renderer.reset_history();
            }

            gfx.renderer.ctx().queue.present(frame);
            if suboptimal {
                // E.g. moved to a display with another scale without a resize
                // event: take the window's current size.
                let size = gfx.window.inner_size();
                log::debug!("surface suboptimal, reconfiguring at {size:?}");
                gfx.config.width = size.width.max(1);
                gfx.config.height = size.height.max(1);
                gfx.reconfigure();
            }
            cpu.present = lap();
            let interval_ms = interval.as_secs_f32() * 1000.0;
            self.history.push(
                FrameRecord {
                    interval: interval_ms,
                    cpu: cpu.total(),
                    gpu: render_stats.gpu_last.total_ms.unwrap_or(0.0),
                },
                &cpu,
                acquire_ms,
            );
            self.ab.meter.on_frame(&self.history);
            // First-run calibration (machine settings) once the view is in.
            let loaded = scene.streamer.stats().fully_loaded();
            let builds = gfx.renderer.pipeline_builds();
            if builds != std::mem::replace(&mut self.pipeline_builds, builds) {
                self.machine.interrupt_calibration();
            }
            let calibrating = self.machine.calibrator.is_some();
            self.machine
                .on_frame(interval_ms, loaded, &mut scene.settings);
            // A finished calibration's preset applies whole, its distances too.
            self.menu.apply |= calibrating && self.machine.calibrator.is_none();
            self.machine.drop_unrunnable_upscaler(&mut scene.settings);
            if let Some(bench) = &mut self.bench {
                let busy_ms = now.elapsed().as_secs_f32() * 1000.0;
                let sample = FrameSample {
                    interval_ms: interval_ms as f64,
                    cpu: &cpu,
                    pace_ms,
                    acquire_ms,
                    render_ms,
                    outside_ms: interval_ms
                        - pace_ms
                        - std::mem::replace(&mut self.prev_busy_ms, busy_ms),
                    stream: scene.streamer.stats(),
                    render: &render_stats,
                    held: !home,
                    tick_ms: (sim.ticks.0 > 0).then_some(sim.ticks.1),
                    eye: scene.camera.position,
                    yaw: scene.camera.yaw,
                    steps: sim.steps,
                    late_ms: sim.late_ms,
                };
                bench.record(&sample, &mut gfx.renderer);
            }
            if !home {
                break 'frame;
            }
            if let Some(r) = self.overlay.time_request.take() {
                let s = &mut self.scene;
                self.edit.status = if self.net.client().is_some() {
                    "the time of day is the host's".into()
                } else {
                    crate::sky::apply(&mut s.world, &mut s.day, r)
                };
            }
            if actions.undo {
                self.edit.undo(&mut self.scene.world);
            }
            if actions.redo {
                self.edit.redo(&mut self.scene.world);
            }
            if actions.save {
                self.save();
            }
            if actions.load {
                self.load();
            }
            self.hud_actions(hud_actions);
            self.menu_action(menu_action);
            self.console_action(console_action);
            self.settings_live();
        }
        // Also in a frame that drew nothing (a hidden window): a host
        // must go on capturing checkpoints and sending, or its world and
        // every client's stop at the next checkpoint.
        if self.scene.world.is_home() {
            self.net_end_frame();
        }
        // The frame is done with the world: the simulation thread steps
        // it until the next frame's work. A paused world (a menu in
        // single player) and one a reload waits for stay home.
        let paused = self.menu.state.pauses_sim() && !self.net.is_on();
        if !paused && self.reload.is_none() && self.scene.world.is_home() {
            self.net_before_lend();
            if let Some(gfx) = self.gfx.as_mut() {
                gfx.renderer.hold_world(&self.scene.world);
            }
            self.host
                .lend(&mut self.scene.world, &mut self.scene.session);
        }
    }

    /// The swapchain image this frame draws to and whether the surface
    /// is suboptimal (still drawn, and reconfigured after the present);
    /// `None` when there is none to draw to now.
    fn acquire(&mut self) -> Option<(wgpu::SurfaceTexture, bool)> {
        let gfx = self.gfx.as_mut()?;
        if gfx.applied_vsync != self.overlay.vsync {
            gfx.applied_vsync = self.overlay.vsync;
            gfx.config.present_mode = present_mode(self.overlay.vsync);
            gfx.reconfigure();
        }
        match gfx.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => Some((t, false)),
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => Some((t, true)),
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => None,
            other => {
                log::warn!("surface: {other:?}, reconfiguring");
                gfx.reconfigure();
                None
            }
        }
    }

    /// `--bench-objects N`: once the view is in, drop the boxes 15 m
    /// behind the starting camera, and again every 4 s.
    fn bench_drop(&mut self, now: Instant) {
        let Some(n) = self.args.bench_objects else {
            return;
        };
        let scene = &mut self.scene;
        if self.bench_drops.is_none() && scene.streamer.stats().fully_loaded() {
            let back = -crate::objects::flat_forward(&scene.camera).as_dvec3() * 15.0;
            self.bench_drops = Some((scene.camera.position + back, now, 0));
        }
        let Some((at, next, round)) = self.bench_drops.as_mut() else {
            return;
        };
        if now >= *next {
            crate::objects::bench_drop(&mut scene.world, *at, n, *round);
            *next = now + std::time::Duration::from_secs(4);
            *round += 1;
        }
    }

    /// Do what the GUI asked for this frame.
    fn hud_actions(&mut self, a: hud::HudActions) {
        if a.reselect {
            self.reselect();
        }
        if a.save {
            let status = self.hud.save(&self.scene.pack.items);
            if !status.is_empty() {
                self.edit.status = status;
            }
        }
        if a.close {
            self.set_inventory(false);
        }
        if a.ab {
            self.ab.visible = !self.ab.visible;
        }
        if a.debug {
            self.overlay.visible = !self.overlay.visible;
        }
    }

    /// Whether `--exit-after` has elapsed.
    fn time_is_up(&self) -> bool {
        self.args
            .exit_after
            .is_some_and(|s| self.started.elapsed() >= Duration::from_secs_f32(s.max(0.0)))
    }
}

impl App {
    /// Give a renderer just made what the app sets once on it: the
    /// upload budgets, the timing split, the ray-query build budget and
    /// the held item's model.
    fn setup_renderer(&mut self) {
        let Some(g) = self.gfx.as_mut() else {
            return;
        };
        let m = &self.machine.effective;
        g.renderer.gpu_world_mut().budget_bytes = m.upload_budget_bytes();
        g.renderer.gpu_world_mut().budget_ms = m.upload_budget_ms();
        g.renderer.set_split_timing(self.args.split_timing);
        if let (Some(a), Some(n)) = (g.renderer.accel_mut(), self.args.rq_build_budget) {
            a.budget = n;
        }
        let t = &self.torch.settings;
        let materials = &self.scene.world.materials;
        self.held_view
            .upload(&mut g.renderer, materials, &t.flame, t.held_size_m);
    }
}

/// A world reload the settings' Apply asked for (`App::reload_due`).
struct Reload {
    /// The settings that ran before it.
    old: MachineSettings,
    /// Whether a frame drew its loading screen.
    shown: bool,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        self.host
            .take(&mut self.scene.world, &mut self.scene.session, None);
        let created = Gfx::create(
            event_loop,
            self.args.size,
            self.overlay.vsync,
            self.args.shader_dir.clone(),
            self.args.trace_backend,
            &mut self.scene.world,
        );
        match created {
            Ok(g) => {
                self.gfx = Some(g);
                self.setup_renderer();
                let Some(g) = self.gfx.take() else {
                    return;
                };
                let pack = &self.scene.pack;
                let fonts = crate::menu::theme::install_fonts(&g.egui.ctx, pack);
                if fonts != crate::menu::theme::Fonts::default() {
                    self.set_theme(crate::menu::theme::Theme::new(
                        &pack.ui,
                        &pack.id.name,
                        fonts,
                    ));
                }
                g.window.request_redraw();
                self.gfx = Some(g);
                self.last_frame = Instant::now();
                self.started = self.last_frame;
                self.started_step = self.scene.world.clock.step;
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if self.capture(&event) {
            return;
        }
        let Some(gfx) = self.gfx.as_mut() else {
            return;
        };
        let ui_shown = self.overlay.visible
            || self.ab.visible
            || self.hud.inventory
            || self.menu.state.is_open()
            || self.console.open;
        let egui_consumed = !self.grabbed
            && ui_shown
            && gfx.egui.state.on_window_event(&gfx.window, &event).consumed;
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                log::debug!("window resized to {}x{}", size.width, size.height);
                gfx.config.width = size.width.max(1);
                gfx.config.height = size.height.max(1);
                gfx.reconfigure();
            }
            WindowEvent::Focused(false) => self.set_grab(false),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(code) = event.physical_key
                    && !(egui_consumed && !self.grabbed)
                {
                    self.key(code, event.state == ElementState::Pressed, event.repeat);
                }
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::MouseInput { state, button, .. } if self.grabbed => {
                self.mouse_button(button, state);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } if !egui_consumed => {
                let over_ui = ui_shown && gfx.egui.ctx.is_pointer_over_egui();
                if !over_ui
                    && !self.hud.inventory
                    && !self.menu.state.is_open()
                    && !self.console.open
                {
                    self.set_grab(true);
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.grabbed || !(egui_consumed || self.hud.inventory || self.console.open) =>
            {
                self.wheel(delta);
            }
            WindowEvent::RedrawRequested => {
                let t = self.started.elapsed().as_secs_f32();
                let before = self.args.screenshot_at.len();
                self.args.screenshot_at.retain(|&at| at > t);
                self.screenshot_requested |= self.args.screenshot_at.len() < before;
                self.frame();
                if self.quit || self.time_is_up() {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _event_loop: &ActiveEventLoop, _id: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && self.grabbed
            && self.radial.takes_mouse()
        {
            self.radial.aim(delta.0, delta.1);
        } else if let DeviceEvent::MouseMotion { delta } = event
            && self.grabbed
            && self.ab.frozen.is_none()
            && self.actions.bindings.bound(crate::actions::Action::Look)
        {
            if self.player.glider.open.is_some() {
                let f = &self.fly;
                let sensitivity = f.sensitivity * self.scene.glider_live.mouse_scale;
                self.player
                    .glider
                    .mouse(sensitivity, f.invert_y, delta.0, delta.1);
            } else {
                self.fly.look(&mut self.scene.camera, delta.0, delta.1);
            }
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(gfx) = &self.gfx {
            gfx.window.request_redraw();
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Tear the window down while the event loop (and with it the
        // Wayland connection) still exists: `run_app` consumes the loop,
        // and dropping egui-winit's clipboard after it segfaulted in
        // smithay-clipboard's worker thread on exit.
        self.gfx = None;
    }
}
