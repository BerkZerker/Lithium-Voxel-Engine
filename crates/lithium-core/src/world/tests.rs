//! World mutation tests: voxels, uniform bricks and chunks, inserts,
//! eviction, pool exhaustion and recentring.

use super::*;
use crate::config::LevelConfig;
use crate::consts::CHUNK_BRICK_COUNT;
use crate::packed::{ChunkKind, PackedChunk};
use crate::testutil::mat::{DIRT, STONE};
use glam::UVec3;

fn small_world(dims: u32) -> World {
    crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(dims),
        max_trace_distance: f32::INFINITY,
    }]))
}

#[test]
fn set_get_and_free_on_empty() {
    let mut w = small_world(4);
    let v = IVec3::new(-3, 5, 70);
    assert_eq!(w.get_voxel(0, v), 0);
    assert!(w.set_voxel(0, v, STONE).unwrap());
    assert!(
        !w.set_voxel(0, v, STONE).unwrap(),
        "no-op write reports no change"
    );
    assert_eq!(w.get_voxel(0, v), STONE);
    assert_eq!(w.get_voxel(0, v + IVec3::X), 0);
    assert_eq!((w.bricks.used(), w.chunks.used()), (1, 1));
    assert!(w.set_voxel(0, v, 0).unwrap());
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.chunk_ref(0, IVec3::new(-1, 0, 1)), ChunkRef::EMPTY);
    assert!(!w.dirty.is_clean());
    // Outside the window.
    assert!(matches!(
        w.set_voxel(0, IVec3::splat(10_000), STONE),
        Err(WorldError::OutOfWindow { .. })
    ));
    assert_eq!(w.get_voxel(0, IVec3::splat(10_000)), 0);
}

#[test]
fn uniform_brick_materialises_and_collapses() {
    let mut w = small_world(4);
    // Fill one brick voxel by voxel: it collapses to a uniform ref.
    for z in 0..8 {
        for y in 0..8 {
            for x in 0..8 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    let r = w.brick_ref(0, IVec3::ZERO, 0);
    assert_eq!(r.kind(), BrickRefKind::Uniform(STONE));
    assert_eq!(w.bricks.used(), 0, "uniform brick holds no pool entry");
    let before = w.bricks.used();
    // Changing one voxel materialises a real brick.
    w.set_voxel(0, IVec3::new(3, 3, 3), DIRT).unwrap();
    assert!(matches!(
        w.brick_ref(0, IVec3::ZERO, 0).kind(),
        BrickRefKind::Pool(_)
    ));
    assert_eq!(w.bricks.used(), before + 1);
    assert_eq!(w.get_voxel(0, IVec3::new(3, 3, 3)), DIRT);
    assert_eq!(w.get_voxel(0, IVec3::new(3, 3, 4)), STONE);
    // Restoring it collapses again and frees the brick.
    w.set_voxel(0, IVec3::new(3, 3, 3), STONE).unwrap();
    assert_eq!(w.bricks.used(), before);
    // Carving the whole brick empties the chunk.
    for i in 0..512 {
        let c = crate::consts::brick_coord(i).as_ivec3();
        w.set_voxel(0, c, 0).unwrap();
    }
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
}

#[test]
fn uniform_chunk_is_a_sentinel_and_materialises_on_edit() {
    let mut w = small_world(2);
    assert_eq!(
        w.insert_packed(0, IVec3::ZERO, &PackedChunk::uniform(STONE))
            .unwrap(),
        ChunkKind::Uniform(STONE)
    );
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::uniform(STONE));
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.get_voxel(0, IVec3::new(63, 0, 17)), STONE);
    assert_eq!(
        w.brick_ref(0, IVec3::ZERO, 100).kind(),
        BrickRefKind::Uniform(STONE)
    );
    // A no-op write keeps the sentinel.
    assert!(!w.set_voxel(0, IVec3::new(5, 5, 5), STONE).unwrap());
    assert_eq!(w.chunks.used(), 0);
    // Changing one voxel materialises the chunk (512 uniform refs) and
    // then that one brick.
    w.dirty.clear();
    assert!(w.set_voxel(0, IVec3::new(5, 5, 5), DIRT).unwrap());
    assert_eq!((w.bricks.used(), w.chunks.used()), (1, 1));
    let ci = w.chunk_ref(0, IVec3::ZERO).index().unwrap();
    let c = w.chunks.get(ci);
    assert!(c.invariant_holds());
    assert_eq!(c.occupied_count(), 512);
    assert_eq!(c.pool_bricks().count(), 1);
    assert!(w.dirty.slot_dirty(0, w.levels[0].slot_of(IVec3::ZERO)));
    assert_eq!(w.get_voxel(0, IVec3::new(5, 5, 5)), DIRT);
    assert_eq!(w.get_voxel(0, IVec3::new(5, 5, 6)), STONE);
    assert_eq!(w.get_voxel(0, IVec3::new(40, 63, 0)), STONE);
    // Restoring it collapses the brick and then the chunk.
    assert!(w.set_voxel(0, IVec3::new(5, 5, 5), STONE).unwrap());
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::uniform(STONE));
    // Carving air into a uniform chunk works too; eviction frees nothing.
    w.set_voxel(0, IVec3::new(0, 63, 0), 0).unwrap();
    assert_eq!(w.get_voxel(0, IVec3::new(0, 63, 0)), 0);
    assert_eq!(w.chunks.used(), 1);
    w.insert_packed(0, IVec3::ZERO, &PackedChunk::uniform(DIRT))
        .unwrap();
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    w.evict_chunk(0, IVec3::ZERO);
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::UNLOADED);
}

#[test]
fn insert_packed_and_evict_return_pool_usage() {
    let mut w = small_world(2);
    let mut p = PackedChunk::uniform(STONE);
    let mut b = Brick::filled(STONE);
    b.set(0, 0, 0, 0);
    p.mixed.push(b);
    p.data.set_brick(9, BrickRef::pool(0));
    assert_eq!(
        w.insert_packed(0, IVec3::ZERO, &p).unwrap(),
        ChunkKind::Mixed
    );
    assert_eq!((w.bricks.used(), w.chunks.used()), (1, 1));
    assert_eq!(w.get_voxel(0, IVec3::new(8, 8, 0)), 0);
    assert_eq!(w.get_voxel(0, IVec3::new(9, 8, 0)), STONE);
    // Replacing frees the old occupant.
    w.insert_packed(0, IVec3::ZERO, &PackedChunk::empty())
        .unwrap();
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::EMPTY);
    w.insert_packed(0, IVec3::ZERO, &p).unwrap();
    w.evict_chunk(0, IVec3::ZERO);
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::UNLOADED);
}

#[test]
fn pool_exhaustion_is_an_error_not_a_leak() {
    let mut cfg = WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(2),
        max_trace_distance: f32::INFINITY,
    }]);
    cfg.brick_pool_capacity = 2;
    let mut w = crate::testutil::world(cfg);
    let mut p = PackedChunk::empty();
    for i in 0..3 {
        let mut b = Brick::EMPTY;
        b.set(0, 0, 0, STONE);
        p.mixed.push(b);
        p.data.set_brick(i, BrickRef::pool(i as u32));
    }
    assert!(matches!(
        w.insert_packed(0, IVec3::ZERO, &p),
        Err(WorldError::BrickPoolFull(_))
    ));
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
}

#[test]
fn recenter_frees_chunks_that_leave() {
    let mut w = small_world(4);
    w.set_voxel(0, IVec3::new(-100, 0, 0), STONE).unwrap();
    assert_eq!(w.chunks.used(), 1);
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(1, 0, 0), &mut d).unwrap();
    assert_eq!(d.invalidated.len(), 16);
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
}

/// At most `coarse` levels past 0 step a call, the longest waiting first,
/// and every window ends where `recenter_all` puts it.
#[test]
fn staggered_steps_catch_up() {
    let l = LevelConfig {
        dims: UVec3::splat(5),
        max_trace_distance: f32::INFINITY,
    };
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![l; 6]));
    let mut a = w.clone();
    let (mut deltas, mut waits) = (Vec::new(), Vec::new());
    w.recenter_staggered(glam::DVec3::ZERO, &mut deltas, &mut waits, 2);
    for _ in 0..3 {
        w.recenter_staggered(glam::DVec3::ZERO, &mut deltas, &mut waits, 2);
    }
    a.recenter_all(glam::DVec3::ZERO, &mut Vec::new());
    // Crossing the coarsest level's chunk face steps every level at once.
    let p = glam::DVec3::splat(-0.01);
    let mut steps = Vec::new();
    for _ in 0..4 {
        w.recenter_staggered(p, &mut deltas, &mut waits, 2);
        steps.push(deltas.iter().map(|d| !d.is_empty()).collect::<Vec<_>>());
    }
    let t = true;
    let f = false;
    assert_eq!(
        steps,
        vec![
            vec![t, t, t, f, f, f],
            vec![f, f, f, t, t, f],
            vec![f, f, f, f, f, t],
            vec![f, f, f, f, f, f],
        ]
    );
    a.recenter_all(p, &mut Vec::new());
    for (x, y) in w.levels.iter().zip(&a.levels) {
        assert_eq!(x.origin, y.origin);
        assert_eq!(x.table, y.table);
    }
    assert!(waits.iter().all(|&n| n == 0));
}

#[test]
fn recenter_all_floors_negative_positions() {
    let l = LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    };
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![l, l]));
    let mut deltas = Vec::new();
    // -1 cm is in chunk -1 at every level (floor, not truncation towards
    // zero), so both windows move by -1 on every axis.
    w.recenter_all(glam::DVec3::splat(-0.01), &mut deltas);
    assert_eq!(deltas.len(), 2);
    for (level, d) in w.levels.iter().zip(&deltas) {
        assert_eq!(level.origin, IVec3::splat(-3));
        assert_eq!(d.invalidated.len(), 64 - 27);
        assert_eq!(d.required.len(), 64 - 27);
        assert!(d.required.iter().all(|c| c.cmpeq(IVec3::splat(-3)).any()));
    }
    // An edited chunk on the window's -x face leaves when the camera
    // crosses x = 0: it is stashed and freed, the other edit stays.
    w.set_voxel(0, IVec3::new(-190, -1, -1), STONE).unwrap();
    w.set_voxel(0, IVec3::new(-1, -1, -1), DIRT).unwrap();
    assert_eq!(w.chunks.used(), 2);
    w.dirty.clear();
    w.recenter_all(glam::DVec3::new(0.5, -0.01, -0.01), &mut deltas);
    assert_eq!(w.levels[0].origin, IVec3::new(-2, -3, -3));
    assert!(deltas.iter().all(|d| d.invalidated.len() == 16));
    assert!(w.edited.is_stored(0, IVec3::new(-3, -1, -1)));
    assert_eq!((w.bricks.used(), w.chunks.used()), (1, 1));
    assert_eq!(w.get_voxel(0, IVec3::new(-190, -1, -1)), 0);
    assert_eq!(w.get_voxel(0, IVec3::new(-1, -1, -1)), DIRT);
    let vacated = w.levels[0].slot_of(IVec3::new(-3, -1, -1));
    assert!(w.dirty.slot_dirty(0, vacated));
}

/// (repro `f_`): a write that changes nothing (an empty brick into an
/// unloaded chunk) does not mark the chunk edited; a real change does.
#[test]
fn only_real_changes_mark_chunks_edited() {
    let mut w = small_world(4);
    w.store_brick(0, IVec3::ZERO, 0, &Brick::EMPTY).unwrap();
    assert!(!w.edited.is_live(0, IVec3::ZERO));
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::UNLOADED);
    w.insert_packed(0, IVec3::ZERO, &PackedChunk::uniform(STONE))
        .unwrap();
    w.store_brick(0, IVec3::ZERO, 3, &Brick::filled(STONE))
        .unwrap();
    assert!(!w.edited.is_live(0, IVec3::ZERO));
    w.store_brick(0, IVec3::ZERO, 3, &Brick::filled(DIRT))
        .unwrap();
    assert!(w.edited.is_live(0, IVec3::ZERO));
}

/// Replacing a chunk when the pool cannot hold the new one fails without
/// freeing the old one (no `UNLOADED` hole, nothing lost).
#[test]
fn insert_on_a_full_pool_keeps_the_old_chunk() {
    let mut cfg = small_world(4).config.clone();
    cfg.brick_pool_capacity = 3;
    let mut w = crate::testutil::world(cfg);
    let c = IVec3::ZERO;
    for i in 0..3 {
        w.set_voxel(0, IVec3::new(i * 8, 0, 0), STONE).unwrap();
    }
    let old = w.pack_chunk(0, c).unwrap();
    assert_eq!(old.mixed.len(), 3);
    let mut new = PackedChunk::empty();
    for i in 0..4 {
        let mut b = Brick::EMPTY;
        b.set(1, 1, 1, DIRT);
        new.mixed.push(b);
        new.data.set_brick(i, BrickRef::pool(i as u32));
    }
    assert!(matches!(
        w.put_chunk(0, c, new),
        Err(WorldError::BrickPoolFull(_))
    ));
    let kept = w.pack_chunk(0, c).expect("still loaded");
    assert_eq!(kept.data.bricks, old.data.bricks);
    assert_eq!(w.bricks.used(), 3);
}

/// A mixed insert takes the lowest free slots in brick order (as one
/// allocation per brick did), marks each for upload, and a failed one
/// allocates nothing, not even past the high-water mark.
#[test]
fn insert_packed_takes_the_lowest_free_slots_in_brick_order() {
    let mut cfg = small_world(4).config.clone();
    cfg.brick_pool_capacity = 8;
    let mut w = crate::testutil::world(cfg);
    let packed = |refs: &[(usize, u8)]| {
        let mut p = PackedChunk::empty();
        for (local, &(i, m)) in refs.iter().enumerate() {
            let mut b = Brick::EMPTY;
            b.set(1, 2, 3, m);
            p.mixed.push(b);
            p.data.set_brick(i, BrickRef::pool(local as u32));
        }
        p
    };
    let pool_refs = |w: &World, c: IVec3| -> Vec<(usize, u32, u8)> {
        let ChunkRefKind::Pool(ci) = w.chunk_ref(0, c).kind() else {
            panic!("{c} is not a pool chunk");
        };
        let data = *w.chunks.get(ci);
        (0..CHUNK_BRICK_COUNT)
            .filter_map(|i| match data.bricks[i].kind() {
                BrickRefKind::Pool(j) => Some((i, j, w.bricks.get(j).get(1, 2, 3))),
                _ => None,
            })
            .collect()
    };
    let (a, b, c) = (IVec3::ZERO, IVec3::X, IVec3::Z);
    // Locals out of brick order: brick 1 is mixed[1], 5 is mixed[2], 9
    // is mixed[0].
    w.insert_packed(0, a, &packed(&[(9, 3), (1, 1), (5, 2)]))
        .unwrap();
    assert_eq!(pool_refs(&w, a), vec![(1, 0, 1), (5, 1, 2), (9, 2, 3)]);
    let mut dirty = Vec::new();
    w.dirty.sorted_bricks(&mut dirty);
    assert_eq!(dirty, vec![0, 1, 2]);
    w.insert_packed(0, b, &packed(&[(0, 4), (7, 5)])).unwrap();
    assert_eq!(pool_refs(&w, b), vec![(0, 3, 4), (7, 4, 5)]);
    w.evict_chunk(0, a);
    let pc = packed(&[(2, 6), (3, 7), (4, 8), (6, 9)]);
    w.insert_packed(0, c, &pc).unwrap();
    assert_eq!(
        pool_refs(&w, c),
        vec![(2, 0, 6), (3, 1, 7), (4, 2, 8), (6, 5, 9)]
    );
    assert_eq!((w.bricks.used(), w.bricks.len()), (6, 6));
    let chunks = w.chunks.used();
    assert!(matches!(
        w.insert_packed(0, a, &packed(&[(0, 1), (1, 1), (2, 1)])),
        Err(WorldError::BrickPoolFull(_))
    ));
    assert_eq!((w.bricks.used(), w.bricks.len()), (6, 6));
    assert_eq!(w.chunks.used(), chunks);
    assert_eq!(w.chunk_ref(0, a), ChunkRef::UNLOADED);
}

/// The edited store counts its bytes, and over the configured cap new
/// edits are refused.
#[test]
fn edited_store_is_counted_and_capped() {
    let mut cfg = small_world(4).config.clone();
    cfg.edited_store_cap_bytes = Some(1000);
    let mut w = crate::testutil::world(cfg);
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
    }
    w.set_voxel(0, IVec3::new(1, 1, 1), STONE).unwrap();
    let edit = crate::Edit::Sphere {
        center: glam::DVec3::new(0.5, 0.5, 0.5),
        radius: 0.3,
        material: DIRT,
    };
    assert!(w.apply_edit(&edit).is_ok());
    assert_eq!(w.edited.stored_bytes(), 0);
    // Move the window away: the edited chunk is stashed.
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(10, 0, 0), &mut d).unwrap();
    let bytes = w.edited.stored_bytes();
    assert!(bytes > 1000, "{bytes}");
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) == ChunkRef::UNLOADED {
            w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
        }
    }
    let far = crate::Edit::Sphere {
        center: glam::DVec3::new(40.5, 0.5, 0.5),
        radius: 0.3,
        material: DIRT,
    };
    assert_eq!(
        w.apply_edit(&far),
        Err(WorldError::EditedStoreFull { bytes, cap: 1000 })
    );
    // Back home the chunk is restored and the store is empty again.
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    assert!(w.restore_stored(0, IVec3::ZERO).is_some());
    assert_eq!(w.edited.stored_bytes(), 0);
    assert!(w.apply_edit(&edit).is_ok());
}

#[test]
fn content_changes_are_listed_by_brick_coordinate() {
    // The renderer's radiance cache forgets what changed.
    let mut w = small_world(4);
    w.dirty.record_changed_bricks(true);
    let v = IVec3::new(-3, 5, 70);
    w.set_voxel(0, v, STONE).unwrap();
    // A no-op write is not a change.
    w.set_voxel(0, v, STONE).unwrap();
    let mut out = Vec::new();
    assert!(w.dirty.take_changed_bricks(&mut out));
    assert_eq!(out, vec![(0, v.div_euclid(IVec3::splat(8)))]);
    w.dirty.record_changed_bricks(false);
    w.set_voxel(0, v, DIRT).unwrap();
    assert!(w.dirty.take_changed_bricks(&mut out) && out.is_empty());
}

/// The settings' Apply: a resize empties the world and makes its windows
/// and pools again at the new config's size; the materials and the clock
/// stay.
#[test]
fn a_resize_empties_the_world_and_takes_the_new_windows_and_pools() {
    let mut w = small_world(4);
    w.set_voxel(0, IVec3::new(3, 1, 3), STONE).unwrap();
    w.clock.step = 7;
    let mut config = WorldConfig::from_levels(LevelConfig::cubes(2, 6)).with_sim_margin(1);
    config.brick_pool_capacity = 4096;
    w.resize(&config).unwrap();
    assert_eq!(w.levels.len(), 2);
    assert_eq!(w.levels[0].dims, UVec3::new(8, 6, 8));
    assert_eq!(
        (w.levels[0].trace_margin, w.levels[1].dims),
        (1, UVec3::splat(6))
    );
    assert!(
        w.levels
            .iter()
            .flat_map(|l| &l.table)
            .all(|&r| r == ChunkRef::UNLOADED)
    );
    assert_eq!((w.bricks.used(), w.chunks.used()), (0, 0));
    assert_eq!(w.bricks.capacity(), 4096);
    assert_eq!(w.chunks.capacity(), config.chunk_pool_capacity);
    assert_eq!(w.config.levels, config.levels);
    assert_eq!(w.clock.step, 7);
    assert_eq!(
        w.materials.get(STONE),
        crate::testutil::world(config.clone()).materials.get(STONE)
    );
    // It streams and edits as a new world of that size.
    assert!(w.set_voxel(0, IVec3::new(3, 1, 3), DIRT).unwrap());
    // A config that cannot build a world changes nothing.
    let bad = WorldConfig::from_levels(Vec::new());
    assert!(w.resize(&bad).is_err());
    assert_eq!(w.get_voxel(0, IVec3::new(3, 1, 3)), DIRT);
}
