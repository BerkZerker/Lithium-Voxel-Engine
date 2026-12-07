//! The edited store: packing round trips, chunks leaving the window,
//! simulation records and put_chunk outside the window.

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::packed::SimRecord;
use crate::testutil::mat::{DIRT, STONE};
use crate::{Edit, RecenterDelta};
use glam::{DVec3, UVec3};

fn world() -> World {
    crate::testutil::world(WorldConfig::from_levels(vec![
        LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: 8.0,
        },
        LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        },
    ]))
}

fn fill(w: &mut World) {
    for li in 0..2 {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(li, c, &p).unwrap();
        }
    }
}

#[test]
fn pack_round_trips() {
    let mut w = world();
    fill(&mut w);
    w.set_voxel(0, IVec3::new(3, -1, 3), DIRT).unwrap();
    w.set_voxel(0, IVec3::new(3, 0, 3), DIRT).unwrap();
    let p = w.pack_chunk(0, IVec3::new(0, -1, 0)).unwrap();
    assert_eq!(p.kind(), ChunkKind::Mixed);
    assert_eq!(p.mixed.len(), 1);
    let mut w2 = world();
    fill(&mut w2);
    w2.insert_packed(0, IVec3::new(0, -1, 0), &p).unwrap();
    for v in [
        IVec3::new(3, -1, 3),
        IVec3::new(3, -2, 3),
        IVec3::new(2, -1, 3),
    ] {
        assert_eq!(w.get_voxel(0, v), w2.get_voxel(0, v));
    }
    assert_eq!(w.pack_chunk(0, IVec3::splat(100)).map(|p| p.kind()), None);
}

#[test]
fn edited_chunks_survive_leaving_the_window() {
    let mut w = world();
    fill(&mut w);
    let e = Edit::Sphere {
        center: DVec3::new(1.0, 0.0, 1.0),
        radius: 1.0,
        material: 0,
    };
    w.apply_edit_propagated(&e).unwrap().unwrap();
    assert!(w.edited.is_live(0, IVec3::new(0, -1, 0)));
    assert!(w.edited.is_live(1, IVec3::new(0, -1, 0)), "propagated");
    let carved = IVec3::new(16, -2, 16);
    assert_eq!(w.get_voxel(0, carved), 0);
    let (bricks, chunks) = (w.bricks.used(), w.chunks.used());

    // Move level 0 far away: the edited chunks are stashed and freed.
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(50, 0, 0), &mut d).unwrap();
    assert_eq!(w.edited.live().filter(|k| k.0 == 0).count(), 0);
    assert!(w.edited.is_stored(0, IVec3::new(0, -1, 0)));
    assert!(w.bricks.used() < bricks);

    // Come back: unloaded until restored, then identical.
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    assert_eq!(w.chunk_ref(0, IVec3::new(0, -1, 0)), ChunkRef::UNLOADED);
    for c in d.required.clone() {
        if w.restore_stored(0, c).is_none() {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
    }
    assert_eq!(w.edited.stored_count(), 0);
    assert_eq!(w.get_voxel(0, carved), 0);
    assert_eq!(w.get_voxel(0, IVec3::new(16, -40, 16)), STONE);
    assert_eq!((w.bricks.used(), w.chunks.used()), (bricks, chunks));
}

/// A frozen simulation record rides with its edited chunk into the
/// store and comes back to the frozen map on restore; a record of an
/// unedited chunk stays in the map.
#[test]
fn sim_records_follow_their_chunk() {
    let mut w = world();
    fill(&mut w);
    let edited = IVec3::new(0, -1, 0);
    let plain = IVec3::new(1, -1, 0);
    w.set_voxel(0, IVec3::new(3, -1, 3), DIRT).unwrap();
    let rec = |t| SimRecord {
        tick: t,
        awake: [1, 0, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    };
    w.edited.put_sim_record(edited, rec(5));
    w.edited.put_sim_record(plain, rec(6));
    w.edited.put_sim_record(IVec3::ZERO, SimRecord::default());
    assert_eq!(w.edited.frozen().count(), 2, "empty records are dropped");
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(50, 0, 0), &mut d).unwrap();
    assert!(w.edited.is_stored(0, edited));
    assert_eq!(
        w.edited.stored_chunk(0, edited).unwrap().sim(),
        Some(&rec(5))
    );
    assert_eq!(w.edited.frozen().collect::<Vec<_>>(), vec![plain]);
    assert_eq!(w.edited.sim_records().len(), 2);
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    assert!(w.restore_stored(0, edited).unwrap().is_ok());
    assert_eq!(w.edited.frozen().count(), 2);
    assert_eq!(w.edited.take_sim_record(edited), Some(rec(5)));
    assert_eq!(w.edited.sim_record(plain), Some(&rec(6)));
}

#[test]
fn put_chunk_outside_the_window_stores_it() {
    let mut w = world();
    w.put_chunk(0, IVec3::splat(40), PackedChunk::uniform(DIRT))
        .unwrap();
    assert!(w.edited.is_stored(0, IVec3::splat(40)));
    w.put_chunk(0, IVec3::ZERO, PackedChunk::uniform(DIRT))
        .unwrap();
    assert!(w.edited.is_live(0, IVec3::ZERO));
    assert_eq!(w.get_voxel(0, IVec3::ONE), DIRT);
    w.reset();
    assert_eq!(w.edited.live_count() + w.edited.stored_count(), 0);
    assert_eq!(w.chunk_ref(0, IVec3::ZERO), ChunkRef::UNLOADED);
}
