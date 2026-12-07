//! Level 0 deltas: whatever changed a chunk (fire, the water's write-back),
//! stashing it as its delta and restoring it onto the generator's chunk
//! gives the same bytes, and the state hash is the same live and stored, on
//! one thread or four.

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::*;
use lithium_core::{
    Anchor, ChunkBase, ChunkDelta, ChunkRef, CommandKind, DeltaBase, Edit, FixedEdit, PackedChunk,
    RecenterDelta, World,
};
use lithium_gen::ChunkBuilder;
use lithium_sim::SimConfig;

use common::*;

/// The generator of a painted test world: `f(global voxel)`.
struct Painted(fn(IVec3) -> u8);

impl ChunkBase for Painted {
    fn base_chunk(&self, lod: u8, c: IVec3, out: &mut PackedChunk) {
        assert_eq!(lod, 0, "painted worlds have one level");
        let mut b = ChunkBuilder::new();
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let m = (self.0)(c * 64 + IVec3::new(x, y, z));
                    if m != 0 {
                        b.set(x as u32, y as u32, z as u32, m);
                    }
                }
            }
        }
        b.pack_into(out);
    }
}

/// A painted world of `dims` chunks with `f` as its chunk base.
fn painted(dims: UVec3, f: fn(IVec3) -> u8) -> World {
    let mut w = empty_world(dims);
    paint(&mut w, f);
    w.set_chunk_base(Arc::new(Painted(f)));
    w
}

/// Stone below y 21, dirt to y 31, air above.
fn ground(v: IVec3) -> u8 {
    match v.y {
        y if y > 31 => AIR,
        y if y > 20 => DIRT,
        _ => STONE,
    }
}

fn place(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    let e = Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: hi.as_dvec3() / 16.0,
        material: m,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
        .unwrap();
}

/// Every edited level 0 chunk's content, in key order.
fn snapshot(w: &World) -> Vec<(IVec3, PackedChunk)> {
    w.edited_level0_chunks()
        .into_iter()
        .map(|c| (c, w.pack_chunk(0, c).expect("loaded")))
        .collect()
}

/// Stash every edited chunk (window moved away), check the hashes, and
/// bring them back onto the generator's chunks: the same bytes, records
/// and structure, and the same hashes. Returns the state hash.
fn round_trip(w: &mut World, f: fn(IVec3) -> u8, what: &str) -> u64 {
    let before = snapshot(w);
    assert!(!before.is_empty(), "{what}: something was edited");
    let records: Vec<_> = before
        .iter()
        .map(|(c, _)| w.edited.sim_record(*c).cloned())
        .collect();
    let hash = w.state_hash();
    let centre = w.levels[0].origin + w.levels[0].dims.as_ivec3() / 2;
    let mut d = RecenterDelta::default();
    w.recenter_level(0, centre + IVec3::new(100, 0, 0), &mut d)
        .unwrap();
    assert_eq!(w.edited.live_count(), 0);
    let mut delta_bytes = 0;
    for (c, p) in &before {
        let s = w.edited.stored_chunk(0, *c).expect("stored");
        assert_eq!(
            s.delta().map(ChunkDelta::base),
            Some(DeltaBase::Generated),
            "{what}: {c}"
        );
        assert_eq!(
            w.chunk_hash(0, *c),
            Some(lithium_core::state_hash::packed_hash(p))
        );
        delta_bytes += s.bytes();
    }
    let whole: usize = before
        .iter()
        .map(|(_, p)| lithium_core::edited::whole_chunk_bytes(p))
        .sum();
    eprintln!(
        "{what}: {} chunks, whole {whole} B, deltas {delta_bytes} B",
        before.len()
    );
    assert_eq!(w.state_hash(), hash, "{what}: stored hashes as live");
    w.recenter_level(0, centre, &mut d).unwrap();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    let base = Painted(f);
    for c in coords {
        if w.chunk_ref(0, c) != ChunkRef::UNLOADED {
            continue;
        }
        if let Some(r) = w.restore_stored(0, c) {
            r.unwrap();
            continue;
        }
        let mut p = PackedChunk::empty();
        base.base_chunk(0, c, &mut p);
        w.insert_packed(0, c, &p).unwrap();
    }
    assert_eq!(snapshot(w), before, "{what}: the same bytes");
    let after: Vec<_> = before
        .iter()
        .map(|(c, _)| w.edited.sim_record(*c).cloned())
        .collect();
    assert_eq!(after, records, "{what}: the same records");
    assert_eq!(w.state_hash(), hash, "{what}: restored hashes as live");
    hash
}

/// Embers and placed water on dirt, simulated on `threads` workers;
/// returns the state hash after the round trip.
fn fire_and_water(threads: usize) -> u64 {
    let mut w = painted(UVec3::new(6, 3, 6), ground);
    let mut s = sim(&mut w, SimConfig::default(), threads);
    s.set_anchors(&[Anchor::new(DVec3::new(2.0, 2.0, 2.0), 12.0)]);
    for x in [3, 9, 15] {
        place(
            &mut w,
            IVec3::new(x, 32, 3),
            IVec3::new(x + 1, 33, 4),
            EMBER,
        );
    }
    place(
        &mut w,
        IVec3::new(30, 40, 30),
        IVec3::new(38, 48, 38),
        WATER,
    );
    run(&mut w, &mut s, 120);
    s.settle_water(&mut w);
    round_trip(&mut w, ground, "fire and water")
}

#[test]
fn fire_and_water_write_back_round_trip_on_one_and_four_threads() {
    assert_eq!(fire_and_water(1), fire_and_water(4));
}
