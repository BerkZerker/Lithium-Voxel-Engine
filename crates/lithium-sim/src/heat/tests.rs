use super::*;

#[test]
fn keys_order_like_z_y_x() {
    let b = [
        IVec3::new(5, -3, 2),
        IVec3::new(-7, 9, -1),
        IVec3::new(0, 0, 0),
        IVec3::new(-1_048_576, 1_048_575, -1_048_576),
    ];
    for v in b {
        assert_eq!(unpack(pack(v).unwrap()), v);
    }
    let mut sorted: Vec<IVec3> = b.to_vec();
    sorted.sort_by_key(|v| (v.z, v.y, v.x));
    let mut by_key = b.to_vec();
    by_key.sort_by_key(|v| pack(*v).unwrap());
    assert_eq!(sorted, by_key);
    assert!(pack(IVec3::new(1 << 20, 0, 0)).is_none());
}

#[test]
fn round_div_halves_up() {
    assert_eq!(round_div(1499), 1);
    assert_eq!(round_div(1500), 2);
    assert_eq!(round_div(-1500), -1);
    assert_eq!(round_div(-1501), -2);
}

fn world() -> World {
    World::new(lithium_core::config::WorldConfig::from_levels(vec![
        lithium_core::config::LevelConfig {
            dims: glam::UVec3::splat(3),
            max_trace_distance: f32::INFINITY,
        },
    ]))
}

/// A hot brick cools towards the ambient the same after its heat record
/// is restored into a fresh field.
#[test]
fn heat_cooling_continues_after_restore() {
    use crate::state::SimConfig;

    let mut world = world();
    let mut state = SimState::new(SimConfig::default(), crate::RuleRegistry::new());
    state.anchors.push(IVec3::ZERO);
    let chunk = IVec3::ZERO;
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                world
                    .insert_packed(
                        0,
                        chunk + IVec3::new(x, y, z),
                        &lithium_core::PackedChunk::empty(),
                    )
                    .expect("the loaded window");
            }
        }
    }
    let settings = HeatSettings {
        every_ticks: 1,
        conduct_per_mille: 0,
        loss_per_mille: 100,
        drive_per_mille: 0,
        ..Default::default()
    };
    let mut field = HeatField::new(&settings, &world.materials, [NO_WAKE; 256]).expect("field");
    let brick = chunk * 8 + 3;
    field.restore(&HeatRecord {
        cells: vec![HeatCellRecord {
            brick,
            t: 20_000,
            last: 0,
            wake: NO_WAKE,
            weight: 0,
            src: 0,
            flags: COUNTED,
        }],
    });
    field.tick(&world, &state, &[], 1);
    assert_eq!(
        field.cell(brick).expect("hot cell").t,
        19_500,
        "10 percent cooling towards the 15 C ambient"
    );
    let record = field.record();
    let mut restored = HeatField::new(&settings, &world.materials, [NO_WAKE; 256]).expect("field");
    restored.restore(&record);
    for t in 2..20 {
        field.tick(&world, &state, &[], t);
        restored.tick(&world, &state, &[], t);
        assert_eq!(field.record(), restored.record(), "tick {t}");
        assert_eq!(field.digest(), restored.digest(), "tick {t}");
        assert_eq!(HeatRead { field: &restored }.ambient(), 15_000);
    }
}

/// A brick's count from its known materials, eight voxels at a time, is the
/// count from its voxels one by one.
#[test]
fn a_count_by_the_palette_matches_the_voxel_count() {
    use lithium_core::brick::{Brick, BrickEdit};
    use lithium_core::testutil::mat::{ASH, CHARCOAL, EMBER, EMBER_DYING, STONE};

    let mut world =
        lithium_gen::testutil::test_world(lithium_core::config::WorldConfig::from_levels(vec![
            lithium_core::config::LevelConfig {
                dims: glam::UVec3::splat(3),
                max_trace_distance: f32::INFINITY,
            },
        ]));
    world
        .insert_packed(0, IVec3::ZERO, &lithium_core::PackedChunk::empty())
        .expect("chunk");
    let file =
        crate::rules::ReactionsFile::from_toml(include_str!("../../tests/data/reactions.toml"))
            .expect("reactions");
    let field = file
        .heat_field(&world.materials)
        .expect("heat field")
        .expect("a heat field");
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let pick = [0, 0, EMBER, EMBER_DYING, ASH, CHARCOAL, STONE];
    for round in 0..200 {
        let b = IVec3::new(round % 8, (round / 8) % 8, 3);
        let old = world.expand_brick(world.brick_ref(
            0,
            IVec3::ZERO,
            lithium_core::consts::brick_index_v(b.as_uvec3()),
        ));
        let mut new = Brick::EMPTY;
        let kinds = 1 + next() as usize % pick.len();
        for row in 0..64 {
            let uniform = next() % 3 == 0;
            let m = pick[next() as usize % kinds];
            for x in 0..8 {
                let m = if uniform {
                    m
                } else {
                    pick[next() as usize % kinds]
                };
                new.set_index(row * 8 + x, m);
            }
        }
        let bi = lithium_core::consts::brick_index_v(b.as_uvec3());
        let Some(edit) = BrickEdit::of(old, new) else {
            continue;
        };
        world
            .store_edited_brick(0, IVec3::ZERO, bi, &edit)
            .expect("store");
        let by_palette = field.count(&world, b);
        if let lithium_core::refs::BrickRefKind::Pool(i) =
            world.brick_ref(0, IVec3::ZERO, bi).kind()
        {
            let _ = world.bricks.get_mut(i);
        }
        assert_eq!(by_palette, field.count(&world, b), "round {round}");
    }
}
