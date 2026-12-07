use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::consts::VOXELS_PER_METER;
use crate::edit::{Edit, voxels_in_edit};
use crate::hash::StableHasher;
use crate::save::SaveMeta;
use crate::testutil::mat::{DIRT, STONE};
use crate::{ChunkRef, CommandKind, EditHistory, FixedEdit, PackedChunk, RecenterDelta};

fn config() -> WorldConfig {
    WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }])
}

fn generated(c: IVec3) -> PackedChunk {
    if c.y < 0 {
        PackedChunk::uniform(STONE)
    } else {
        PackedChunk::empty()
    }
}

/// One level of 4³ chunks: stone below y = 0, air above.
fn world() -> World {
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    w
}

/// Fill every unloaded slot of the window, restoring stored chunks
/// first (what the streamer does).
fn stream(w: &mut World) {
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        if w.restore_stored(0, c).is_none() {
            w.insert_packed(0, c, &generated(c)).unwrap();
        }
    }
}

/// A box brush over voxels `[lo, hi)`.
fn boxed(lo: IVec3, hi: IVec3, material: u8) -> Edit {
    let m = VOXELS_PER_METER as f64;
    Edit::Box {
        min: lo.as_dvec3() / m,
        max: hi.as_dvec3() / m,
        material,
    }
}

fn byte(grain: u8, colour: u8, built: bool) -> StructureByte {
    StructureByte::new(grain, colour, built).unwrap()
}

/// Every voxel of the layer with a non-zero byte, in key order.
fn bytes(w: &World) -> Vec<(IVec3, u8)> {
    let mut out = Vec::new();
    for (key, page) in w.structure_layer.iter() {
        for (i, &b) in page.iter().enumerate() {
            if b != 0 {
                out.push((key * 8 + crate::consts::brick_coord(i).as_ivec3(), b));
            }
        }
    }
    out
}

#[test]
fn fields_pack_into_one_byte() {
    let b = byte(13, 7, true);
    assert_eq!((b.grain(), b.colour(), b.is_built()), (13, 7, true));
    assert_eq!(b.0, 0xFD);
    assert_eq!(byte(2, 0, false).0, 2);
    assert_eq!(byte(0, 3, false).0, 0x30);
    assert_eq!(byte(0, 0, true).0, StructureByte::BUILT);
    assert_eq!(StructureByte::new(14, 0, false), None);
    assert_eq!(StructureByte::new(0, 8, false), None);
    assert_eq!(b.with_built(false), byte(13, 7, false));
    assert_eq!(StructureByte::NONE.with_built(true).0, StructureByte::BUILT);
}

#[test]
fn set_needs_a_loaded_solid_voxel_and_marks_the_chunk() {
    let mut w = world();
    let v = IVec3::new(3, -5, 2);
    assert_eq!(w.structure(v), StructureByte::NONE);
    assert_eq!(
        w.set_structure(IVec3::new(3, 5, 2), byte(1, 0, false)),
        Err(StructureError::Air)
    );
    assert_eq!(
        w.set_structure(IVec3::new(3, 5, 2), StructureByte::NONE),
        Ok(())
    );
    assert_eq!(
        w.set_structure(IVec3::new(3, -5, 900), byte(1, 0, false)),
        Err(StructureError::Unloaded)
    );
    assert!(w.structure_layer.is_empty());
    assert_eq!(w.edited.live_count(), 0);

    w.set_structure(v, byte(4, 2, false)).unwrap();
    assert_eq!(w.structure(v), byte(4, 2, false));
    assert_eq!(w.get_voxel(0, v), STONE, "the voxel itself is unchanged");
    assert!(
        w.edited.is_live(0, v >> 6i32),
        "the byte travels as an edit"
    );
    // Setting the last byte back to zero frees the page.
    w.set_structure(v, StructureByte::NONE).unwrap();
    assert!(w.structure_layer.is_empty());
}

#[test]
fn air_drops_bytes_and_empty_pages_are_freed() {
    let mut w = world();
    let (a, b) = (IVec3::new(1, -1, 1), IVec3::new(2, -1, 1));
    w.set_structure(a, byte(1, 1, false)).unwrap();
    w.set_structure(b, byte(2, 1, false)).unwrap();
    // A voxel set to air drops its byte; its neighbour keeps its own.
    w.set_voxel(0, a, 0).unwrap();
    assert_eq!(w.structure(a), StructureByte::NONE);
    assert_eq!(w.structure(b), byte(2, 1, false));
    // Refilling the voxel does not bring the byte back.
    w.set_voxel(0, a, STONE).unwrap();
    assert_eq!(w.structure(a), StructureByte::NONE);
    // The last byte gone: the page is freed.
    w.set_voxel(0, b, 0).unwrap();
    assert_eq!(w.structure_layer.len(), 0);

    // Carving a whole storage brick to air drops its page.
    let c = IVec3::new(16, -8, 16);
    w.set_structure(c, byte(3, 0, true)).unwrap();
    w.apply_edit(&boxed(IVec3::new(16, -8, 16), IVec3::new(24, 0, 24), 0))
        .unwrap();
    assert!(w.structure_layer.page(c >> 3i32).is_none());
}

#[test]
fn a_brick_collapsing_to_uniform_keeps_its_page() {
    let mut w = world();
    let v = IVec3::new(9, -3, 9);
    w.set_structure(v, byte(5, 3, true)).unwrap();
    // Mixed, then uniform again: the bytes do not depend on the storage.
    w.set_voxel(0, v + IVec3::X, DIRT).unwrap();
    assert!(matches!(
        w.brick_ref(0, IVec3::new(0, -1, 0), brick_index_v(UVec3::new(1, 7, 1)))
            .kind(),
        crate::BrickRefKind::Pool(_)
    ));
    w.set_voxel(0, v + IVec3::X, STONE).unwrap();
    assert!(matches!(
        w.brick_ref(0, IVec3::new(0, -1, 0), brick_index_v(UVec3::new(1, 7, 1)))
            .kind(),
        crate::BrickRefKind::Uniform(STONE)
    ));
    assert_eq!(w.structure(v), byte(5, 3, true));
    // A piece voxel a direct write fills with another material becomes
    // residue (colour and grain belonged to the stone piece).
    w.apply_edit(&boxed(IVec3::new(8, -8, 8), IVec3::new(16, 0, 16), DIRT))
        .unwrap();
    assert_eq!(w.structure(v), StructureByte::RESIDUE_BYTE);
}

#[test]
fn edit_commands_build_what_they_place_and_removing_clears() {
    let mut w = world();
    // Half in stone, half in air: only the air voxels change.
    let place = boxed(IVec3::new(0, -4, 0), IVec3::new(12, 4, 12), STONE);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&place)))
        .unwrap();
    for v in voxels_in_edit(&place) {
        let built = v.y >= 0;
        assert_eq!(w.structure(v).is_built(), built, "{v}");
        if built {
            assert_eq!(w.structure(v).0, StructureByte::BUILT);
        }
    }
    // A place leaves the stone (and its byte) as it is; a replace with
    // another material sets exactly BUILT.
    let v = IVec3::new(20, -2, 20);
    w.set_structure(v, byte(6, 2, false)).unwrap();
    let paint = boxed(v, v + 1, DIRT);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&paint)))
        .unwrap();
    assert_eq!(w.get_voxel(0, v), STONE);
    assert_eq!(w.structure(v), byte(6, 2, false));
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&paint).replacing()))
        .unwrap();
    assert_eq!(w.structure(v).0, StructureByte::BUILT);
    // A direct (non-command) edit does not build.
    w.apply_edit(&boxed(IVec3::new(30, 0, 30), IVec3::new(32, 2, 32), DIRT))
        .unwrap();
    assert_eq!(w.structure(IVec3::new(30, 0, 30)), StructureByte::NONE);
    // Removing clears the bytes.
    let carve = boxed(IVec3::new(0, 0, 0), IVec3::new(12, 4, 12), 0);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&carve)))
        .unwrap();
    assert!(bytes(&w).iter().all(|(p, _)| *p == v));
}

#[test]
fn undo_and_redo_restore_pages_exactly() {
    let mut w = world();
    let mut h = EditHistory::default();
    // Natural bytes from before the history: grain on stone.
    let grain = [IVec3::new(4, -1, 4), IVec3::new(5, -2, 4)];
    for (i, &g) in grain.iter().enumerate() {
        w.set_structure(g, byte(i as u8 + 1, 0, false)).unwrap();
    }
    let before = bytes(&w);

    // Carve through the grained voxels and build a wall in one stroke.
    h.begin_stroke();
    h.apply(&mut w, &boxed(IVec3::new(2, -3, 2), IVec3::new(8, 0, 8), 0))
        .unwrap();
    h.apply(
        &mut w,
        &boxed(IVec3::new(0, 0, 0), IVec3::new(10, 6, 2), DIRT),
    )
    .unwrap();
    h.end_stroke();
    let after = bytes(&w);
    assert!(grain.iter().all(|&g| w.structure(g) == StructureByte::NONE));
    assert!(after.iter().all(|&(_, b)| b == StructureByte::BUILT));
    assert!(!after.is_empty());
    let hash1 = w.state_hash();

    // (Undone chunks stay edited, so the hash is compared undo to undo.)
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(bytes(&w), before, "undo brings the grain back");
    let hash0 = w.state_hash();
    assert_ne!(hash0, hash1);
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(bytes(&w), after);
    assert_eq!(w.state_hash(), hash1);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(bytes(&w), before);
    assert_eq!(w.state_hash(), hash0);
}

#[test]
fn bytes_follow_their_chunk_out_of_the_window_and_back() {
    let mut w = world();
    let v = IVec3::new(-40, -10, 7);
    let u = IVec3::new(50, -1, -60);
    w.set_structure(v, byte(7, 5, true)).unwrap();
    w.set_structure(u, byte(1, 0, false)).unwrap();
    let all = bytes(&w);
    let hash = w.state_hash();

    // Recentring moves the chunks into the edited store with their pages.
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(40, 0, 40), &mut d).unwrap();
    assert!(w.structure_layer.is_empty());
    let stored = w.edited.stored_chunk(0, v >> 6i32).unwrap();
    assert_eq!(stored.structure().len(), 1);
    assert_eq!(w.state_hash(), hash, "stored or live hashes the same");
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    stream(&mut w);
    assert_eq!(bytes(&w), all);
    assert_eq!(w.state_hash(), hash);

    // Evicting one chunk stashes it too.
    w.evict_chunk(0, u >> 6i32);
    assert_eq!(w.structure(u), StructureByte::NONE);
    stream(&mut w);
    assert_eq!(bytes(&w), all);
}

#[test]
fn an_empty_layer_adds_nothing_to_the_state_hash() {
    let mut w = world();
    w.set_voxel(0, IVec3::new(1, 1, 1), DIRT).unwrap();
    let chunks = w.edited_level0_chunks();
    let mut h = StableHasher::new();
    w.hash_structure(&mut h, &chunks);
    assert_eq!(h.finish(), StableHasher::new().finish());
    let hash = w.state_hash();
    w.set_structure(IVec3::new(1, 1, 1), byte(0, 1, false))
        .unwrap();
    assert_ne!(w.state_hash(), hash);
}

fn meta() -> SaveMeta {
    SaveMeta {
        seed: 3,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

fn save_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("lithium-structure-{name}-{}", std::process::id()))
}

#[test]
fn bytes_round_trip_through_saves() {
    let dir = save_dir("save");
    let path = dir.join("w.lith");
    let mut w = world();
    let place = boxed(IVec3::new(-3, 0, -3), IVec3::new(5, 3, 5), DIRT);
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&place)))
        .unwrap();
    w.set_structure(IVec3::new(-100, -9, 3), byte(9, 4, false))
        .unwrap();
    // One chunk is stored, not live, when saving.
    w.evict_chunk(0, IVec3::new(-2, -1, 0));
    let all = {
        let mut x = w.clone();
        stream(&mut x);
        bytes(&x)
    };
    w.save(&path, &meta()).unwrap();

    let (mut w2, _, _) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    stream(&mut w2);
    assert_eq!(bytes(&w2), all);
    stream(&mut w);
    assert_eq!(w2.state_hash(), w.state_hash());
    std::fs::remove_dir_all(&dir).ok();
}
