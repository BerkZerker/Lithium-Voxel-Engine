//! The sparse heat field (`docs/systems/heat.md`): a fresh world has no hot
//! brick, a torch's halo is small and goes when the torch does, a dig by a
//! lava sea heats only around the dig, the result does not depend on the
//! thread count, and a save continues exactly.

mod common;

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{CommandKind, Edit, FixedEdit, SaveMeta, World};
use lithium_gen::GeneratorPipeline;
use lithium_sim::{SimConfig, Simulation};

use common::*;

const GROUND: i32 = 31;

/// Stone below y = 31, air above.
fn floor(v: IVec3) -> u8 {
    if v.y < GROUND { STONE } else { AIR }
}

fn edit_box(w: &mut World, min: Vec3, max: Vec3, material: u8) {
    let e = Edit::Box {
        min: min.as_dvec3(),
        max: max.as_dvec3(),
        material,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .unwrap();
}

/// A torch flame (2 x 3 x 2 voxels of the flame core) standing on the
/// floor at the origin.
fn place_torch(w: &mut World) {
    let core = w.materials.id_of("torch_flame_core").unwrap();
    let y = GROUND as f32 / 16.0;
    edit_box(
        w,
        Vec3::new(0.0, y, 0.0),
        Vec3::new(0.125, y + 0.1875, 0.125),
        core,
    );
}

fn torch_world() -> World {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, floor);
    w
}

/// Hash of every voxel of the window.
fn voxels_hash(w: &World) -> u64 {
    let mut h = lithium_core::hash::StableHasher::new();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    h.write_u32(w.get_voxel(0, c * 64 + IVec3::new(x, y, z)) as u32);
                }
            }
        }
    }
    h.finish()
}

/// Whether generated chunk `c` holds lava.
fn holds_lava(g: &GeneratorPipeline, c: IVec3, lava: u8) -> bool {
    let mut b = lithium_gen::ChunkBuilder::new();
    match g.generate_box(0, c * 64, &mut b) {
        lithium_core::ChunkKind::Uniform(m) => m == lava,
        lithium_core::ChunkKind::Empty => false,
        lithium_core::ChunkKind::Mixed => {
            let p = b.pack();
            let mut w = empty_world(UVec3::new(1, 1, 1));
            let mut d = lithium_core::RecenterDelta::default();
            w.recenter_level(0, c, &mut d).unwrap();
            w.insert_packed(0, c, &p).unwrap();
            count(&w, c * 64, c * 64 + 64, lava) > 0
        }
    }
}

/// A chunk of generated lava near the origin: deep cave lava below the
/// lava level (-90 m) if there is some within 200 m, else the nearest
/// landform lava (a volcano's crater or a pool).
fn generated_lava(g: &GeneratorPipeline) -> IVec3 {
    let lava = lithium_gen::testutil::world_materials()
        .id_of("lava")
        .unwrap();
    for r in 0..=3i32 {
        for cz in -r..=r {
            for cx in -r..=r {
                if cx.abs().max(cz.abs()) != r {
                    continue;
                }
                for cy in [-23, -24, -25] {
                    let c = IVec3::new(cx, cy, cz);
                    if holds_lava(g, c, lava) {
                        eprintln!("deep cave lava in chunk {c}");
                        return c;
                    }
                }
            }
        }
    }
    let f = &g.terrain().fields;
    for r in 0..300i32 {
        for iz in -r..=r {
            for ix in -r..=r {
                if ix.abs().max(iz.abs()) != r {
                    continue;
                }
                let (x, z) = (ix as f32 * 10.0, iz as f32 * 10.0);
                let h = f.height(x, z);
                if f.lava_at(x, z, h) {
                    let c = lithium_core::coords::world_to_chunk(Vec3::new(x, h - 0.5, z), 0);
                    eprintln!("landform lava at {x},{h},{z}, chunk {c}");
                    return c;
                }
            }
        }
    }
    panic!("no generated lava within 3 km");
}

#[test]
fn fresh_world_has_no_hot_bricks() {
    let g = lithium_gen::testutil::world_pipeline(3);
    let spawn_y = g.height_at(0.0, 0.0);
    let spawn = lithium_core::coords::world_to_chunk(Vec3::new(0.0, spawn_y, 0.0), 0);
    let lava = generated_lava(&g);
    for centre in [spawn, lava] {
        let mut w = generated_world(&g, UVec3::new(3, 3, 3), centre);
        let before = voxels_hash(&w);
        let mut s = heat_sim(&mut w, SimConfig::default(), 2);
        s.set_anchors(&[lithium_core::Anchor::new(
            (centre * 64 + 32).as_dvec3() / 16.0,
            48.0,
        )]);
        // Every brick awake: still no source, no cell.
        let lo = (centre - 1) * 8;
        let hi = (centre + 2) * 8;
        s.wake_bricks(&mut w, lo, hi);
        run(&mut w, &mut s, 10_000);
        assert!(
            s.heat().unwrap().is_empty(),
            "{centre}: hot bricks in a fresh world"
        );
        assert_eq!(voxels_hash(&w), before, "{centre}: the world changed");
    }
}

#[test]
fn torch_halo_is_small_and_sleeps() {
    let mut w = torch_world();
    let mut s = heat_sim(&mut w, SimConfig::default(), 2);
    place_torch(&mut w);
    run(&mut w, &mut s, 200);
    let h = s.heat().unwrap();
    let torch = IVec3::new(0, (GROUND + 1) >> 3, 0);
    let at = |b: IVec3| h.cell(b).map_or(15_000, |c| c.t);
    let n = h.len();
    eprintln!(
        "torch: {n} hot bricks; brick {} m°C, one up {}, two up {}, three up {}",
        at(torch),
        at(torch + IVec3::Y),
        at(torch + IVec3::Y * 2),
        at(torch + IVec3::Y * 3)
    );
    assert!(n > 6 && n < 400, "{n} hot bricks");
    assert!(at(torch) > at(torch + IVec3::Y));
    assert!(at(torch + IVec3::Y) > at(torch + IVec3::Y * 3));
    // Half a metre from the flame is well above freezing even at -10 °C
    // ambient (25 °C above ambient here).
    assert!(
        at(torch + IVec3::Y) > 15_000 + 10_000,
        "{}",
        at(torch + IVec3::Y)
    );
    for (b, c) in h.cells() {
        let d = (b - torch).abs().max_element();
        assert!(d <= 6, "{b} is {d} bricks from the torch");
        assert!(c.t <= 900_000);
    }
    // The torch goes out: the halo cools and leaves.
    edit_box(
        &mut w,
        Vec3::new(0.0, GROUND as f32 / 16.0, 0.0),
        Vec3::new(0.125, GROUND as f32 / 16.0 + 0.1875, 0.125),
        AIR,
    );
    run(&mut w, &mut s, 600);
    assert!(
        s.heat().unwrap().is_empty(),
        "{} left",
        s.heat().unwrap().len()
    );
}

#[test]
fn lava_dig_heats_only_near_the_dig() {
    // A lava sea below y = 4, stone to the floor, air above: the
    // generated (painted) lava is passive until a dig lands next to it.
    let lava = lithium_gen::testutil::world_materials()
        .id_of("lava")
        .unwrap();
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| match v.y {
        y if y < 4 => lava,
        y if y < GROUND => STONE,
        _ => AIR,
    });
    let mut s = heat_sim(&mut w, SimConfig::default(), 2);
    run(&mut w, &mut s, 100);
    assert!(s.heat().unwrap().is_empty());
    // A 0.5 m shaft from the floor down into the lava.
    edit_box(
        &mut w,
        Vec3::new(0.0, 3.0 / 16.0, 0.0),
        Vec3::new(0.5, GROUND as f32 / 16.0, 0.5),
        AIR,
    );
    run(&mut w, &mut s, 400);
    let h = s.heat().unwrap();
    eprintln!("dug lava: {} hot bricks", h.len());
    assert!(!h.is_empty());
    assert!(h.len() < 800, "{}", h.len());
    for (b, _) in h.cells() {
        // Within a few bricks of the shaft (bricks 0, y, 0), not along
        // the sea.
        assert!(b.x.abs().max(b.z.abs()) <= 8, "{b}");
    }
}

#[test]
fn heat_is_thread_count_independent() {
    let hashes = |threads| {
        let mut w = torch_world();
        let mut s = heat_sim(&mut w, SimConfig::default(), threads);
        place_torch(&mut w);
        run(&mut w, &mut s, 300)
    };
    let a = hashes(1);
    let b = hashes(4);
    assert_eq!(a, b);
}

/// Save at tick 150, load into a fresh world and simulation, continue:
/// the state hash equals the uninterrupted run's at every tick.
#[test]
fn heat_save_continues_exactly() {
    let dir = std::env::temp_dir().join(format!("lithium-heat-save-{}", std::process::id()));
    let path = dir.join("heat.lith");
    let mut w = torch_world();
    let mut s = heat_sim(&mut w, SimConfig::default(), 2);
    place_torch(&mut w);
    run(&mut w, &mut s, 150);
    let data = s.save_data(&mut w);
    assert!(!data.heat.cells.is_empty());
    let meta = SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save_with(&path, &meta, &Default::default(), Some(&data))
        .unwrap();
    let original = run(&mut w, &mut s, 150);

    let mut r = torch_world();
    let mut s2: Simulation = heat_sim(&mut r, SimConfig::default(), 3);
    let mut save = r.read_save(&path).unwrap();
    save.map_rules(&s2.rule_table()).unwrap();
    let sim = save.sim().unwrap().clone();
    assert_eq!(sim.heat, data.heat);
    r.apply_save(save).unwrap();
    // Unedited chunks come back painted (the streamer's generator).
    let coords: Vec<IVec3> = r.levels[0].window_coords().collect();
    let mut b = lithium_gen::ChunkBuilder::new();
    for c in coords {
        if let Some(x) = r.restore_stored(0, c) {
            x.unwrap();
            continue;
        }
        b.clear();
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let m = floor(c * 64 + IVec3::new(x, y, z));
                    if m != 0 {
                        b.set(x as u32, y as u32, z as u32, m);
                    }
                }
            }
        }
        r.insert_packed(0, c, &b.pack()).unwrap();
    }
    s2.reset(&mut r, sim.hash);
    s2.load_water(&mut r, &sim.water);
    s2.load_heat(&mut r, &sim.heat);
    let resumed = run(&mut r, &mut s2, 150);
    assert_eq!(original, resumed);
    std::fs::remove_dir_all(&dir).ok();
}
