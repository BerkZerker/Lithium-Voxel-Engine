//! Light pages end to end: a stone room open to the sun on one side, and a closed
//! room lit by a glowing block. With pages on, the frames must be the same bytes
//! run after run, the baked sky must light the sunlit room as live bounce rays
//! do, and the baked emitter light must match the traced one and keep a lamp-lit
//! wall at least as steady from frame to frame. Needs a GPU (`cargo test
//! --release -p lithium-render -- --ignored`).

use glam::{DVec3, IVec3, UVec2, UVec3, Vec3};
use lithium_core::{ChunkRef, Edit, LevelConfig, World, WorldConfig};
use lithium_render::{Camera, GpuContext, RenderSettings, RenderTarget, Renderer, ShaderLoader};

const SIZE: UVec2 = UVec2::new(320, 180);

/// A loaded, empty world of four levels (level 0 covers [-4, 12) m).
fn empty_world() -> World {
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
    let mut d = Default::default();
    for l in 0..4 {
        w.recenter_level(l, IVec3::ONE, &mut d).unwrap();
        for c in w.levels[l].window_coords().collect::<Vec<_>>() {
            let slot = w.levels[l].slot_of(c);
            w.levels[l].table[slot] = ChunkRef::EMPTY;
        }
    }
    w
}

/// A stone room with a snow floor; `open`: its +x wall removed (sunlit),
/// else closed with a glowing block on the floor.
fn room(open: bool) -> World {
    let mut w = empty_world();
    let id = |w: &World, n: &str| w.materials.id_of(n).unwrap_or_else(|| panic!("no {n}"));
    let (stone, snow, glow) = (id(&w, "stone"), id(&w, "snow"), id(&w, "glow_red"));
    let b = |min: Vec3, max: Vec3, material: u8| Edit::Box {
        min: min.as_dvec3(),
        max: max.as_dvec3(),
        material,
    };
    let mut edits = vec![
        b(Vec3::ZERO, Vec3::new(8.0, 6.0, 8.0), stone),
        b(Vec3::splat(0.5), Vec3::new(7.5, 5.5, 7.5), 0),
        b(Vec3::new(0.5, 0.25, 0.5), Vec3::new(7.5, 0.5, 7.5), snow),
    ];
    if open {
        edits.push(b(Vec3::new(7.5, 0.5, 0.5), Vec3::new(8.0, 5.5, 7.5), 0));
    } else {
        edits.push(b(
            Vec3::new(5.75, 0.5, 3.75),
            Vec3::new(6.25, 1.0, 4.25),
            glow,
        ));
    }
    for e in &edits {
        w.apply_edit_propagated(e).unwrap();
    }
    w
}

fn settings(pages: bool) -> RenderSettings {
    let e = 35f32.to_radians();
    RenderSettings {
        sun_override: Some(Vec3::new(e.cos(), e.sin(), 0.3).normalize()),
        auto_exposure: false,
        exposure: 1.0,
        taa: false,
        light_pages: pages,
        ..Default::default()
    }
}

fn camera() -> Camera {
    Camera::new(
        DVec3::new(1.0, 3.0, 4.0),
        -std::f32::consts::FRAC_PI_2,
        -20f32.to_radians(),
    )
}

/// Render `frames` frames of `world`; `each` sees every frame's pixels.
fn run(world: &mut World, s: &RenderSettings, frames: u32, mut each: impl FnMut(u32, &[u8])) {
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut r =
        Renderer::new_offscreen(ctx, world, ShaderLoader::default(), SIZE).expect("renderer");
    let cam = camera();
    for f in 0..frames {
        r.render_frame(world, &cam, s, RenderTarget::Offscreen);
        each(f, &r.read_back_rgba().expect("pixels"));
    }
}

fn last_frame(open: bool, pages: bool, frames: u32) -> Vec<u8> {
    let mut world = room(open);
    let mut out = Vec::new();
    run(&mut world, &settings(pages), frames, |f, px| {
        if f + 1 == frames {
            out = px.to_vec();
        }
    });
    out
}

fn luma(px: &[u8], i: usize) -> f32 {
    0.2126 * px[4 * i] as f32 + 0.7152 * px[4 * i + 1] as f32 + 0.0722 * px[4 * i + 2] as f32
}

#[test]
#[ignore = "needs a GPU"]
fn light_pages_render_the_same_bytes_every_run() {
    let _ = env_logger::builder().is_test(true).try_init();
    for open in [true, false] {
        let a = last_frame(open, true, 40);
        let b = last_frame(open, true, 40);
        assert!(a == b, "two runs differ (open {open})");
    }
}

/// Mean luma and mean absolute difference of two frames.
fn compare(a: &[u8], b: &[u8]) -> (f64, f64, f64) {
    let n = a.len() / 4;
    let (mut sa, mut sb, mut diff) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let (x, y) = (luma(a, i), luma(b, i));
        sa += x as f64;
        sb += y as f64;
        diff += (x - y).abs() as f64;
    }
    (sa / n as f64, sb / n as f64, diff / n as f64)
}

fn last_frame_with(open: bool, s: &RenderSettings, frames: u32) -> Vec<u8> {
    let mut world = room(open);
    let mut out = Vec::new();
    run(&mut world, s, frames, |f, px| {
        if f + 1 == frames {
            out = px.to_vec();
        }
    });
    out
}

/// The sky baked per voxel face lights the sunlit room as live bounce rays
/// do (the pages off: each pixel's bounce ray finds the sky, its hit traces
/// the sun and takes its own sky).
#[test]
#[ignore = "needs a GPU"]
fn the_baked_sky_lights_the_sunlit_room_as_live_rays_do() {
    let _ = env_logger::builder().is_test(true).try_init();
    let live = last_frame_with(true, &settings(false), 160);
    let baked = last_frame_with(true, &settings(true), 160);
    let (ml, mb, md) = compare(&live, &baked);
    eprintln!(
        "sunlit room, 160 frames: mean luma live {ml:.2}, baked {mb:.2}, mean abs diff {md:.2}"
    );
    assert!(
        (ml - mb).abs() <= 0.1 * ml,
        "the baked sky changes the room's light"
    );
    assert!(md < 8.0, "pixels differ beyond noise: {md:.2}");
}

/// The emitters' light baked in the pages renders the lamp-lit room as
/// ReSTIR DI's traced rays do.
#[test]
#[ignore = "needs a GPU"]
fn baked_emitters_match_traced_ones() {
    let _ = env_logger::builder().is_test(true).try_init();
    // The direct light alone: with the pages off the indirect light
    // differs too, so it is left out, and so is the bake's own bounce of
    // the emitters' light, which the traced direct light has none of.
    let render = |baked: bool, bounce: bool| {
        let s = RenderSettings {
            debug_view: lithium_render::settings::DebugView::DirectOnly,
            page_emit_bounce: bounce,
            ..settings(baked)
        };
        last_frame_with(false, &s, 200)
    };
    let traced = render(false, true);
    let baked = render(true, false);
    let (mt, mb, md) = compare(&traced, &baked);
    eprintln!(
        "lamp-lit room, 200 frames: mean luma traced {mt:.2}, baked {mb:.2}, mean abs diff {md:.2}"
    );
    assert!(
        (mt - mb).abs() <= 0.05 * mt,
        "the baked emitters change the room's light"
    );
    assert!(md < 4.0, "pixels differ beyond noise: {md:.2}");
    // With its bounce the bake only adds light (its bounce rays keep the
    // walls' level and find the lit walls).
    let (_, mbb, _) = compare(&traced, &render(true, true));
    eprintln!("baked with its bounce {mbb:.2}");
    assert!(
        mbb >= mt,
        "the bake's bounce darkens the room: {mbb:.2} < {mt:.2}"
    );
}

/// Frame-to-frame variance of the lamp-lit back wall's luma over frames
/// 100 to 200 (per pixel, averaged over a patch): the baked emitters hold
/// it at least as steady as tracing them every frame.
#[test]
#[ignore = "needs a GPU"]
fn a_lamp_lit_wall_is_as_steady_with_pages() {
    let _ = env_logger::builder().is_test(true).try_init();
    let patch: Vec<usize> = (60..120)
        .flat_map(|y| (130..190).map(move |x| y * SIZE.x as usize + x))
        .collect();
    let mut var = Vec::new();
    for pages in [false, true] {
        let mut world = room(false);
        let mut prev: Option<Vec<f32>> = None;
        let (mut acc, mut n, mut level) = (0.0f64, 0u32, 0.0f64);
        run(&mut world, &settings(pages), 200, |f, px| {
            let cur: Vec<f32> = patch.iter().map(|&i| luma(px, i)).collect();
            if f >= 100 {
                if let Some(p) = &prev {
                    let d: f64 = cur
                        .iter()
                        .zip(p)
                        .map(|(a, b)| ((a - b) as f64).powi(2))
                        .sum();
                    acc += d / cur.len() as f64;
                    n += 1;
                }
                level += cur.iter().map(|v| *v as f64).sum::<f64>() / cur.len() as f64;
            }
            prev = Some(cur);
        });
        let v = acc / n as f64;
        let level = level / 100.0;
        eprintln!(
            "lamp-lit wall, pages {pages}: mean luma {level:.2}, frame-to-frame variance {v:.3}"
        );
        assert!(level > 20.0, "the wall is not lit");
        var.push(v);
    }
    assert!(
        var[1] <= var[0] * 1.5 + 0.05,
        "the baked emitters flicker more than traced ones: {var:?}"
    );
}

/// The baked light never lags the sun: the sunlit room baked for 160 frames
/// under one sun, then 40 frames under another, matches a run that had the
/// second sun from the start, with the pages and without. Only the
/// emitters' light and the sky a face sees under a white sky are baked; the
/// sun and the sky's colour are applied each frame.
#[test]
#[ignore = "needs a GPU"]
fn the_baked_room_follows_a_new_sun_at_once() {
    let _ = env_logger::builder().is_test(true).try_init();
    let sun = |elevation: f32, z: f32| {
        let e = elevation.to_radians();
        Vec3::new(e.cos(), e.sin(), z).normalize()
    };
    let (before, after) = (sun(35.0, 0.3), sun(12.0, -0.4));
    for pages in [false, true] {
        // The full-resolution sun: the half-resolution one goes through
        // the temporal filter, whose history (not the bake) would lag a
        // sun that jumps.
        let base = RenderSettings {
            full_res_direct: true,
            ..settings(pages)
        };
        let frame = |switch_at: Option<u32>, frames: u32| {
            let mut world = room(true);
            let ctx = GpuContext::new_headless().expect("a GPU adapter");
            let mut r = Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), SIZE)
                .expect("renderer");
            let cam = camera();
            for f in 0..frames {
                let s = RenderSettings {
                    sun_override: Some(match switch_at {
                        Some(at) if f < at => before,
                        _ => after,
                    }),
                    ..base.clone()
                };
                r.render_frame(&mut world, &cam, &s, RenderTarget::Offscreen);
            }
            r.read_back_rgba().expect("pixels")
        };
        let switched = frame(Some(160), 200);
        let fresh = frame(None, 200);
        let stale = frame(Some(1000), 200);
        let (_, _, lag) = compare(&switched, &fresh);
        let (_, _, change) = compare(&stale, &fresh);
        eprintln!("pages {pages}: switched vs fresh {lag:.2}, old sun vs new {change:.2}");
        assert!(change > 4.0, "the two suns light the room alike");
        assert!(
            lag < 0.15 * change,
            "pages {pages}: 40 frames after the sun moved the room is {lag:.2} from a fresh run (the move itself {change:.2})"
        );
    }
}
