//! Light pages under swaying foliage: the pages hold the world at rest and
//! a swaying leaf reads its rest face's entry, so a tree crown in a strong
//! wind keeps its baked light as one standing still does. Before, the pages
//! were built from the swayed mirror and looked up where a leaf was shown:
//! most of a crown in the wind found no entry and fell back to one live sky
//! ray a pixel (darker, noisy). Needs a GPU (`cargo test --release -p
//! lithium-render -- --ignored`).

use glam::{DVec3, IVec3, UVec2, UVec3, Vec3};
use lithium_core::destruct::material::MaterialPhysics;
use lithium_core::materials::{FLAG_FLUTTER, FLAG_FLUTTER_B, FLAG_FOLIAGE, FLAG_TREE};
use lithium_core::sway::{SwayParams, SwaySettings};
use lithium_core::testutil::mat::STONE;
use lithium_core::wind::{WindField, WindSettings};
use lithium_core::{ChunkRef, GpuMaterial, LevelConfig, World, WorldConfig};
use lithium_render::settings::DebugView;
use lithium_render::{Camera, GpuContext, RenderSettings, RenderTarget, Renderer, ShaderLoader};

const SIZE: UVec2 = UVec2::new(320, 180);

/// Four levels (level 0 covers [-4, 12) m): a stone floor and a tree,
/// its crown of leaves of both flutter phases.
fn tree() -> World {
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
    let phys = MaterialPhysics::default();
    let mut register = |name: &str, srgb: [f32; 3], flags: u32| {
        w.materials
            .register(
                name,
                GpuMaterial::diffuse_srgb(srgb).with_flags(flags),
                phys,
            )
            .unwrap()
    };
    let trunk = register("test_trunk", [0.3, 0.2, 0.1], FLAG_TREE);
    let leaf = register(
        "test_leaf",
        [0.2, 0.5, 0.2],
        FLAG_TREE | FLAG_FOLIAGE | FLAG_FLUTTER,
    );
    let leaf_b = register(
        "test_leaf_b",
        [0.3, 0.6, 0.2],
        FLAG_TREE | FLAG_FOLIAGE | FLAG_FLUTTER | FLAG_FLUTTER_B,
    );
    for z in 0..128 {
        for x in 0..128 {
            for y in 0..8 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    for y in 8..56 {
        for (x, z) in [(64, 64), (65, 64), (64, 65), (65, 65)] {
            w.set_voxel(0, IVec3::new(x, y, z), trunk).unwrap();
        }
    }
    // A hash in place of a random generator: the same crown every run.
    let keep = |v: IVec3| {
        let h = v.x.wrapping_mul(73_856_093)
            ^ v.y.wrapping_mul(19_349_663)
            ^ v.z.wrapping_mul(83_492_791);
        h.rem_euclid(3) != 0
    };
    let c = IVec3::new(64, 60, 64);
    for z in -20..=20 {
        for y in -12..=12 {
            for x in -20..=20 {
                let o = IVec3::new(x, y, z);
                let e = Vec3::new(x as f32 / 20.0, y as f32 / 12.0, z as f32 / 20.0);
                if e.length_squared() <= 1.0 && keep(c + o) {
                    let b = (((c + o) >> 2i32).element_sum() & 1) != 0;
                    w.set_voxel(0, c + o, if b { leaf_b } else { leaf })
                        .unwrap();
                }
            }
        }
    }
    w.downsample_region(0, IVec3::splat(-1), IVec3::splat(3))
        .unwrap();
    w
}

/// A strong, gusty wind at `time_s` (the crown leans several voxels).
fn wind(time_s: f64) -> SwayParams {
    let wind = WindField::new(WindSettings {
        seed: 7,
        direction_deg: 30.0,
        speed: 8.0,
        gust: 6.0,
        turbulence: 2.0,
        ..Default::default()
    });
    SwayParams::new(&wind, &SwaySettings::default(), time_s)
}

/// The share of the last frame's pixels without a baked entry (black in
/// the pages view; the sky is not black) after `frames` frames, the wind
/// blowing (from 30 s on, 1/60 s a frame) or still.
fn unbaked_share(sway: bool, frames: u32) -> f64 {
    let mut world = tree();
    let ctx = GpuContext::new_headless().expect("a GPU adapter");
    let mut r =
        Renderer::new_offscreen(ctx, &mut world, ShaderLoader::default(), SIZE).expect("renderer");
    let e = 50f32.to_radians();
    let s = RenderSettings {
        sun_override: Some(Vec3::new(e.cos(), e.sin(), 0.3).normalize()),
        auto_exposure: false,
        exposure: 1.0,
        taa: false,
        debug_view: DebugView::Pages,
        ..Default::default()
    };
    let cam = Camera::new(DVec3::new(4.0, 3.6, 7.0), 0.0, -5f32.to_radians());
    let mut px = Vec::new();
    for f in 0..frames {
        let p = if sway {
            wind(30.0 + f as f64 / 60.0)
        } else {
            SwayParams::OFF
        };
        assert!(!sway || p.is_on(), "the wind sways the crown");
        r.set_sway(p);
        r.render_frame(&mut world, &cam, &s, RenderTarget::Offscreen);
        px = r.read_back_rgba().expect("pixels");
    }
    let black = px
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) <= 3)
        .count();
    black as f64 / (px.len() / 4) as f64
}

#[test]
#[ignore = "needs a GPU"]
fn a_swaying_crown_keeps_its_baked_light() {
    let _ = env_logger::builder().is_test(true).try_init();
    let still = unbaked_share(false, 120);
    let swaying = unbaked_share(true, 120);
    eprintln!("pixels without a baked entry: still {still:.4}, swaying {swaying:.4}");
    assert!(still < 0.2, "the still crown is not baked: {still:.4}");
    // Faces only the wind exposes (a crown's inside, leaves that met)
    // have no entry at rest and are traced live: about 4 % of this frame.
    assert!(
        swaying <= still + 0.07,
        "the swaying crown loses its baked light: {swaying:.4} against {still:.4} still"
    );
}
