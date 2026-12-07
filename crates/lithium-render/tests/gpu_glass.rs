//! Stained glass end to end: a sunlit stone room with one stained-glass
//! pane in a wall opening and a white floor. The floor patch the sun
//! reaches through the pane must take the pane's hue and be brighter than
//! the shadowed floor, and with fog on the froxels inside the beam must be
//! tinted the same way. Needs a GPU (`cargo test --release -p
//! lithium-render -- --ignored`).

use glam::{DVec3, IVec3, UVec2, UVec3, Vec3};
use lithium_core::{ChunkRef, Edit, LevelConfig, World, WorldConfig};
use lithium_render::passes::fog::{FOG_FAR, FOG_NEAR, FOG_SIZE};
use lithium_render::{Camera, GpuContext, RenderSettings, Renderer, ShaderLoader};

/// Image size (16:9 like the froxel grid, so froxel rays match pixels).
const SIZE: UVec2 = UVec2::new(320, 180);
/// The +x wall's inner face (m); the pane sits in the opening behind it.
const WALL_X: f32 = 7.5;
/// The pane's outer face (m).
const PANE_X: f32 = 7.75;
/// The window opening: y and z ranges (m).
const WIN_Y: (f32, f32) = (2.5, 4.5);
const WIN_Z: (f32, f32) = (3.0, 5.0);
/// Floor surface height (m).
const FLOOR_Y: f32 = 0.5;
/// Sun elevation (degrees), from +x.
const SUN_ELEVATION: f32 = 40.0;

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

/// The room with a `pane` pane `thickness` level 0 voxels thick in its
/// window (0: no window).
fn glass_room(pane: &str, thickness: u32) -> World {
    let mut w = empty_world();
    let id = |w: &World, n: &str| w.materials.id_of(n).unwrap_or_else(|| panic!("no {n}"));
    let (stone, snow, glass) = (id(&w, "stone"), id(&w, "snow"), id(&w, pane));
    let b = |min: Vec3, max: Vec3, material: u8| Edit::Box {
        min: min.as_dvec3(),
        max: max.as_dvec3(),
        material,
    };
    let edits = [
        b(Vec3::ZERO, Vec3::new(8.0, 6.0, 8.0), stone),
        b(Vec3::splat(0.5), Vec3::new(7.5, 5.5, 7.5), 0),
        b(
            Vec3::new(0.5, 0.25, 0.5),
            Vec3::new(7.5, FLOOR_Y, 7.5),
            snow,
        ),
        b(
            Vec3::new(WALL_X, WIN_Y.0, WIN_Z.0),
            Vec3::new(8.0, WIN_Y.1, WIN_Z.1),
            0,
        ),
        b(
            Vec3::new(PANE_X, WIN_Y.0, WIN_Z.0),
            Vec3::new(PANE_X + thickness as f32 / 16.0, WIN_Y.1, WIN_Z.1),
            glass,
        ),
    ];
    // No pane: a closed room.
    let n = if thickness == 0 { 3 } else { edits.len() };
    for e in &edits[..n] {
        w.apply_edit_propagated(e).unwrap();
    }
    w
}

fn sun_dir() -> Vec3 {
    let e = SUN_ELEVATION.to_radians();
    Vec3::new(e.cos(), e.sin(), 0.0)
}

/// Where the sun ray from `p` crosses the pane's plane (y, z), if it
/// goes towards +x.
fn through_window(p: Vec3) -> (f32, f32) {
    let s = sun_dir();
    let k = (PANE_X - p.x) / s.x;
    (p.y + k * s.y, p.z + k * s.z)
}

fn inside(v: f32, r: (f32, f32), margin: f32) -> bool {
    v > r.0 + margin && v < r.1 - margin
}

fn settings(fog: bool) -> RenderSettings {
    let mut s = RenderSettings {
        sun_override: Some(sun_dir()),
        auto_exposure: false,
        exposure: 1.0,
        taa: false,
        fog,
        ..Default::default()
    };
    s.fog_settings.density = 0.15;
    s.fog_settings.base_height = 20.0;
    s.fog_settings.history = 1.0;
    s
}

fn camera() -> Camera {
    Camera::new(
        DVec3::new(1.0, 4.5, 4.0),
        -std::f32::consts::FRAC_PI_2,
        -40f32.to_radians(),
    )
}

/// Half floats to f32 (finite values only, which the fog writes).
fn f16(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((bits >> 10) & 0x1F) as i32;
    let man = (bits & 0x3FF) as f32;
    sign * if exp == 0 {
        man * 2f32.powi(-24)
    } else {
        (1.0 + man / 1024.0) * 2f32.powi(exp - 15)
    }
}

/// Mean linear-ish colour of the display pixels whose floor point
/// satisfies `pick`, and how many there were.
fn floor_mean(rgba: &[u8], depth: &[u8], cam: &Camera, pick: impl Fn(Vec3) -> bool) -> (Vec3, u32) {
    let mut sum = Vec3::ZERO;
    let mut n = 0;
    for y in 0..SIZE.y {
        for x in 0..SIZE.x {
            let i = (y * SIZE.x + x) as usize;
            let t = f32::from_le_bytes(depth[i * 4..i * 4 + 4].try_into().unwrap());
            let p = cam.position.as_vec3() + cam.pixel_dir(UVec2::new(x, y), SIZE) * t;
            if (p.y - FLOOR_Y).abs() > 0.03 || !pick(p) {
                continue;
            }
            let c = &rgba[i * 4..i * 4 + 3];
            sum += Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32);
            n += 1;
        }
    }
    (sum / n.max(1) as f32, n)
}

/// Mean in-scattered light per metre of the froxels whose centre is in
/// the room and satisfies `pick`, and how many there were.
fn fog_mean(fog: &[u8], cam: &Camera, pick: impl Fn(Vec3) -> bool) -> (Vec3, u32) {
    let mut sum = Vec3::ZERO;
    let mut n = 0;
    for z in 0..FOG_SIZE.z {
        let d = FOG_NEAR * (FOG_FAR / FOG_NEAR).powf((z as f32 + 0.5) / FOG_SIZE.z as f32);
        for y in 0..FOG_SIZE.y {
            for x in 0..FOG_SIZE.x {
                let p = cam.position.as_vec3()
                    + cam.pixel_dir(UVec2::new(x, y), FOG_SIZE.truncate()) * d;
                let room = p.cmpgt(Vec3::splat(0.8)).all() && p.cmplt(Vec3::splat(7.2)).all();
                if !room || p.y > 5.2 || !pick(p) {
                    continue;
                }
                let i = (((z * FOG_SIZE.y + y) * FOG_SIZE.x + x) * 8) as usize;
                let h = |k: usize| f16(u16::from_le_bytes([fog[i + k], fog[i + k + 1]]));
                sum += Vec3::new(h(0), h(2), h(4));
                n += 1;
            }
        }
    }
    (sum / n.max(1) as f32, n)
}

fn render(world: &mut World, fog: bool) -> Renderer {
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut r =
        Renderer::new_offscreen(ctx, world, ShaderLoader::default(), SIZE).expect("renderer");
    let cam = camera();
    let s = settings(fog);
    for _ in 0..24 {
        r.render_frame(world, &cam, &s, lithium_render::RenderTarget::Offscreen);
    }
    r.wait_idle();
    r
}

/// The floor under a one-voxel red pane is red and lit; the shadowed
/// floor beside it is dark. Then the same with fog: the beam's froxels
/// are red.
#[test]
#[ignore = "needs a GPU"]
fn stained_glass_tints_floor_and_fog() {
    let _ = env_logger::builder().is_test(true).try_init();
    for (thickness, fog) in [(1, false), (1, true), (4, false)] {
        let mut world = glass_room("stained_glass_red", thickness);
        let r = render(&mut world, fog);
        let cam = camera();
        let rgba = r.read_back_rgba().expect("rgba");
        let (depth, _) = r.read_gbuffer().expect("gbuffer");
        let patch = |p: Vec3| {
            let (y, z) = through_window(p);
            inside(y, WIN_Y, 0.3) && inside(z, WIN_Z, 0.3)
        };
        let shadow = |p: Vec3| {
            let (y, z) = through_window(p);
            p.x > 1.0 && (!inside(y, WIN_Y, -0.5) || !inside(z, WIN_Z, -0.5))
        };
        let (lit, nl) = floor_mean(&rgba, &depth, &cam, patch);
        let (dark, nd) = floor_mean(&rgba, &depth, &cam, shadow);
        eprintln!(
            "pane {thickness} voxel(s), fog {fog}: patch {lit:.1} ({nl} px), shadow {dark:.1} ({nd} px)"
        );
        assert!(nl > 200 && nd > 200, "camera does not see the floor");
        assert!(
            lit.x > 1.5 * lit.y && lit.x > 1.5 * lit.z,
            "the patch under red glass is not red: {lit:.1}"
        );
        // With fog the air in front veils both alike: the patch's excess
        // over the shadow must be red.
        let excess = lit - dark;
        assert!(
            excess.x > 2.0 * excess.y.max(0.0) && excess.x > 2.0 * excess.z.max(0.0),
            "the light through the pane is not red: {lit:.1} vs {dark:.1}"
        );
        assert!(
            fog || lit.x > 2.0 * dark.x.max(1.0),
            "the patch is no brighter than the shadow: {lit:.1} vs {dark:.1}"
        );
        if fog {
            let fog = r.read_fog_scatter().expect("fog");
            let beam = |p: Vec3| {
                let (y, z) = through_window(p);
                inside(y, WIN_Y, 0.25) && inside(z, WIN_Z, 0.25)
            };
            let out = |p: Vec3| {
                let (y, z) = through_window(p);
                !inside(y, WIN_Y, -0.5) || !inside(z, WIN_Z, -0.5)
            };
            let (in_beam, nb) = fog_mean(&fog, &cam, beam);
            let (outside, no) = fog_mean(&fog, &cam, out);
            let d = in_beam - outside;
            eprintln!("fog: beam {in_beam:.4} ({nb}), outside {outside:.4} ({no}), diff {d:.4}");
            assert!(nb > 50 && no > 50, "too few froxels in the room");
            assert!(
                d.x > 0.0 && d.x > 3.0 * d.y.max(0.0) && d.x > 3.0 * d.z.max(0.0),
                "the beam's froxels are not red: {d:.4}"
            );
        }
    }
}

/// Emitters in the fog (`[fog] emitters`): in the closed room (no window)
/// with a red lamp on the floor, the froxels near the lamp scatter red
/// light with emitters on, and nothing changes with them off.
#[test]
#[ignore = "needs a GPU"]
fn emitters_light_the_fog() {
    let _ = env_logger::builder().is_test(true).try_init();
    let lamp = Vec3::new(4.0, 1.0, 4.0);
    let near = |p: Vec3| p.distance(lamp) < 2.0;
    let far = |p: Vec3| p.distance(lamp) > 4.0;
    let mut means = Vec::new();
    for emitters in [false, true] {
        let mut world = glass_room("stone", 0);
        let glow = world.materials.id_of("glow_red").expect("glow_red");
        world
            .apply_edit_propagated(&Edit::Box {
                min: (lamp - Vec3::splat(0.25)).as_dvec3(),
                max: (lamp + Vec3::splat(0.25)).as_dvec3(),
                material: glow,
            })
            .unwrap();
        let ctx = GpuContext::new_headless().expect("a GPU adapter");
        let mut r = Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), SIZE)
            .expect("renderer");
        let cam = camera();
        let mut s = settings(true);
        s.fog_settings.emitters = emitters;
        for _ in 0..24 {
            r.render_frame(
                &mut world,
                &cam,
                &s,
                lithium_render::RenderTarget::Offscreen,
            );
        }
        let fog = r.read_fog_scatter().expect("fog");
        let (n_mean, n) = fog_mean(&fog, &cam, near);
        let (f_mean, f) = fog_mean(&fog, &cam, far);
        eprintln!("emitters {emitters}: near {n_mean:.5} ({n}), far {f_mean:.5} ({f})");
        assert!(n > 50 && f > 50, "too few froxels");
        means.push((n_mean, f_mean));
    }
    let (off, on) = (means[0], means[1]);
    let d = on.0 - off.0;
    assert!(
        d.x > 0.0 && d.x > 4.0 * d.y.max(0.0) && d.x > 4.0 * d.z.max(0.0),
        "the air by the red lamp is not red: {d:.5}"
    );
    assert!(
        on.0.x > on.1.x,
        "the air by the lamp is no brighter than far from it"
    );
}

/// Leaf transmission: a wall of leaves one voxel thick with the sun behind
/// it. Seen from its shaded side it is lit through with `transmission`,
/// tinted by `transmission_tint`, and stays dark without; the pipelines
/// switch to the `TRANSMISSION` variant when the palette gains the
/// material.
#[test]
#[ignore = "needs a GPU"]
fn transmission_lights_a_backlit_leaf() {
    use lithium_core::destruct::material::MaterialPhysics;
    use lithium_core::materials::{FLAG_FOLIAGE, Look};
    let _ = env_logger::builder().is_test(true).try_init();
    let mut means = Vec::new();
    for transmission in [0.0, 0.6] {
        let mut world = empty_world();
        let leaf = world
            .materials
            .register_look(
                "test_leaf",
                Look::srgb([0.3, 0.5, 0.16])
                    .with_flags(FLAG_FOLIAGE)
                    .with_transmission(transmission, [1.0, 0.6, 0.3]),
                MaterialPhysics::default(),
            )
            .unwrap();
        world
            .apply_edit_propagated(&Edit::Box {
                min: DVec3::new(6.0, -2.0, -2.0),
                max: DVec3::new(6.0 + 1.0 / 16.0, 8.0, 10.0),
                material: leaf,
            })
            .unwrap();
        let ctx = GpuContext::new_headless().expect("a GPU adapter");
        let mut r = Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), SIZE)
            .expect("renderer");
        let cam = Camera::new(DVec3::new(2.0, 3.0, 4.0), -std::f32::consts::FRAC_PI_2, 0.0);
        let s = settings(false);
        for _ in 0..24 {
            r.render_frame(
                &mut world,
                &cam,
                &s,
                lithium_render::RenderTarget::Offscreen,
            );
        }
        let rgba = r.read_back_rgba().expect("rgba");
        let mut sum = Vec3::ZERO;
        for y in SIZE.y / 2 - 20..SIZE.y / 2 + 20 {
            for x in SIZE.x / 2 - 20..SIZE.x / 2 + 20 {
                let i = ((y * SIZE.x + x) * 4) as usize;
                sum += Vec3::new(rgba[i] as f32, rgba[i + 1] as f32, rgba[i + 2] as f32);
            }
        }
        let mean = sum / 1600.0;
        eprintln!("transmission {transmission}: {mean:.1}");
        means.push(mean);
    }
    let (off, on) = (means[0], means[1]);
    assert!(
        on.x > 1.5 * off.x.max(4.0) && on.y > off.y,
        "the backlit leaf is not lit through: {off:.1} -> {on:.1}"
    );
    // The orange tint: red gains more than blue.
    assert!(
        on.x - off.x > 2.0 * (on.z - off.z).max(0.0),
        "the light through is not tinted: {off:.1} -> {on:.1}"
    );
}
