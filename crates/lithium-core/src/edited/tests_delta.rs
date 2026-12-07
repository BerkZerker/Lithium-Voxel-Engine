//! Level 0 deltas in the edited store: stash then restore gives the same
//! chunk, bricks written back are dropped, the hashes do not depend on
//! where a chunk is.

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::brick::Brick;
use crate::config::{LevelConfig, WorldConfig};
use crate::consts::CHUNK_BRICK_COUNT;
use crate::testutil::mat::{DIRT, STONE};
use crate::{Edit, RecenterDelta};

/// Rolling stone with a dirt skin: mixed bricks near y = 0.
pub(crate) fn ground(v: IVec3) -> u8 {
    let h = ((v.x / 5 + v.z / 7) % 9).abs() - 4;
    if v.y < h - 2 {
        STONE
    } else if v.y < h {
        DIRT
    } else {
        0
    }
}

/// The test generator: [`ground`].
pub(crate) struct Ground;

impl ChunkBase for Ground {
    fn base_chunk(&self, lod: u8, coord: IVec3, out: &mut PackedChunk) {
        assert_eq!(lod, 0, "the test worlds derive no coarse chunks");
        out.clear();
        for i in 0..CHUNK_BRICK_COUNT {
            let b0 = coord * 64 + crate::consts::brick_coord(i).as_ivec3() * 8;
            let mut b = Brick::EMPTY;
            for z in 0..8 {
                for y in 0..8 {
                    for x in 0..8 {
                        b.set(
                            x,
                            y,
                            z,
                            ground(b0 + IVec3::new(x as i32, y as i32, z as i32)),
                        );
                    }
                }
            }
            if b.is_empty() {
                continue;
            }
            let r = match b.is_uniform() {
                Some(m) => BrickRef::uniform(m),
                None => {
                    out.mixed.push(b);
                    BrickRef::pool(out.mixed.len() as u32 - 1)
                }
            };
            out.data.set_brick(i, r);
        }
    }
}

/// A one-level world of 4 chunk cubes at the origin, filled by
/// [`Ground`], with `Ground` as its chunk base when `based`.
pub(crate) fn world(based: bool) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    if based {
        w.set_chunk_base(Arc::new(Ground));
    }
    fill(&mut w);
    w
}

/// Generate every unloaded slot (restoring stored chunks first), as the
/// streamer does.
pub(crate) fn fill(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        if let Some(r) = w.restore_stored(0, c) {
            r.unwrap();
            continue;
        }
        let mut p = PackedChunk::empty();
        Ground.base_chunk(0, c, &mut p);
        w.insert_packed(0, c, &p).unwrap();
    }
}

pub(crate) fn edit(w: &mut World) {
    let carve = Edit::Sphere {
        center: DVec3::new(0.3, 0.0, 0.2),
        radius: 1.3,
        material: 0,
    };
    w.apply_edit_propagated(&carve).unwrap().unwrap();
    let wall = Edit::Box {
        min: DVec3::new(2.0, -1.0, -3.0),
        max: DVec3::new(2.5, 1.5, 1.0),
        material: DIRT,
    };
    w.apply_edit_propagated(&wall).unwrap().unwrap();
    // One voxel in another chunk.
    w.set_voxel(0, IVec3::new(-60, 3, 40), STONE).unwrap();
}

pub(crate) fn away(w: &mut World) {
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(40, 0, 0), &mut d).unwrap();
    assert_eq!(w.edited.live_count(), 0);
}

pub(crate) fn back(w: &mut World) {
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    fill(w);
}

/// Every edited chunk's content, in key order.
pub(crate) fn snapshot(w: &World) -> Vec<(IVec3, PackedChunk)> {
    w.edited_level0_chunks()
        .into_iter()
        .map(|c| (c, w.pack_chunk(0, c).expect("loaded")))
        .collect()
}

#[test]
fn stash_then_restore_gives_the_same_chunks() {
    let mut w = world(true);
    edit(&mut w);
    let before = snapshot(&w);
    let masks: Vec<_> = before.iter().map(|(c, _)| w.touched_mask(*c)).collect();
    let hash = w.state_hash();
    let hashes: Vec<_> = before.iter().map(|(c, _)| w.chunk_hash(0, *c)).collect();
    let whole: usize = before
        .iter()
        .map(|(_, p)| super::whole_chunk_bytes(p))
        .sum();
    away(&mut w);
    assert_eq!(w.edited.stored_count(), before.len());
    for (c, _) in &before {
        let d = w.edited.stored_chunk(0, *c).and_then(StoredChunk::delta);
        assert_eq!(d.map(ChunkDelta::base), Some(DeltaBase::Generated), "{c}");
    }
    assert_eq!(w.state_hash(), hash, "stored hashes as live");
    let stored: Vec<_> = before.iter().map(|(c, _)| w.chunk_hash(0, *c)).collect();
    assert_eq!(stored, hashes);
    assert!(
        w.edited.stored_bytes() * 4 < whole,
        "deltas {} against whole chunks {whole}",
        w.edited.stored_bytes()
    );
    back(&mut w);
    assert_eq!(snapshot(&w), before);
    let after: Vec<_> = before.iter().map(|(c, _)| w.touched_mask(*c)).collect();
    assert_eq!(after, masks, "touched masks survive");
    assert_eq!(w.state_hash(), hash);
    assert_eq!(w.edited.stored_count(), 0);
    // And again (the bases came back from the generator).
    away(&mut w);
    back(&mut w);
    assert_eq!(snapshot(&w), before);
}

#[test]
fn a_brick_written_back_to_its_base_is_dropped() {
    let mut w = world(true);
    let v = IVec3::new(9, -3, 9);
    let was = w.get_voxel(0, v);
    let other = IVec3::new(9, -3, 30);
    w.set_voxel(0, v, if was == STONE { DIRT } else { STONE })
        .unwrap();
    w.set_voxel(0, other, 0).unwrap();
    w.set_voxel(0, v, was).unwrap();
    let c = IVec3::new(0, -1, 0);
    assert!(w.touched_mask(c).is_some_and(|m| m != [0; 8]));
    let before = snapshot(&w);
    away(&mut w);
    let d = w
        .edited
        .stored_chunk(0, c)
        .and_then(StoredChunk::delta)
        .unwrap();
    assert_eq!(d.touched_bricks().count(), 1, "only the other brick");
    back(&mut w);
    assert_eq!(snapshot(&w), before);
}

#[test]
fn without_a_base_chunks_are_stored_against_air() {
    let mut w = world(false);
    edit(&mut w);
    let before = snapshot(&w);
    let hash = w.state_hash();
    away(&mut w);
    let (_, d) = w.edited.stored().next().unwrap();
    assert_eq!(d.delta().map(ChunkDelta::base), Some(DeltaBase::Air));
    assert_eq!(w.state_hash(), hash);
    back(&mut w);
    assert_eq!(snapshot(&w), before);
    assert_eq!(w.state_hash(), hash);
}

/// A chunk installed whole (a save, a recording's restore) is stored
/// whole the first time, and only its changes once restored onto the
/// generator's chunk.
#[test]
fn a_whole_chunk_compacts_after_one_restore() {
    let mut w = world(true);
    let c = IVec3::new(0, -1, 0);
    let mut p = w.pack_chunk(0, c).unwrap();
    let mut b = Brick::filled(DIRT);
    b.set(1, 2, 3, STONE);
    p.mixed.push(b);
    p.data
        .set_brick(5, BrickRef::pool(p.mixed.len() as u32 - 1));
    w.put_chunk(0, c, p).unwrap();
    let p = w.pack_chunk(0, c).unwrap();
    assert_eq!(w.touched_mask(c), Some([u64::MAX; 8]));
    away(&mut w);
    let first = w.edited.stored_chunk(0, c).unwrap().bytes();
    back(&mut w);
    assert_eq!(w.pack_chunk(0, c).as_ref(), Some(&p));
    let mut one = [0u64; 8];
    one[0] = 1 << 5;
    assert_eq!(w.touched_mask(c), Some(one));
    away(&mut w);
    let second = w.edited.stored_chunk(0, c).unwrap().bytes();
    assert!(second * 10 < first, "{second} after {first}");
    back(&mut w);
    assert_eq!(w.pack_chunk(0, c), Some(p));
}

/// A save loads level 0 chunks as deltas against air; the streamer's
/// restore onto the generated chunk learns their bases.
#[test]
fn saves_round_trip_through_deltas() {
    let mut w = world(true);
    edit(&mut w);
    let before = snapshot(&w);
    let hash = w.state_hash();
    away(&mut w);
    let path = std::env::temp_dir().join(format!("lithium-delta-{}.lith", std::process::id()));
    let meta = crate::SaveMeta {
        seed: 0,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();
    let mut w2 = world(true);
    w2.load_edits(&path).unwrap();
    std::fs::remove_file(&path).ok();
    fill(&mut w2);
    assert_eq!(snapshot(&w2), before);
    assert_eq!(w2.state_hash(), hash);
}
