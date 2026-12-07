//! Undo/redo tests on a three-level world with terrain-like content.

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::refs::ChunkRef;
use crate::testutil::Rng;
use crate::testutil::mat::{DIRT, GRASS, STONE};
use crate::world::WorldError;
use glam::{DVec3, UVec3, Vec3};

fn world() -> World {
    let levels = (0..3)
        .map(|i| LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: if i == 2 { f32::INFINITY } else { 8.0 },
        })
        .collect();
    crate::testutil::world(WorldConfig::from_levels(levels))
}

/// Terrain-like content at every level: stone below y = 0, a noisy
/// grass/dirt layer in the y = 0 chunk row, air above. Coarse levels
/// get their own content (as a generator would), not a downsample.
fn fill(w: &mut World, seed: u64) {
    let mut rng = Rng(seed);
    for li in 0..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(li, c, &p).unwrap();
            if c.y == 0 {
                let base = c * 64;
                for _ in 0..300 {
                    let v = base
                        + IVec3::new(
                            rng.below(64) as i32,
                            rng.below(12) as i32,
                            rng.below(64) as i32,
                        );
                    let m = [STONE, DIRT, GRASS][rng.below(3) as usize];
                    w.set_voxel(li, v, m).unwrap();
                }
            }
        }
    }
}

fn all_voxels(w: &World) -> Vec<u8> {
    let mut out = Vec::new();
    for (li, l) in w.levels.iter().enumerate() {
        let lo = l.origin * 64;
        let hi = l.max_chunk() * 64;
        // Every 3rd voxel keeps the test fast but covers every brick.
        for z in (lo.z..hi.z).step_by(3) {
            for y in (-16..20).step_by(1) {
                for x in (lo.x..hi.x).step_by(3) {
                    out.push(w.get_voxel(li, IVec3::new(x, y, z)));
                }
            }
        }
    }
    out
}

#[test]
fn undo_restores_voxels_and_pools_and_redo_reapplies() {
    let mut w = world();
    fill(&mut w, 7);
    let before = all_voxels(&w);
    let pools = (w.bricks.used(), w.chunks.used());
    let mut h = EditHistory::default();

    let carve = Edit::Sphere {
        center: DVec3::new(0.3, 0.2, -0.4),
        radius: 1.7,
        material: 0,
    };
    let place = Edit::Cylinder {
        center: DVec3::new(1.0, 0.5, 1.0),
        axis: Vec3::Y,
        radius: 0.8,
        half_height: 0.6,
        material: DIRT,
    };
    h.apply(&mut w, &carve).unwrap().unwrap();
    let after_carve = all_voxels(&w);
    assert_ne!(after_carve, before);
    h.begin_stroke();
    h.apply(&mut w, &place).unwrap();
    h.apply(
        &mut w,
        &Edit::Box {
            min: DVec3::new(-1.0, 0.0, -1.0),
            max: DVec3::new(-0.2, 0.7, 0.3),
            material: STONE,
        },
    )
    .unwrap();
    h.end_stroke();
    let after_both = all_voxels(&w);
    let pools_both = (w.bricks.used(), w.chunks.used());
    assert_eq!((h.undo_depth(), h.redo_depth()), (2, 0));
    assert!(h.bytes() > 0);

    assert!(h.undo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), after_carve);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), before, "undo restores every level");
    assert_eq!((w.bricks.used(), w.chunks.used()), pools);
    assert!(!h.undo(&mut w).unwrap());
    assert_eq!(h.redo_depth(), 2);

    assert!(h.redo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), after_carve);
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), after_both);
    assert_eq!((w.bricks.used(), w.chunks.used()), pools_both);
    assert!(!h.redo(&mut w).unwrap());

    // A new edit clears redo.
    h.undo(&mut w).unwrap();
    h.apply(&mut w, &carve).unwrap();
    assert_eq!(h.redo_depth(), 0);
}

#[test]
fn memory_cap_drops_oldest() {
    let mut w = world();
    fill(&mut w, 3);
    let mut h = EditHistory::new(64 * 1024);
    for i in 0..20 {
        let e = Edit::Sphere {
            center: Vec3::new(-2.0 + i as f32 * 0.2, 0.0, 0.0).as_dvec3(),
            radius: 0.6,
            material: 0,
        };
        h.apply(&mut w, &e).unwrap();
        assert!(h.bytes() <= 64 * 1024 || h.undo_depth() == 1);
    }
    assert!(h.undo_depth() < 20);
    let total = h.bytes();
    h.clear();
    assert!(total > 0 && h.bytes() == 0);
}

#[test]
fn undo_needs_the_level0_chunks_loaded() {
    let mut w = world();
    fill(&mut w, 5);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: (Vec3::ZERO).as_dvec3(),
            radius: 0.5,
            material: 0,
        },
    )
    .unwrap();
    w.evict_chunk(0, IVec3::ZERO);
    assert_eq!(h.undo(&mut w), Err(CommandError::Unloaded));
    assert_eq!(h.undo_depth(), 1, "entry kept for later");
    assert!(w.restore_stored(0, IVec3::ZERO).is_some());
    assert!(h.undo(&mut w).unwrap());
}

#[test]
fn empty_strokes_and_missed_edits_record_nothing() {
    let mut w = world();
    fill(&mut w, 9);
    let mut h = EditHistory::default();
    h.begin_stroke();
    h.end_stroke();
    assert_eq!((h.undo_depth(), h.bytes()), (0, 0));
    // A brush outside the level 0 window: refused, nothing recorded,
    // also inside an open stroke.
    let far = Edit::Sphere {
        center: (Vec3::splat(500.0)).as_dvec3(),
        radius: 1.0,
        material: 0,
    };
    assert_eq!(h.apply(&mut w, &far), Err(CommandError::Unloaded));
    h.begin_stroke();
    assert_eq!(h.apply(&mut w, &far), Err(CommandError::Unloaded));
    assert_eq!(h.undo_depth(), 0);
    h.end_stroke();
    assert_eq!((h.undo_depth(), h.bytes()), (0, 0));
    assert_eq!(h.undo(&mut w), Ok(false));
    assert_eq!(h.redo(&mut w), Ok(false));
}

#[test]
fn a_stroke_snapshots_each_brick_once_and_undoes_as_one_step() {
    let mut w = world();
    fill(&mut w, 4);
    let before = all_voxels(&w);
    let mut h = EditHistory::default();
    let dab = |x: f32, material: u8| Edit::Sphere {
        center: Vec3::new(x, 0.3, 0.2).as_dvec3(),
        radius: 0.7,
        material,
    };
    h.begin_stroke();
    h.apply(&mut w, &dab(0.0, 0)).unwrap();
    let first = h.bytes();
    // The same dab again touches only bricks already snapshotted.
    h.apply(&mut w, &dab(0.0, 0)).unwrap();
    assert_eq!(h.bytes(), first);
    // Overlapping dabs that place and carve the same voxels.
    h.apply(&mut w, &dab(0.4, DIRT)).unwrap();
    h.apply(&mut w, &dab(0.8, 0)).unwrap();
    h.apply(&mut w, &dab(0.4, STONE)).unwrap();
    assert_eq!(h.undo_depth(), 1, "an open stroke counts once");
    h.end_stroke();
    let after = all_voxels(&w);
    assert_ne!(after, before);
    assert_eq!(h.undo_depth(), 1);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), before, "first snapshot of each brick wins");
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), after);
}

#[test]
fn the_newest_entry_survives_a_tiny_cap() {
    let mut w = world();
    fill(&mut w, 6);
    let mut h = EditHistory::new(1);
    let carve = |x: f32| Edit::Sphere {
        center: Vec3::new(x, 0.0, 0.0).as_dvec3(),
        radius: 0.5,
        material: 0,
    };
    h.apply(&mut w, &carve(-1.0)).unwrap();
    assert_eq!(h.undo_depth(), 1);
    let one = all_voxels(&w);
    h.apply(&mut w, &carve(1.0)).unwrap();
    assert_eq!(h.undo_depth(), 1, "older entries dropped first");
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), one);
    assert!(!h.undo(&mut w).unwrap());
}

#[test]
fn undo_skips_coarse_chunks_that_left_their_window() {
    let mut w = world();
    fill(&mut w, 8);
    let level0 = |w: &World| {
        (-40..40)
            .flat_map(|x| (-8..12).map(move |y| IVec3::new(x, y, 5)))
            .map(|v| w.get_voxel(0, v))
            .collect::<Vec<u8>>()
    };
    let before = level0(&w);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(0.0, 0.2, 0.3),
            radius: 1.2,
            material: 0,
        },
    )
    .unwrap();
    // Move level 2 far away: its rebuilt chunks are dropped (coarse
    // chunks are derived again when they load).
    assert!(w.edited.live().any(|(l, _)| l == 2));
    let mut d = crate::RecenterDelta::default();
    w.recenter_level(2, IVec3::splat(40), &mut d).unwrap();
    assert!(w.edited.live().all(|(l, _)| l != 2));
    assert!(w.edited.stored().all(|((l, _), _)| l == 0));
    // Undo still restores the loaded levels and skips the rest.
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(level0(&w), before);
    assert!(h.redo(&mut w).unwrap());
    assert_ne!(level0(&w), before);
}

/// Level 2 voxels of the column around the origin (repro `c_`).
fn level2_column(w: &World) -> Vec<u8> {
    let mut v = Vec::new();
    for z in 0..16 {
        for y in -8..2 {
            for x in 0..16 {
                v.push(w.get_voxel(2, IVec3::new(x, y, z)));
            }
        }
    }
    v
}

/// (repro `c_`): undo of an edit whose propagation rebuilt an unloaded
/// level 1 chunk whole also restores the level 2 bricks that rebuild went
/// on to change.
#[test]
fn undo_after_whole_chunk_rebuild_restores_coarser_levels() {
    let mut w = world();
    let hole = IVec3::new(0, -1, 0);
    for li in 0..3 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            if li == 1 && c == hole {
                continue;
            }
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(li, c, &p).unwrap();
        }
    }
    // Level 2 from the "generator" differs from a downsample of level 1
    // here, so a stale rebuild would show.
    w.set_voxel(2, IVec3::new(3, -2, 3), DIRT).unwrap();
    let before = level2_column(&w);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(2.0, -0.5, 2.0),
            radius: 1.0,
            material: 0,
        },
    )
    .unwrap();
    assert_ne!(w.chunk_ref(1, hole), ChunkRef::UNLOADED);
    let changed = before
        .iter()
        .zip(&level2_column(&w))
        .filter(|(a, b)| a != b)
        .count();
    assert!(changed > 0, "the edit reaches level 2");
    h.undo(&mut w).unwrap();
    assert_eq!(level2_column(&w), before);
    h.redo(&mut w).unwrap();
    assert_ne!(level2_column(&w), before);
}

/// Redoing a cut while the world is at `MAX_OBJECTS` fails before
/// changing anything and keeps the entry; once there is room it works.
#[test]
fn redo_of_a_cut_at_the_object_cap_changes_nothing() {
    use crate::ObjectState;
    use crate::object::{MAX_OBJECTS, solid_sphere};
    let mut w = world();
    fill(&mut w, 3);
    let mut h = EditHistory::default();
    let cut = Edit::Sphere {
        center: DVec3::new(1.0, -0.5, 1.0),
        radius: 0.6,
        material: 0,
    };
    let cut = CutCommand::at_rest(FixedEdit::from_edit(&cut), w.allocate_object_serial());
    h.cut(&mut w, &cut).unwrap().expect("an object");
    h.undo(&mut w).unwrap();
    assert!(w.objects.is_empty());
    let mut fillers = Vec::new();
    while w.objects.len() < MAX_OBJECTS {
        let at = glam::DVec3::new(0.0, 10.0, 0.0);
        fillers.push(
            w.add_object(&solid_sphere(0.1, STONE), ObjectState::at(at, IVec3::ZERO))
                .unwrap(),
        );
    }
    let before = all_voxels(&w);
    let used = (w.bricks.used(), w.chunks.used());
    assert_eq!(
        h.redo(&mut w),
        Err(CommandError::World(WorldError::TooManyObjects))
    );
    assert_eq!(all_voxels(&w), before);
    assert_eq!((w.bricks.used(), w.chunks.used()), used);
    assert_eq!((h.undo_depth(), h.redo_depth()), (0, 1));
    w.remove_object(fillers[0]);
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(w.objects.len(), MAX_OBJECTS);
    assert_ne!(all_voxels(&w), before);
}

/// An undo that needs more bricks than the pool has left fails before
/// changing anything (the live chunks are never freed first); with room
/// it succeeds.
#[test]
fn undo_at_a_full_pool_changes_nothing() {
    let mut w = world();
    fill(&mut w, 4);
    let mut h = EditHistory::default();
    let before_edit = all_voxels(&w);
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(1.0, 0.2, 1.0),
            radius: 1.5,
            material: 0,
        },
    )
    .unwrap();
    // Use up the pool.
    let mut hog = Vec::new();
    while let Ok(i) = w.bricks.alloc() {
        hog.push(i);
    }
    let after_edit = all_voxels(&w);
    assert!(matches!(
        h.undo(&mut w),
        Err(CommandError::World(WorldError::BrickPoolFull(_)))
    ));
    assert_eq!(all_voxels(&w), after_edit);
    assert_eq!(h.undo_depth(), 1);
    for i in hog {
        w.bricks.free(i);
    }
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(all_voxels(&w), before_edit);
}

/// A cut of air changes nothing, so it records nothing and keeps the
/// redo stack; a real edit clears it.
#[test]
fn an_empty_cut_keeps_redo() {
    let mut w = world();
    fill(&mut w, 4);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(1.0, -0.5, 1.0),
            radius: 0.7,
            material: 0,
        },
    )
    .unwrap();
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(h.redo_depth(), 1);
    let air = CutCommand::at_rest(
        FixedEdit::from_edit(&Edit::Sphere {
            center: DVec3::new(2.0, 6.0, 2.0),
            radius: 0.5,
            material: 0,
        }),
        w.allocate_object_serial(),
    );
    assert_eq!(h.cut(&mut w, &air), Ok(None));
    assert_eq!((h.undo_depth(), h.redo_depth()), (0, 1));
    let bytes = h.bytes();
    assert!(bytes > 0);
    assert!(h.redo(&mut w).unwrap());
    assert!(h.undo(&mut w).unwrap());
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(-1.0, -0.5, -1.0),
            radius: 0.5,
            material: DIRT,
        },
    )
    .unwrap();
    assert_eq!(h.redo_depth(), 0);
}
