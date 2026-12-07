//! Delta saves: every delta form round trips through a file, the bytes do
//! not depend on where a chunk is or what it went through, and the state
//! hash is the same before the save and after the load.

use std::path::{Path, PathBuf};

use glam::{DVec3, IVec3};

use super::tests_delta::{away, edit, fill, snapshot, world};
use super::*;
use crate::consts::BRICK_VOXELS;
use crate::testutil::mat::{DIRT, SAND, STONE};

/// The chunk [`paint`] writes into: all stone at its bottom bricks.
const FORMS: IVec3 = IVec3::new(0, -1, 0);

/// Write brick `index` of chunk [`FORMS`] (`x` along x at the bottom)
/// voxel by voxel through the store funnel.
fn brick(w: &mut World, x: i32, f: impl Fn(usize) -> u8) {
    let origin = FORMS * 64 + IVec3::new(x * 8, 0, 0);
    for v in 0..BRICK_VOXELS {
        let p = origin + crate::consts::brick_coord(v).as_ivec3();
        w.set_voxel(0, p, f(v)).unwrap();
    }
}

/// One brick of each delta form against the generator's all-stone
/// bricks: emptied, made uniform dirt, 11 voxels changed (sparse), all
/// but 11 changed (full).
fn paint(w: &mut World) {
    brick(w, 0, |_| 0);
    brick(w, 1, |_| DIRT);
    brick(w, 2, |v| if v % 50 == 0 { DIRT } else { STONE });
    brick(w, 3, |v| if v % 50 == 0 { STONE } else { DIRT });
}

pub(crate) fn path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lithium-save-{name}-{}.lith", std::process::id()))
}

pub(crate) fn save(w: &World, p: &Path) -> Vec<u8> {
    let meta = crate::SaveMeta {
        seed: 0,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(p, &meta).unwrap();
    std::fs::read(p).unwrap()
}

fn forms(d: &ChunkDelta) -> String {
    d.bricks()
        .iter()
        .map(|b| match b {
            DeltaBrick::Empty => 'e',
            DeltaBrick::Uniform(_) => 'u',
            DeltaBrick::Sparse(_) => 's',
            DeltaBrick::Full(_) => 'f',
        })
        .collect()
}

#[test]
fn every_delta_form_round_trips_through_a_save() {
    for based in [true, false] {
        let mut w = world(based);
        edit(&mut w);
        paint(&mut w);
        let before = snapshot(&w);
        let hash = w.state_hash();
        let p = path(&format!("forms-{based}"));
        let live = save(&w, &p);
        away(&mut w);
        let d = w.edited.stored_chunk(0, FORMS).and_then(StoredChunk::delta);
        let d = d.expect("the painted chunk is stored");
        let base = if based {
            DeltaBase::Generated
        } else {
            DeltaBase::Air
        };
        assert_eq!(d.base(), base);
        if based {
            assert_eq!(&forms(d)[..4], "eusf");
        }
        assert_eq!(w.state_hash(), hash);
        // Live or stored, the same bytes.
        assert!(save(&w, &p) == live, "based {based}");

        let mut w2 = world(based);
        w2.load_edits(&p).unwrap();
        std::fs::remove_file(&p).ok();
        // The deltas come back as they were stored, hashes and all.
        assert_eq!(w2.edited.stored_count(), w.edited.stored_count());
        for ((_, c), s) in w.edited.stored() {
            assert_eq!(w2.edited.stored_chunk(0, c), Some(s), "{c}");
        }
        assert_eq!(w2.state_hash(), hash);
        fill(&mut w2);
        assert_eq!(snapshot(&w2), before);
        assert_eq!(w2.state_hash(), hash);
    }
}

/// A chunk whose bricks' bases are not known (installed whole) writes the
/// same bytes as the same chunk with known bases: the save encodes it
/// against the generator's chunk.
#[test]
fn unknown_bases_save_as_known_ones() {
    let mut w = world(true);
    edit(&mut w);
    paint(&mut w);
    let p = path("unknown");
    let known = save(&w, &p);
    let chunk = w.pack_chunk(0, FORMS).unwrap();
    w.put_chunk(0, FORMS, chunk).unwrap();
    assert_eq!(w.touched_mask(FORMS), Some([u64::MAX; 8]));
    assert!(save(&w, &p) == known);
    // Stored with unknown bases too.
    away(&mut w);
    let d = w.edited.stored_chunk(0, FORMS).and_then(StoredChunk::delta);
    assert!(!d.unwrap().is_exact());
    assert!(save(&w, &p) == known);
    std::fs::remove_file(&p).ok();
}

/// A save loaded with renumbered materials (the pack's table moved dirt
/// and sand): its deltas against the generator get their hashes from the
/// generator's chunks, so a stored chunk hashes as it does once
/// restored.
#[test]
fn renumbered_materials_rehash_on_the_generator() {
    let mut w = world(true);
    edit(&mut w);
    paint(&mut w);
    away(&mut w);
    let p = path("renumbered");
    let mut bytes = save(&w, &p);
    // Swap the ids of dirt and sand in the file's material table.
    let entry = |id: u8| {
        let name = w.materials.name(id).unwrap().as_bytes();
        let mut e = vec![id];
        e.extend_from_slice(&(name.len() as u16).to_le_bytes());
        e.extend_from_slice(name);
        e
    };
    for (from, to) in [(DIRT, SAND), (SAND, DIRT)] {
        let e = entry(from);
        let at = bytes.windows(e.len()).position(|x| x == e).unwrap();
        bytes[at] = to;
    }
    std::fs::write(&p, &bytes).unwrap();
    let mut w2 = world(true);
    w2.load_edits(&p).unwrap();
    std::fs::remove_file(&p).ok();
    let stale = |w: &World| {
        w.edited
            .stored()
            .filter(|(_, s)| s.delta().is_some_and(ChunkDelta::hash_is_stale))
            .count()
    };
    assert!(stale(&w2) > 0);
    w2.resolve_stale_hashes();
    assert_eq!(stale(&w2), 0);
    let stored: Vec<(IVec3, u64)> = w2
        .edited
        .stored()
        .map(|((_, c), _)| (c, w2.chunk_hash(0, c).unwrap()))
        .collect();
    let hash = w2.state_hash();
    fill(&mut w2);
    for (c, h) in stored {
        assert_eq!(w2.chunk_hash(0, c), Some(h), "{c}");
    }
    assert_eq!(w2.state_hash(), hash);
    // The painted dirt is sand now.
    let at = FORMS * 64 + IVec3::new(8, 0, 0);
    assert_eq!(w2.get_voxel(0, at), SAND);
}
