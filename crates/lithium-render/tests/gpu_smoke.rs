//! Fire's smoke volume end to end (`docs/systems/lighting.md` "Smoke"):
//! a 2 m ember bed on a snow field under a high sun. After three seconds
//! of presentation time the air over the fire must be darker and greyer
//! than without smoke, and the snow in the plume's shadow darker than
//! the snow beside it. Needs a GPU
//! (`cargo test --release -p lithium-render -- --ignored`).

use glam::{DVec3, IVec3, UVec2, UVec3, Vec3};
use lithium_core::look::SmokeLook;
use lithium_core::{ChunkRef, Edit, LevelConfig, World, WorldConfig};
use lithium_render::{Camera, GpuContext, RenderSettings, Renderer, ShaderLoader};

const SIZE: UVec2 = UVec2::new(320, 180);
/// The snow's surface (m).
const GROUND_Y: f32 = 1.0;
/// The ember bed: x and z ranges (m).
const FIRE: (f32, f32) = (4.0, 6.0);
/// Sun elevation (degrees), from +x.
const SUN_ELEVATION: f32 = 60.0;
/// Frames rendered, a 30th of a second apart.
const FRAMES: u32 = 90;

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
    let mut d = Default::default();
    for l in 0..4 {
        w.recenter_level(l, IVec3::ONE, &mut d).unwrap();
        for c in w.levels[l].window_coords().collect::<Vec<_>>() {
            let slot = w.levels[l].slot_of(c);
            w.levels[l].table[slot] = ChunkRef::EMPTY;
        }
    }
    let id = |w: &World, n: &str| w.materials.id_of(n).unwrap_or_else(|| panic!("no {n}"));
    let (snow, ember) = (id(&w, "snow"), id(&w, "ember"));
    let b = |min: Vec3, max: Vec3, material: u8| Edit::Box {
        min: min.as_dvec3(),
        max: max.as_dvec3(),
        material,
    };
    for e in [
        b(
            Vec3::new(-3.0, 0.0, -3.0),
            Vec3::new(11.0, GROUND_Y, 11.0),
            snow,
        ),
        b(
            Vec3::new(FIRE.0, GROUND_Y - 0.25, FIRE.0),
            Vec3::new(FIRE.1, GROUND_Y, FIRE.1),
            ember,
        ),
    ] {
        w.apply_edit_propagated(&e).unwrap();
    }
    w
}

fn sun_dir() -> Vec3 {
    let e = SUN_ELEVATION.to_radians();
    Vec3::new(e.cos(), e.sin(), 0.0)
}

fn settings(smoke: bool) -> RenderSettings {
    let mut s = RenderSettings {
        sun_override: Some(sun_dir()),
        auto_exposure: false,
        // Low: open snow under a high sun would clip at 1.
        exposure: 0.2,
        taa: false,
        fog: false,
        ..Default::default()
    };
    s.smoke_look = SmokeLook {
        density: if smoke { 1.2 } else { 0.0 },
        // Straight up, whatever the test world's wind.
        wind: 0.0,
        ..SmokeLook::default()
    };
    s
}

/// Looking at the fire along +z (yaw pi) from 8 m back, 2.5 m up.
fn camera() -> Camera {
    Camera::new(
        DVec3::new(5.0, 3.5, -4.0),
        std::f32::consts::PI,
        -10f32.to_radians(),
    )
}

fn render(smoke: bool) -> (Vec<u8>, Vec<u8>) {
    let mut world = world();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut r =
        Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), SIZE).expect("renderer");
    let cam = camera();
    let s = settings(smoke);
    for f in 0..FRAMES {
        r.set_sky_time(f as f64 / 30.0);
        r.render_frame(
            &mut world,
            &cam,
            &s,
            lithium_render::RenderTarget::Offscreen,
        );
    }
    r.wait_idle();
    let rgba = r.read_back_rgba().expect("rgba");
    let (depth, _) = r.read_gbuffer().expect("gbuffer");
    (rgba, depth)
}

/// Mean colour of the pixels whose ray (to depth `t`) satisfies `pick`.
fn mean(rgba: &[u8], depth: &[u8], pick: impl Fn(Vec3, Vec3, f32) -> bool) -> (Vec3, u32) {
    let cam = camera();
    let mut sum = Vec3::ZERO;
    let mut n = 0;
    for y in 0..SIZE.y {
        for x in 0..SIZE.x {
            let i = (y * SIZE.x + x) as usize;
            let t = f32::from_le_bytes(depth[i * 4..i * 4 + 4].try_into().unwrap());
            let d = cam.pixel_dir(UVec2::new(x, y), SIZE);
            if !pick(cam.position.as_vec3(), d, t) {
                continue;
            }
            let c = &rgba[i * 4..i * 4 + 3];
            sum += Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32);
            n += 1;
        }
    }
    (sum / n.max(1) as f32, n)
}

#[test]
#[ignore = "needs a GPU"]
fn smoke_rises_over_a_fire_and_shades_the_ground() {
    let _ = env_logger::builder().is_test(true).try_init();
    let (clear, clear_depth) = render(false);
    let (smoky, smoky_depth) = render(true);
    // The air 2.5-4 m over the fire's middle, seen in front of the far
    // snow or the sky.
    let plume = |o: Vec3, d: Vec3, t: f32| {
        let k = (5.0 - o.z) / d.z;
        let p = o + d * k;
        k > 0.0 && k < t && (p.x - 5.0).abs() < 0.5 && p.y > GROUND_Y + 2.5 && p.y < GROUND_Y + 4.0
    };
    let (a, na) = mean(&clear, &clear_depth, plume);
    let (b, nb) = mean(&smoky, &smoky_depth, plume);
    eprintln!("plume air: clear {a:.1} ({na} px), smoky {b:.1} ({nb} px)");
    assert!(
        na > 50 && nb > 50,
        "the camera does not see the air over the fire"
    );
    assert!(
        (a - b).length() > 6.0,
        "no smoke over the fire: clear {a:.1}, smoky {b:.1}"
    );
    // The snow the plume shades: the sun from +x at 60 degrees reaches
    // the snow just west of the bed through the plume 1-5 m up.
    let ground = |lo: f32, hi: f32| {
        move |o: Vec3, d: Vec3, t: f32| {
            let p = o + d * t;
            (p.y - GROUND_Y).abs() < 0.03 && p.x > lo && p.x < hi && (p.z - 5.0).abs() < 0.8
        }
    };
    let shade = ground(FIRE.0 - 1.0, FIRE.0 - 0.2);
    let (s0, n0) = mean(&clear, &clear_depth, shade);
    let (s1, n1) = mean(&smoky, &smoky_depth, shade);
    eprintln!("shaded snow: clear {s0:.1} ({n0} px), smoky {s1:.1} ({n1} px)");
    assert!(
        n0 > 30 && n1 > 30,
        "the camera does not see the shaded snow"
    );
    assert!(
        s1.x < s0.x - 4.0,
        "the smoke casts no shadow: clear {s0:.1}, smoky {s1:.1}"
    );
}
