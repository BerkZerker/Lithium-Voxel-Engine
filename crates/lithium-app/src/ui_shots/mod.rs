//! Renders of the GUI without the game (`docs/systems/gui.md`
//! "Rendering the GUI without the game"): every menu screen, the HUD,
//! the inventory, the radial menu and the console, drawn by the real GUI
//! code into egui headless and rasterised on the CPU ([`raster`]) over a
//! painted backdrop or a screenshot. No GPU, window or streaming, so it
//! runs beside benches and other work on the GPU. A pointer can hover or
//! press a widget found by its text, to see the states.
//!
//! `scripts/ui_shots.sh` runs it; `UI_SHOTS_DIR` (default
//! `target/ui-shots`), `UI_SHOTS_ONLY` (shots whose name contains it),
//! `UI_SHOTS_SIZE` (`1920x1080`), `UI_SHOTS_SCALE` (pixels per point, 1)
//! and `UI_SHOTS_BACKDROP` (a PNG behind the GUI) adjust it.

mod raster;
mod rules;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use egui::epaint::{ClippedShape, Shape};
use egui::{Event, Pos2, Rect, Vec2};
use lithium_content::UiStyle;

use crate::actions::Bindings;
use crate::audio::AudioView;
use crate::console::ConsoleState;
use crate::console::LineKind;
use crate::editing::EditTool;
use crate::hud::radial::{Radial, RadialChoice};
use crate::hud::{Hud, HudInputs, MemoryReading, PerfInputs, TopInputs};
use crate::menu::state::SettingsTab;
use crate::menu::theme::Theme;
use crate::menu::{DevToggles, Menu, MenuInputs, Screen, SettingsInputs};
use crate::profile::FrameHistory;
use crate::scene::Scene;
use crate::settings::LiveSettings;
use crate::settings::prefs::Prefs;
pub(crate) use raster::Canvas;

/// Frames run before the pointer moves, and again after it: egui sizes a
/// new area invisibly on its first frame and settles its size over a few,
/// and a press needs the pointer there first. Every shot runs as many, so
/// shots of one view differ only by the pointer.
const SETTLE_FRAMES: usize = 3;

/// Where the pointer is in a shot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Pointer {
    /// Off the window.
    Away,
    /// Over the widget showing this text.
    Hover(&'static str),
    /// Over it with the primary button held.
    Press(&'static str),
}

/// What a shot shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum View {
    /// The hotbar, the top line with a toast, the performance overlay.
    Hud,
    /// The HUD with the inventory open.
    Inventory,
    /// The HUD with the radial menu open, aiming at an option.
    Radial,
    /// The HUD with the console open.
    Console,
    /// A menu screen (and the settings tab when it is Settings).
    Menu(Screen, SettingsTab),
}

/// One shot: a name, what it shows, where the pointer is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shot {
    pub name: &'static str,
    pub view: View,
    pub pointer: Pointer,
}

const fn shot(name: &'static str, view: View, pointer: Pointer) -> Shot {
    Shot {
        name,
        view,
        pointer,
    }
}

const fn menu(s: Screen) -> View {
    View::Menu(s, SettingsTab::Video)
}

/// Every shot `ui_shots` writes.
pub(crate) const SHOTS: &[Shot] = &[
    shot("hud", View::Hud, Pointer::Away),
    shot("inventory", View::Inventory, Pointer::Away),
    shot("inventory-hover", View::Inventory, Pointer::Hover("Blocks")),
    shot("radial", View::Radial, Pointer::Away),
    shot("console", View::Console, Pointer::Away),
    shot("title", menu(Screen::Title), Pointer::Away),
    shot(
        "title-hover",
        menu(Screen::Title),
        Pointer::Hover("New world"),
    ),
    shot(
        "title-press",
        menu(Screen::Title),
        Pointer::Press("New world"),
    ),
    shot("pause", menu(Screen::Pause), Pointer::Away),
    shot(
        "pause-hover",
        menu(Screen::Pause),
        Pointer::Hover("Settings"),
    ),
    shot(
        "pause-press",
        menu(Screen::Pause),
        Pointer::Press("Settings"),
    ),
    shot("settings-video", menu(Screen::Settings), Pointer::Away),
    shot(
        "settings-audio",
        View::Menu(Screen::Settings, SettingsTab::Audio),
        Pointer::Hover("Video"),
    ),
    shot(
        "settings-camera",
        View::Menu(Screen::Settings, SettingsTab::Camera),
        Pointer::Away,
    ),
    shot(
        "settings-controls",
        View::Menu(Screen::Settings, SettingsTab::Controls),
        Pointer::Away,
    ),
    shot("world", menu(Screen::World), Pointer::Away),
    shot("new-world", menu(Screen::NewWorld), Pointer::Away),
    shot("save", menu(Screen::Save), Pointer::Away),
    shot("load", menu(Screen::Load), Pointer::Hover("Delete")),
    shot("dev", menu(Screen::Dev), Pointer::Away),
];

/// The session the GUI reads: a fixed scene and the app's GUI state.
pub(crate) struct Fixture {
    scene: Scene,
    edit: EditTool,
    hud: Hud,
    menu: Menu,
    radial: Radial,
    console: ConsoleState,
    machine: LiveSettings,
    audio: AudioView,
    bindings: Bindings,
    prefs: Prefs,
    vsync: bool,
    overlay: bool,
    ab: bool,
    history: FrameHistory,
    stats: lithium_render::RendererStats,
}

impl Fixture {
    /// The default pack's fixed scene; save slots are listed from
    /// `saves` (made with a few empty files).
    pub(crate) fn new(saves: &Path) -> Self {
        let args = crate::ab::tests_args();
        let scene = Scene::build_fixed(&args).expect("the fixed scene builds");
        let machine = LiveSettings::fixed(&args).expect("the fixed settings");
        let edit =
            EditTool::with_tools(&scene.pack.tools, &scene.pack.gusts, &scene.pack.materials);
        let mut hud = Hud::new(&scene.pack.items, &scene.pack.id.name, None, true);
        hud.perf = true;
        hud.note_status("saved world 2", Instant::now());
        std::fs::create_dir_all(saves).expect("the saves directory");
        for name in ["home base", "river test", "world 2"] {
            let p = saves.join(format!("{name}.lith"));
            if !p.exists() {
                std::fs::write(&p, [0u8; 4096]).expect("a save slot");
            }
        }
        let menu = Menu::new(hud.theme.clone(), true, saves);
        let mut console = ConsoleState::new(crate::console::registry(&scene), Vec::new());
        let now = Instant::now();
        console.push(LineKind::Echo, "/time 18", now);
        console.push(LineKind::Output, "time 18:00", now);
        console.push(LineKind::Echo, "/tp 0 120 0", now);
        console.push(LineKind::Error, "/tp: terrain not loaded at 0 120 0", now);
        Self {
            scene,
            edit,
            hud,
            menu,
            radial: Radial::default(),
            console,
            machine,
            audio: AudioView::off(),
            bindings: Bindings::default(),
            prefs: Prefs::default(),
            vsync: true,
            overlay: false,
            ab: false,
            history: crate::hud::tests::history(),
            stats: crate::hud::tests::stats(),
        }
    }

    /// Use `theme` for the menus and the HUD.
    pub(crate) fn set_theme(&mut self, theme: Arc<Theme>) {
        self.hud.theme = theme.clone();
        self.menu.theme = theme;
    }

    /// Set the GUI state up for `view`.
    fn prepare(&mut self, view: View) {
        self.hud.inventory = view == View::Inventory;
        self.console.open = false;
        self.radial.cancel();
        self.menu.state = crate::menu::state::MenuState::new(false);
        match view {
            View::Radial => {
                self.radial.open_with(
                    [
                        RadialChoice::Shape(crate::brush::BrushShape::Sphere),
                        RadialChoice::Shape(crate::brush::BrushShape::Box),
                        RadialChoice::Shape(crate::brush::BrushShape::Cylinder),
                        RadialChoice::Flatten,
                    ],
                    Some(RadialChoice::Shape(crate::brush::BrushShape::Sphere)),
                );
                self.radial.aim(120.0, 10.0);
            }
            View::Console => {
                self.console.open();
                self.console.input = "ti".into();
            }
            View::Menu(screen, tab) => {
                let current = PathBuf::from("world 2.lith");
                if screen != Screen::Title {
                    self.menu.open(Screen::Pause, &current);
                }
                if screen != Screen::Pause {
                    self.menu.open(screen, &current);
                }
                self.menu.state.tab = tab;
            }
            View::Hud | View::Inventory => {}
        }
    }

    /// Run one frame of the GUI for `view`, as `App::frame` paints it.
    fn frame(
        &mut self,
        ctx: &egui::Context,
        input: egui::RawInput,
        view: View,
    ) -> egui::FullOutput {
        let now = Instant::now();
        let menu_open = matches!(view, View::Menu(..));
        let theme = self.hud.theme.clone();
        let s = &mut self.scene;
        ctx.run_ui(input, |root| {
            let ctx = root.ctx();
            crate::hud::radial::paint(ctx, &self.radial, &theme);
            if view == View::Console {
                crate::console::ui::paint(ctx, &mut self.console, &theme, now);
            }
            if menu_open {
                let mut inputs = MenuInputs {
                    world: &s.world,
                    seed: s.seed,
                    dev: DevToggles {
                        overlay: &mut self.overlay,
                        ab: &mut self.ab,
                        perf: &mut self.hud.perf,
                    },
                    settings: SettingsInputs {
                        render: &mut s.settings,
                        machine: &mut self.machine,
                        audio: &mut self.audio,
                        bindings: &mut self.bindings,
                        prefs: &mut self.prefs,
                        sway: &mut s.wind.sway_on,
                        vsync: &mut self.vsync,
                        fov_deg: s.camera.fov_x.to_degrees(),
                        memory_warning: None,
                    },
                };
                crate::menu::ui(ctx, &mut self.menu, &mut inputs);
            }
            let shown = self.hud.shown;
            let inventory = self.hud.inventory;
            if menu_open {
                (self.hud.shown, self.hud.inventory) = (false, false);
            }
            let mut inputs = HudInputs {
                items: &s.pack.items,
                materials: &s.world.materials,
                edit: &mut self.edit,
                top: TopInputs {
                    world: &s.world,
                    sky: &s.pack.sky,
                    generator: &s.generator,
                    camera: s.camera.position,
                    walking: true,
                    memory: None,
                },
                perf: PerfInputs {
                    history: &self.history,
                    stats: &self.stats,
                    stream: s.streamer.stats(),
                    world: &s.world,
                    water: None,
                    memory: MemoryReading::default(),
                    light: None,
                },
                now,
            };
            crate::hud::ui(ctx, &mut self.hud, &mut inputs);
            (self.hud.shown, self.hud.inventory) = (shown, inventory);
        })
    }

    /// The shapes of `shot`'s last frame at `size` points, and the
    /// context (its textures) that drew them; `each` sees every frame's
    /// output first (to collect texture changes).
    pub(crate) fn run(
        &mut self,
        shot: &Shot,
        size: Vec2,
        ppp: f32,
        mut each: impl FnMut(&egui::Context, &egui::FullOutput),
    ) -> (egui::Context, egui::FullOutput) {
        self.prepare(shot.view);
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        crate::menu::theme::install_fonts(&ctx, &self.scene.pack);
        // A second a frame: fades and animations have finished.
        let mut time = 0.0;
        let mut base = || {
            time += 1.0;
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                time: Some(time),
                ..Default::default()
            }
        };
        let mut out = self.frame(&ctx, base(), shot.view);
        each(&ctx, &out);
        out.textures_delta.clear();
        for _ in 1..SETTLE_FRAMES {
            out = self.frame(&ctx, base(), shot.view);
            each(&ctx, &out);
            out.textures_delta.clear();
        }
        let target = match shot.pointer {
            Pointer::Away => None,
            Pointer::Hover(t) | Pointer::Press(t) => {
                let at = find_text(&out.shapes, t)
                    .unwrap_or_else(|| panic!("shot {}: no text {t:?} drawn", shot.name));
                Some(at)
            }
        };
        for i in 0..SETTLE_FRAMES {
            let mut input = base();
            if let Some(at) = target {
                input.events.push(Event::PointerMoved(at));
                if matches!(shot.pointer, Pointer::Press(_)) && i > 0 {
                    input.events.push(Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            out = self.frame(&ctx, input, shot.view);
            each(&ctx, &out);
            out.textures_delta.clear();
        }
        (ctx, out)
    }
}

/// The centre of the first text shape reading `text`.
pub(crate) fn find_text(shapes: &[ClippedShape], text: &str) -> Option<Pos2> {
    fn walk(s: &Shape, text: &str) -> Option<Pos2> {
        match s {
            Shape::Text(t) if t.galley.text() == text => {
                Some(t.galley.rect.translate(t.pos.to_vec2()).center())
            }
            Shape::Vec(v) => v.iter().find_map(|s| walk(s, text)),
            _ => None,
        }
    }
    shapes.iter().find_map(|c| walk(&c.shape, text))
}

/// A painted stand-in for the world: a sky gradient over stepped voxel
/// hills, so the GUI's translucency shows against light and dark.
pub(crate) fn backdrop(width: u32, height: u32) -> image::RgbaImage {
    let block = (height / 40).max(4);
    let hill = |bx: u32| {
        let x = bx as f32;
        let h = 0.42 + 0.08 * (x * 0.21).sin() + 0.05 * (x * 0.067 + 1.3).sin();
        (h * height as f32 / block as f32) as u32 * block
    };
    image::RgbaImage::from_fn(width, height, |x, y| {
        let top = height - hill(x / block);
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| {
            let c: [u8; 3] = std::array::from_fn(|i| (a[i] + (b[i] - a[i]) * t) as u8);
            image::Rgba([c[0], c[1], c[2], 255])
        };
        if y < top {
            let t = y as f32 / height as f32;
            mix([96.0, 146.0, 206.0], [214.0, 226.0, 232.0], t)
        } else {
            let depth = (y - top) / block;
            let n =
                ((x / block).wrapping_mul(73_856_093) ^ (y / block).wrapping_mul(19_349_663)) % 7;
            let base: [f32; 3] = match depth {
                0 => [86.0, 132.0, 58.0],
                1..=3 => [122.0, 92.0, 62.0],
                _ => [104.0, 104.0, 108.0],
            };
            let k = 0.88 + n as f32 * 0.03;
            mix(base.map(|v| v * k), base, 0.0)
        }
    })
}

/// Every text drawn in `shapes`, with where it is.
fn texts(shapes: &[ClippedShape]) -> Vec<(String, Rect)> {
    fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
        match s {
            Shape::Text(t) => out.push((
                t.galley.text().to_owned(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

/// Hovering and pressing a button, a tab or a slot moves no text on the
/// screen, in every style: nothing changes size when clicked.
#[test]
fn hover_and_press_move_nothing() {
    let dir = std::env::temp_dir().join(format!("lithium-ui-layout-{}", std::process::id()));
    let mut fixture = Fixture::new(&dir.join("saves"));
    let size = Vec2::new(1280.0, 800.0);
    let cases = [
        (menu(Screen::Pause), "Settings"),
        (menu(Screen::Title), "New world"),
        (menu(Screen::Settings), "Audio"),
        (menu(Screen::Load), "Delete"),
        (View::Inventory, "Plants"),
    ];
    for (name, theme) in themes(&fixture) {
        fixture.set_theme(theme);
        for (view, target) in cases {
            let mut at = |pointer| {
                let s = shot("layout", view, pointer);
                texts(&fixture.run(&s, size, 1.0, |_, _| {}).1.shapes)
            };
            let rest = at(Pointer::Away);
            for pointer in [Pointer::Hover(target), Pointer::Press(target)] {
                let now = at(pointer);
                let moved: Vec<String> = rest
                    .iter()
                    .filter(|t| !now.contains(t))
                    .map(|(s, r)| {
                        let to = now.iter().find(|n| &n.0 == s).map(|n| n.1);
                        format!("{s:?} {r:?} -> {to:?}")
                    })
                    .collect();
                assert!(
                    moved.is_empty(),
                    "{name}: {view:?} {pointer:?} moved:\n{}",
                    moved.join("\n")
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The settings of a `ui_shots` run, from the environment.
struct Config {
    dir: PathBuf,
    only: String,
    size: (u32, u32),
    ppp: f32,
    backdrop: Option<PathBuf>,
}

impl Config {
    fn from_env() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let size = var("UI_SHOTS_SIZE")
            .and_then(|s| {
                let (w, h) = s.split_once('x')?;
                Some((w.parse().ok()?, h.parse().ok()?))
            })
            .unwrap_or((1920, 1080));
        Self {
            dir: var("UI_SHOTS_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join("target/ui-shots")),
            only: var("UI_SHOTS_ONLY").unwrap_or_default(),
            size,
            ppp: var("UI_SHOTS_SCALE")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1.0),
            backdrop: var("UI_SHOTS_BACKDROP").map(PathBuf::from),
        }
    }
}

/// The themes to render: the pack's colours in every style, the pack's
/// own first: (directory name, theme).
fn themes(fixture: &Fixture) -> Vec<(String, Arc<Theme>)> {
    let pack = &fixture.scene.pack;
    let fonts = crate::menu::theme::install_fonts(&egui::Context::default(), pack);
    let own = pack.ui.shape.style;
    std::iter::once(own)
        .chain(UiStyle::ALL.into_iter().filter(|&s| s != own))
        .map(|style| {
            let mut t = pack.ui.clone();
            t.shape.style = style;
            let theme = Theme::new(&t, &pack.id.name, fonts);
            (style.name().to_owned(), Arc::new(theme))
        })
        .collect()
}

/// Render every shot (in every theme) to `UI_SHOTS_DIR`, with a contact
/// sheet per theme. `scripts/ui_shots.sh` runs it.
#[test]
#[ignore = "writes PNGs; run by scripts/ui_shots.sh"]
fn ui_shots() {
    let cfg = Config::from_env();
    let (w, h) = cfg.size;
    let back = match &cfg.backdrop {
        Some(p) => image::open(p)
            .unwrap_or_else(|e| panic!("UI_SHOTS_BACKDROP {}: {e}", p.display()))
            .resize_to_fill(w, h, image::imageops::FilterType::Triangle)
            .to_rgba8(),
        None => backdrop(w, h),
    };
    let mut fixture = Fixture::new(&cfg.dir.join("saves"));
    let size = Vec2::new(w as f32, h as f32) / cfg.ppp;
    for (name, theme) in themes(&fixture) {
        fixture.set_theme(theme);
        let dir = cfg.dir.join(&name);
        std::fs::create_dir_all(&dir).expect("the output directory");
        let mut sheet = Vec::new();
        for shot in SHOTS.iter().filter(|s| s.name.contains(&cfg.only)) {
            let t = Instant::now();
            let mut canvas = Canvas::new(&back);
            let (ctx, out) = fixture.run(shot, size, cfg.ppp, |_, o| {
                canvas.textures(&o.textures_delta)
            });
            let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            canvas.draw(&prims, out.pixels_per_point);
            let img = canvas.image();
            let path = dir.join(format!("{}.png", shot.name));
            img.save(&path).expect("write the shot");
            println!(
                "{} ({:.0} ms)",
                path.display(),
                t.elapsed().as_secs_f64() * 1e3
            );
            sheet.push(img);
        }
        if sheet.len() > 1 {
            let path = dir.join("_sheet.png");
            contact_sheet(&sheet).save(&path).expect("write the sheet");
            println!("{}", path.display());
        }
    }
}

/// The shots at a third of their size, four to a row.
fn contact_sheet(shots: &[image::RgbaImage]) -> image::RgbaImage {
    const COLS: u32 = 4;
    let (w, h) = (shots[0].width() / 3, shots[0].height() / 3);
    let rows = (shots.len() as u32).div_ceil(COLS);
    let mut out = image::RgbaImage::from_pixel(COLS * w, rows * h, image::Rgba([0, 0, 0, 255]));
    for (i, s) in shots.iter().enumerate() {
        let t = image::imageops::thumbnail(s, w, h);
        let (x, y) = (i as u32 % COLS * w, i as u32 / COLS * h);
        image::imageops::overlay(&mut out, &t, x as i64, y as i64);
    }
    out
}
