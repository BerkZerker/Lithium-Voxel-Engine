//! Switching the upscaler and the render scale at runtime: every
//! built-in upscaler this build and GPU run and the settings menu's "off"
//! (no TAA), at every render scale of the menu, in both directions,
//! renders without a wgpu error; and a G-buffer resize that runs out of
//! GPU memory recovers once memory is free again instead of leaving bind
//! groups invalid (e.g. an invalid `'cloud resolve'` bind group after
//! switching DLSS modes); the same for the light pages' regions. Needs a
//! GPU: `cargo test --release -p lithium-render -- --ignored` (with
//! `--features dlss` for DLSS).

use glam::{DVec3, IVec3, UVec2, UVec3};
use lithium_core::{ChunkRef, Edit, LevelConfig, World, WorldConfig};
use lithium_render::settings::RESOLUTION_SCALES;
use lithium_render::upscale::Upscaler;
use lithium_render::{Camera, GpuContext, RenderSettings, RenderTarget, Renderer, ShaderLoader};

const SIZE: UVec2 = UVec2::new(1280, 720);

/// One test at a time: the memory test must not starve the other.
static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A loaded world of four levels with a stone floor.
fn world() -> World {
    let levels = (0..4)
        .map(|i| LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: if i == 0 { 24.0 } else { f32::INFINITY },
        })
        .collect();
    let mut cfg = WorldConfig::from_levels(levels);
    cfg.brick_pool_capacity = 100_000;
    cfg.chunk_pool_capacity = 2048;
    let mut w = lithium_core::testutil::world(cfg);
    fill(&mut w);
    w
}

/// Load every window of `w` as air over a stone floor.
fn fill(w: &mut World) {
    let mut d = Default::default();
    for l in 0..w.levels.len() {
        w.recenter_level(l, IVec3::ONE, &mut d).unwrap();
        for c in w.levels[l].window_coords().collect::<Vec<_>>() {
            let slot = w.levels[l].slot_of(c);
            w.levels[l].table[slot] = ChunkRef::EMPTY;
        }
    }
    let stone = w.materials.id_of("stone").expect("stone");
    w.apply_edit_propagated(&Edit::Box {
        min: DVec3::ZERO,
        max: DVec3::new(8.0, 1.0, 8.0),
        material: stone,
    })
    .unwrap();
}

fn camera() -> Camera {
    Camera::new(DVec3::new(4.0, 3.0, -2.0), 0.0, -0.2)
}

/// Render `frames` frames; every wgpu error they raise.
fn render(r: &mut Renderer, w: &mut World, s: &RenderSettings, frames: u32) -> Vec<String> {
    let device = r.ctx().device.clone();
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    for _ in 0..frames {
        r.render_frame(w, &camera(), s, RenderTarget::Offscreen);
    }
    r.wait_idle();
    [memory, validation]
        .into_iter()
        .filter_map(|scope| pollster::block_on(scope.pop()))
        .map(|e| e.to_string())
        .collect()
}

/// Every upscaler and off (`None`: TAA off, as the settings menu's
/// "off") at every menu scale, upscaler switches within a scale and
/// scale switches within an upscaler, forwards and back: no frame raises
/// a wgpu error.
#[test]
#[ignore = "needs a GPU"]
fn upscaler_and_scale_switches_raise_no_errors() {
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut w = world();
    let mut r =
        Renderer::new_offscreen(ctx, &mut w, ShaderLoader::default(), SIZE).expect("renderer");
    let upscalers: Vec<Option<Upscaler>> = Upscaler::BUILTIN
        .into_iter()
        .filter(|&u| r.upscaler_availability(u).ready())
        .map(Some)
        .chain([None])
        .collect();
    eprintln!("upscalers here: {upscalers:?}");
    let mut steps = Vec::new();
    for &s in RESOLUTION_SCALES.iter().rev() {
        steps.extend(upscalers.iter().map(|&u| (u, s)));
    }
    for &u in &upscalers {
        steps.extend(RESOLUTION_SCALES.iter().map(|&s| (u, s)));
    }
    let back: Vec<_> = steps.iter().rev().copied().collect();
    steps.extend(back);
    let mut failures = Vec::new();
    for (u, scale) in steps {
        let s = RenderSettings {
            taa: u.is_some(),
            upscaler: u.unwrap_or_default(),
            resolution_scale: scale,
            ..Default::default()
        };
        for e in render(&mut r, &mut w, &s, 3) {
            let name = u.map_or("off", Upscaler::label);
            failures.push(format!("{name} at {scale}: {e}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Buffers filling the device's memory until it refuses one.
fn fill_memory(device: &wgpu::Device) -> Vec<wgpu::Buffer> {
    let mut filler = Vec::new();
    for _ in 0..1024 {
        let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let b = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("filler"),
            size: 64 << 20,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        if pollster::block_on(scope.pop()).is_some() {
            return filler;
        }
        filler.push(b);
    }
    filler
}

/// A resize that runs out of memory (here: other buffers fill the
/// device) renders without errors once the memory is back. It fills the
/// GPU's memory for a moment, which can fail other programs using it, so
/// it runs only with `LITHIUM_GPU_FILL=1`.
#[test]
#[ignore = "needs a GPU"]
fn resize_out_of_memory_recovers() {
    if std::env::var_os("LITHIUM_GPU_FILL").is_none() {
        eprintln!("skipped: set LITHIUM_GPU_FILL=1 (fills the GPU's memory for a moment)");
        return;
    }
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut w = world();
    let mut r =
        Renderer::new_offscreen(ctx, &mut w, ShaderLoader::default(), SIZE).expect("renderer");
    let half = RenderSettings {
        resolution_scale: 0.5,
        ..Default::default()
    };
    assert_eq!(render(&mut r, &mut w, &half, 3), Vec::<String>::new());
    let device = r.ctx().device.clone();
    let filler = fill_memory(&device);
    let full = RenderSettings::default();
    let starved = render(&mut r, &mut w, &full, 2);
    eprintln!("{} MB filler", filler.len() * 64);
    assert!(
        r.stats().out_of_memory,
        "the filler did not starve the resize"
    );
    // The renderer logs the shortage once; the frames it skips raise no
    // errors.
    assert!(starved.is_empty(), "while starved:\n{}", starved.join("\n"));
    drop(filler);
    r.wait_idle();
    let after = render(&mut r, &mut w, &full, 4);
    assert!(
        after.is_empty(),
        "after the memory is back:\n{}",
        after.join("\n")
    );
    assert!(!r.stats().out_of_memory);
    assert_eq!(r.stats().internal_size, SIZE);
}

/// The light pages' regions, allocated on the first frame, do not fit
/// (other buffers fill the device). They are tried once: the frames draw
/// without them and raise no wgpu error, the stats say why, and nothing is
/// tried again until the settings ask for another pool, which is allocated
/// once the memory is back. Runs only with `LITHIUM_GPU_FILL=1`.
#[test]
#[ignore = "needs a GPU"]
fn a_light_pool_that_does_not_fit_leaves_the_light_pages_off() {
    use lithium_render::memory::MemoryWarning;
    if std::env::var_os("LITHIUM_GPU_FILL").is_none() {
        eprintln!("skipped: set LITHIUM_GPU_FILL=1 (fills the GPU's memory for a moment)");
        return;
    }
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut w = world();
    let mut r =
        Renderer::new_offscreen(ctx, &mut w, ShaderLoader::default(), SIZE).expect("renderer");
    let device = r.ctx().device.clone();
    let filler = fill_memory(&device);
    let s = RenderSettings::default();
    let starved = render(&mut r, &mut w, &s, 3);
    let warning = r.stats().memory_warning;
    eprintln!("{} MB filler, warning: {warning:?}", filler.len() * 64);
    assert!(starved.is_empty(), "while starved:\n{}", starved.join("\n"));
    assert_eq!(
        warning,
        Some(MemoryWarning::LightPool),
        "the filler did not starve the light pool"
    );
    drop(filler);
    r.wait_idle();
    // The same settings: nothing is tried again.
    let same = render(&mut r, &mut w, &s, 4);
    assert!(same.is_empty(), "the same settings:\n{}", same.join("\n"));
    assert_eq!(r.stats().memory_warning, Some(MemoryWarning::LightPool));
    // Another pool: allocated, and the pages run.
    let smaller = RenderSettings {
        light_pool_mb: 256,
        ..s
    };
    let after = render(&mut r, &mut w, &smaller, 4);
    assert!(after.is_empty(), "another pool:\n{}", after.join("\n"));
    assert_eq!(r.stats().memory_warning, None);
}

/// The settings' Apply of another world size drops the renderer and makes a
/// new one for the resized world on the same device. The new one takes the
/// new pool, draws without a wgpu error, and its first frame is the bytes a
/// renderer on a fresh device draws of the same world: nothing of the old
/// renderer is left on the device.
#[test]
#[ignore = "needs a GPU"]
fn a_renderer_made_again_for_a_resized_world_draws_as_a_fresh_one() {
    let _gpu = GPU.lock().unwrap_or_else(|e| e.into_inner());
    let _ = env_logger::builder().is_test(true).try_init();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut w = world();
    let s = RenderSettings::default();
    let mut r =
        Renderer::new_offscreen(ctx, &mut w, ShaderLoader::default(), SIZE).expect("renderer");
    assert_eq!(render(&mut r, &mut w, &s, 3), Vec::<String>::new());
    assert_eq!(r.gpu_world().brick_capacity(), 100_000);
    // As `Gfx::remake_renderer`: the old one goes and the GPU frees it
    // before the new one allocates.
    let ctx = r.ctx().clone();
    drop(r);
    ctx.device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("device poll");
    let mut cfg = w.config.clone();
    cfg.levels.truncate(3);
    cfg.levels[2].max_trace_distance = f32::INFINITY;
    cfg.brick_pool_capacity = 60_000;
    w.resize(&cfg).expect("resize");
    fill(&mut w);
    let device = ctx.device.clone();
    let scopes = [
        device.push_error_scope(wgpu::ErrorFilter::Validation),
        device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
    ];
    let mut r =
        Renderer::new_offscreen(ctx, &mut w, ShaderLoader::default(), SIZE).expect("renderer");
    let made: Vec<String> = scopes
        .into_iter()
        .rev()
        .filter_map(|scope| pollster::block_on(scope.pop()))
        .map(|e| e.to_string())
        .collect();
    assert_eq!(made, Vec::<String>::new(), "making it again");
    assert_eq!(r.gpu_world().brick_capacity(), 60_000);
    assert_eq!(render(&mut r, &mut w, &s, 1), Vec::<String>::new());
    let again = r.read_back_rgba().expect("readback");
    drop(r);
    let fresh_ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut fresh = Renderer::new_offscreen(fresh_ctx, &mut w, ShaderLoader::default(), SIZE)
        .expect("renderer");
    assert_eq!(render(&mut fresh, &mut w, &s, 1), Vec::<String>::new());
    assert!(
        again == fresh.read_back_rgba().expect("readback"),
        "the first frame differs from a fresh renderer's"
    );
    assert_eq!(render(&mut fresh, &mut w, &s, 3), Vec::<String>::new());
}
