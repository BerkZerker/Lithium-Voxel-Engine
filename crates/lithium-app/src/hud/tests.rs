use std::time::Instant;

use lithium_content::ContentPack;
use lithium_render::RendererStats;
use lithium_render::timing::{PASS_COUNT, PASS_NAMES};

use super::*;
use crate::profile::{CpuStages, FrameHistory, FrameRecord};

fn pack() -> ContentPack {
    ContentPack::builtin()
}

#[test]
fn hotbar_names_select_and_wheel() {
    let p = pack();
    let items = &p.items;
    let mut h = Hotbar::from_names(items, &["stone", "", "nothing", "pickaxe"]);
    assert_eq!(h.slots[0], items.index_of("stone"));
    assert_eq!(&h.slots[1..3], &[None, None]);
    assert_eq!(h.slots[3], items.index_of("pickaxe"));
    let names = h.names(items);
    assert_eq!(names.len(), HOTBAR_SLOTS);
    assert_eq!(
        (&names[0][..], &names[2][..], &names[3][..]),
        ("stone", "", "pickaxe")
    );
    assert_eq!(Hotbar::from_names(items, &names).slots, h.slots);
    let now = Instant::now();
    assert!(!h.select(0, now));
    // The wheel towards the player is the next slot; it wraps both ways.
    assert!(h.scroll(-1.0, now));
    assert_eq!(h.selected, 1);
    assert!(h.scroll(2.0, now));
    assert_eq!(h.selected, HOTBAR_SLOTS - 1);
    assert!(h.scroll(-1.0, now));
    assert_eq!(h.selected, 0);
    // Touchpad fractions add up.
    assert!(!h.scroll(-0.4, now));
    assert!(h.scroll(-0.7, now));
    assert_eq!(h.selected, 1);
    h.set(1, items.index_of("water"));
    assert_eq!(h.item(items).map(|i| i.name.as_str()), Some("water"));
}

#[test]
fn selection_sets_the_edit_tool_up() {
    let p = pack();
    let items = &p.items;
    let mut edit = EditTool::with_tools(&p.tools, &p.gusts, &p.materials);
    let item = |n: &str| items.get(n);
    apply_selection(&mut edit, item("pickaxe"), &p.materials);
    assert!(edit.brush.breaking.active);
    assert_eq!(edit.preset().name, "pickaxe");
    apply_selection(&mut edit, item("shovel"), &p.materials);
    assert_eq!(edit.preset().name, "shovel");
    assert_eq!(edit.brush.breaking.force, edit.preset().force);
    edit.brush.breaking.force = 9.0;
    apply_selection(&mut edit, item("shovel"), &p.materials);
    assert_eq!(
        edit.brush.breaking.force, 9.0,
        "reselecting keeps the force"
    );
    apply_selection(&mut edit, item("sand"), &p.materials);
    assert!(!edit.brush.breaking.active);
    assert_eq!(Some(edit.brush.material), p.materials.id_of("sand"));
    apply_selection(&mut edit, item("flatten"), &p.materials);
    assert!(edit.brush.flatten && !edit.brush.breaking.active);
    assert_eq!(
        Some(edit.brush.material),
        p.materials.id_of("sand"),
        "flatten lays the last material"
    );
    apply_selection(&mut edit, item("torch"), &p.materials);
    assert!(!edit.brush.flatten && !edit.brush.breaking.active);
    assert!(!edit.build.active);
    apply_selection(&mut edit, item("build"), &p.materials);
    assert!(edit.build.active, "the build item holds the building tool");
    apply_selection(&mut edit, item("stone"), &p.materials);
    assert!(!edit.build.active, "another item puts it away");
    apply_selection(&mut edit, None, &p.materials);
    assert!(!edit.brush.breaking.active && !edit.build.active);
}

#[test]
fn hud_starts_from_the_pack_or_its_file() {
    let p = pack();
    let hud = Hud::new(&p.items, "default", None, true);
    assert_eq!(hud.hotbar.names(&p.items)[0], "stone");
    assert!(hud.save(&p.items).contains("no settings file"));
    let dir = std::env::temp_dir().join(format!("lithium-hudfile-{}", std::process::id()));
    let settings = dir.join("settings.toml");
    let mut hud = Hud::new(&p.items, "default", Some(&settings), true);
    hud.hotbar.set(0, p.items.index_of("torch"));
    assert_eq!(hud.save(&p.items), "");
    let again = Hud::new(&p.items, "default", Some(&settings), true);
    assert_eq!(again.hotbar.slots, hud.hotbar.slots);
    let other = Hud::new(&p.items, "other", Some(&settings), true);
    assert_eq!(other.hotbar.names(&p.items)[0], "stone", "per pack");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn toasts_follow_the_status_and_fade() {
    let p = pack();
    let mut hud = Hud::new(&p.items, "default", None, true);
    let t0 = Instant::now();
    hud.note_status("saved", t0);
    assert_eq!(fade(hud.toast_at, TOAST, t0), 1.0);
    let later = t0 + TOAST + FADE;
    assert_eq!(fade(hud.toast_at, TOAST, later), 0.0);
    hud.note_status("saved", later);
    assert_eq!(hud.toast_at, Some(t0), "the same text does not restart");
    hud.note_status("", later);
    assert_eq!(hud.toast_at, None);
}

/// Renderer statistics with every pass timed.
pub(crate) fn stats() -> RendererStats {
    let mut pass_ms = [0.0; PASS_COUNT];
    for (i, ms) in pass_ms.iter_mut().enumerate() {
        *ms = i as f32 * 0.1;
    }
    RendererStats {
        pass_names: PASS_NAMES,
        pass_ms,
        gpu_total_ms: pass_ms.iter().sum(),
        gpu_last: Default::default(),
        pass_mean_ms: pass_ms.map(Some),
        timed_frames: 1,
        untimed_frames: 0,
        timestamps: true,
        upload: Default::default(),
        output_size: glam::UVec2::new(1920, 1080),
        internal_size: glam::UVec2::new(1920, 1080),
        out_of_memory: false,
        memory_warning: None,
        world_buffer_bytes: 0,
        gbuffer_bytes: 0,
        frame: 1,
        cpu_upload_ms: 0.0,
        cpu_encode_ms: 0.0,
        cpu_upload_stages: lithium_render::UploadStages::default(),
        light_scan: Default::default(),
        objects_traced: 0,
        changed_bricks: 0,
    }
}

pub(crate) fn history() -> FrameHistory {
    let mut h = FrameHistory::default();
    for i in 0..crate::profile::HISTORY {
        let r = FrameRecord {
            interval: if i % 48 == 7 { 40.0 } else { 8.0 },
            cpu: 2.0,
            gpu: 6.0,
        };
        h.push(r, &CpuStages::default(), 0.0);
    }
    h
}

#[test]
fn perf_text_lists_the_slowest_passes() {
    let scene = crate::scene::Scene::build_fixed(&crate::ab::tests_args()).expect("scene");
    let (h, st) = (history(), stats());
    let inputs = PerfInputs {
        history: &h,
        stats: &st,
        stream: scene.streamer.stats(),
        world: &scene.world,
        water: Some(WaterCount {
            bodies: 3,
            tiles: 2,
            streams: 1,
        }),
        memory: MemoryReading::default(),
        light: Some(super::LightStore {
            fill: lithium_render::passes::cache::LightFill {
                pages: 50,
                page_capacity: 200,
                blocks: 30,
                block_capacity: 100,
                pool_bytes: 1 << 30,
                full: true,
            },
            ram: 1 << 29,
            ram_budget: 2 << 30,
        }),
    };
    let mut s = String::new();
    perf::text(&mut s, &inputs);
    assert!(s.starts_with("115 fps"), "{s}");
    assert!(s.contains("p99 40.0"), "{s}");
    assert!(
        s.contains(PASS_NAMES[PASS_COUNT - 1]),
        "the slowest pass: {s}"
    );
    assert!(
        !s.contains(&format!(" {} ", PASS_NAMES[1])),
        "not a fast one: {s}"
    );
    assert!(s.contains("water 3 bodies, 2 tiles, 1 streams"), "{s}");
    assert!(s.contains("RAM n/a   VRAM n/a"), "{s}");
    assert!(
        s.contains("light 25 % pages, 30 % blocks of 1.00 GB, FULL\n"),
        "{s}"
    );
    assert!(s.contains("light RAM 0.50 GB / 2.00 GB\n"), "{s}");
}

/// Draw every GUI part headless at 1920x1080 for `frames` frames;
/// returns the mean CPU ms per frame (layout and tessellation).
fn draw(scene: &mut crate::scene::Scene, hud: &mut Hud, frames: u32) -> f64 {
    let (h, st) = (history(), stats());
    let mut edit =
        EditTool::with_tools(&scene.pack.tools, &scene.pack.gusts, &scene.pack.materials);
    let ctx = egui::Context::default();
    let input = || egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1920.0, 1080.0),
        )),
        ..Default::default()
    };
    let t = Instant::now();
    for _ in 0..frames {
        let mut inputs = HudInputs {
            items: &scene.pack.items,
            materials: &scene.world.materials,
            edit: &mut edit,
            top: TopInputs {
                world: &scene.world,
                sky: &scene.pack.sky,
                generator: &scene.generator,
                camera: scene.camera.position,
                walking: true,
                // The warning line is drawn too.
                memory: Some(lithium_render::memory::MemoryWarning::PoolCeiling {
                    bricks: 5_960_000,
                }),
            },
            perf: PerfInputs {
                history: &h,
                stats: &st,
                stream: scene.streamer.stats(),
                world: &scene.world,
                water: None,
                memory: MemoryReading::default(),
                light: None,
            },
            now: Instant::now(),
        };
        let mut out = ctx.run_ui(input(), |root| {
            ui(root.ctx(), hud, &mut inputs);
        });
        out.textures_delta.clear();
        std::hint::black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
    }
    t.elapsed().as_secs_f64() * 1000.0 / frames.max(1) as f64
}

#[test]
fn every_part_draws_headless() {
    let mut scene = crate::scene::Scene::build_fixed(&crate::ab::tests_args()).expect("scene");
    let items = scene.pack.items.clone();
    let mut hud = Hud::new(&items, "default", None, true);
    hud.perf = true;
    hud.hotbar.changed = Some(Instant::now());
    draw(&mut scene, &mut hud, 2);
    assert!(hud.biome.is_some(), "the default world has biomes");
    hud.inventory = true;
    draw(&mut scene, &mut hud, 2);
    hud.search = "glass".into();
    draw(&mut scene, &mut hud, 2);
}

/// The GUI's CPU cost per frame headless (layout and tessellation; the
/// app's overlay stage adds the GPU upload and draw submit).
/// `cargo test --release -p lithium-app -- --ignored hud_cost --nocapture`.
#[test]
#[ignore = "timing; prints the GUI's CPU cost"]
fn hud_cost() {
    let mut scene = crate::scene::Scene::build_fixed(&crate::ab::tests_args()).expect("scene");
    let items = scene.pack.items.clone();
    let mut hud = Hud::new(&items, "default", None, false);
    let mut best = |hud: &mut Hud| {
        draw(&mut scene, hud, 50);
        (0..3)
            .map(|_| draw(&mut scene, hud, 300))
            .fold(f64::MAX, f64::min)
    };
    let none = best(&mut hud);
    hud.shown = true;
    let bar = best(&mut hud);
    hud.perf = true;
    let perf = best(&mut hud);
    hud.perf = false;
    hud.inventory = true;
    let inv = best(&mut hud);
    println!(
        "GUI CPU per frame: nothing {none:.3} ms, hotbar+top {bar:.3} ms, +perf {perf:.3} ms, hotbar+top+inventory {inv:.3} ms"
    );
}

#[test]
fn the_objects_item_takes_both_buttons() {
    // One item (the grab and throw items it replaced are gone); the
    // generic right click leaves it to `carry::press`, which picks up on
    // the right and lets a left click carrying nothing dig.
    let mut scene = crate::scene::Scene::build_fixed(&crate::ab::tests_args()).expect("scene");
    let item = scene
        .pack
        .items
        .get("objects")
        .cloned()
        .expect("objects item");
    assert!(
        scene.pack.items.get("grab").is_none() && scene.pack.items.get("throw").is_none(),
        "one item replaces both"
    );
    let torch = crate::torch::TorchTool::new(&scene.pack.torch, false);
    let mut edit =
        EditTool::with_tools(&scene.pack.tools, &scene.pack.gusts, &scene.world.materials);
    let before = scene.world.objects.iter().count();
    assert!(use_item::right_click(Some(&item), &mut scene, &mut edit, &torch).is_none());
    use crate::actions::Action;
    let id = Some(lithium_entity::EntityId(0));
    assert!(crate::carry::press(
        Action::Secondary,
        &mut scene,
        &mut edit,
        id
    ));
    assert!(edit.status.starts_with("carry:"), "{}", edit.status);
    assert!(!crate::carry::press(
        Action::Primary,
        &mut scene,
        &mut edit,
        id
    ));
    assert_eq!(
        scene.world.objects.iter().count(),
        before,
        "no pick, no object"
    );
}
