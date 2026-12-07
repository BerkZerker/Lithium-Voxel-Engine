//! Coarse chunks derived from level 0: a derived chunk equals the one
//! live propagation built with everything loaded, wherever the level 0
//! chunks are and in whatever order chunks load, and a crater shows at
//! level 3 from 400 m after everything under it left.

use std::sync::{Arc, OnceLock};

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::*;
use crate::brick::Brick;
use crate::config::{LevelConfig, WorldConfig};
use crate::consts::{CHUNK_BRICK_COUNT, brick_coord, brick_index_v};
use crate::lod::{downsample_contents, octant};
use crate::refs::BrickRef;
use crate::state_hash::packed_hash;
use crate::testutil::mat::{DIRT, GRASS, STONE, WATER};
use crate::{Edit, RecenterDelta};

/// Ground height in level 0 voxels at level 0 column `x0`: steps of one
/// voxel every metre.
pub(crate) fn height(x0: i32) -> i32 {
    20 + (x0 >> 4).rem_euclid(3)
}

/// Whether material `m` flows in the test palette.
fn flows(m: u8) -> bool {
    static FLOWS: OnceLock<Vec<bool>> = OnceLock::new();
    FLOWS.get_or_init(|| {
        let p = crate::testutil::palette();
        (0..=u8::MAX).map(|m| p.flows(m)).collect()
    })[m as usize]
}

/// The generator at levels 0 and 2 and up: stone under a top layer,
/// which is dirt at level 0 and a dirt and grass checker at coarser
/// levels, so a brick downsampled from level 1 differs from the
/// generator's level 2 brick (the grass-blade seam). Level 1 is the
/// downsample of level 0 ([`Layered`]), so an edit can leave a level 1
/// brick as generated, where live propagation stops.
fn material(lod: u8, v: IVec3) -> u8 {
    let s = 1 << lod;
    let h = height(v.x * s);
    if v.y * s >= h {
        0
    } else if (v.y + 1) * s < h {
        STONE
    } else if lod > 0 && (v.x + v.z).rem_euclid(2) == 0 {
        GRASS
    } else {
        DIRT
    }
}

/// [`material`] as the world's chunk base, brick by brick.
pub(crate) struct Layered;

impl ChunkBase for Layered {
    fn base_chunk(&self, lod: u8, coord: IVec3, out: &mut PackedChunk) {
        out.clear();
        if lod == 1 {
            let kids: Vec<PackedChunk> = (0..8)
                .map(|o| {
                    let mut p = PackedChunk::empty();
                    self.base_chunk(0, coord * 2 + octant(o).as_ivec3(), &mut p);
                    p
                })
                .collect();
            for i in 0..CHUNK_BRICK_COUNT {
                let local = brick_coord(i);
                let o = local / 4;
                let child = &kids[(o.x + o.y * 2 + o.z * 4) as usize];
                let first = (local % 4) * 2;
                let refs: [Content<'_>; 8] = std::array::from_fn(|s| {
                    Content::of_packed(child, brick_index_v(first + octant(s as u32)))
                });
                let mut b = Brick::EMPTY;
                downsample_contents(&refs, &flows, &mut b);
                delta::put_brick(out, i, &b, false);
            }
            return;
        }
        let s = 1 << lod;
        for i in 0..CHUNK_BRICK_COUNT {
            let b0 = coord * 64 + brick_coord(i).as_ivec3() * 8;
            if b0.y * s >= 23 {
                continue;
            }
            if (b0.y + 9) * s <= 20 {
                out.data.set_brick(i, BrickRef::uniform(STONE));
                continue;
            }
            let mut b = Brick::EMPTY;
            for z in 0..8 {
                for y in 0..8 {
                    for x in 0..8 {
                        let m = material(lod, b0 + IVec3::new(x as i32, y as i32, z as i32));
                        if m != 0 {
                            b.set(x, y, z, m);
                        }
                    }
                }
            }
            delta::put_brick(out, i, &b, false);
        }
    }
}

pub(crate) fn world(levels: Vec<UVec3>) -> World {
    let levels = levels
        .into_iter()
        .map(|dims| LevelConfig {
            dims,
            max_trace_distance: f32::INFINITY,
        })
        .collect();
    let mut w = crate::testutil::world(WorldConfig::from_levels(levels));
    w.set_chunk_base(Arc::new(Layered));
    w
}

/// Fill every unloaded slot as the streamer does, coarse chunks in
/// `order` per level (forwards or backwards).
pub(crate) fn stream(w: &mut World, backwards: bool) {
    for li in 0..w.levels.len() {
        let mut coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        if backwards {
            coords.reverse();
        }
        for c in coords {
            if w.chunk_ref(li, c) != ChunkRef::UNLOADED {
                continue;
            }
            if li > 0 {
                assert!(w.derive_coarse_now(li, c).unwrap());
            } else if w.restore_stored(0, c).is_none() {
                let mut p = PackedChunk::empty();
                Layered.base_chunk(0, c, &mut p);
                w.insert_packed(0, c, &p).unwrap();
            }
        }
    }
}

/// Content hashes of every chunk of every coarse level.
pub(crate) fn coarse_hashes(w: &World) -> Vec<(usize, IVec3, Option<u64>)> {
    (1..w.levels.len())
        .flat_map(|li| {
            w.levels[li]
                .window_coords()
                .map(move |c| (li, c, w.chunk_hash(li, c)))
        })
        .collect()
}

/// Coarse chunk `(li, c)` derived off the world from its current state.
pub(crate) fn derived_hash(w: &World, li: usize, c: IVec3) -> (u64, bool) {
    let mut out = PackedChunk::empty();
    Layered.base_chunk(li as u8, c, &mut out);
    let derived = match w.coarse_derive(li, c) {
        Some(d) => d.derive(
            &mut |lod, cc, o| Layered.base_chunk(lod, cc, o),
            &mut Vec::new(),
            &mut out,
        ),
        None => [0; 8],
    };
    (packed_hash(&out), derived != [0; 8])
}

fn edits() -> Vec<Edit> {
    vec![
        Edit::Sphere {
            center: DVec3::new(0.7, 1.3, -1.1),
            radius: 2.0,
            material: 0,
        },
        Edit::Cylinder {
            center: DVec3::new(-3.0, 1.6, 2.5),
            axis: Vec3::Y,
            radius: 1.2,
            half_height: 1.0,
            material: DIRT,
        },
        Edit::Box {
            min: DVec3::new(2.0, 0.9, 2.0),
            max: DVec3::new(5.3, 1.6, 7.9),
            material: WATER,
        },
        // A single voxel: its level 1 brick downsamples to what it was,
        // so live propagation stops there.
        Edit::Box {
            min: DVec3::new(-6.0, 1.19, -6.0),
            max: DVec3::new(-5.95, 1.24, -5.95),
            material: 0,
        },
    ]
}

/// Three levels of 4^3 chunks around the origin, streamed, edited with
/// live propagation (everything loaded).
fn edited_world() -> World {
    let mut w = world(vec![UVec3::splat(4); 3]);
    stream(&mut w, false);
    for e in &edits() {
        w.apply_edit_propagated(e).unwrap().unwrap();
    }
    w
}

#[test]
fn a_derived_coarse_chunk_equals_live_propagation() {
    let w = edited_world();
    let mut derived = 0;
    for (li, c, live) in coarse_hashes(&w) {
        let (hash, any) = derived_hash(&w, li, c);
        assert_eq!(Some(hash), live, "L{li} {c}");
        derived += any as usize;
    }
    assert!(
        derived >= 4,
        "the edits reach the coarse levels ({derived})"
    );
    // The seam is real: a whole downsample differs from the generator.
    let mut whole = w.clone();
    whole
        .propagate_edit(crate::edit::ChunkRange {
            min: IVec3::splat(-2),
            max: IVec3::splat(1),
        })
        .unwrap();
    assert_ne!(coarse_hashes(&whole), coarse_hashes(&w));
}

#[test]
fn derivation_is_independent_of_residency_and_stream_order() {
    let mut w = edited_world();
    let live = coarse_hashes(&w);
    // Level 0 stored as deltas: the same derivations.
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(40, 0, 0), &mut d).unwrap();
    assert!(w.edited.stored_count() > 0);
    for &(li, c, h) in &live {
        assert_eq!(Some(derived_hash(&w, li, c).0), h, "stored: L{li} {c}");
    }
    // Every coarse chunk dropped and streamed again, forwards and
    // backwards, with level 0 still away or back: the same chunks.
    for (backwards, level0_back) in [(false, false), (true, false), (true, true), (false, true)] {
        let mut v = w.clone();
        for li in 1..v.levels.len() {
            v.recenter_level(li, IVec3::new(40, 0, 0), &mut d).unwrap();
            v.recenter_level(li, IVec3::ZERO, &mut d).unwrap();
        }
        assert!(
            v.edited.live().all(|(l, _)| l == 0),
            "coarse chunks dropped"
        );
        if level0_back {
            v.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
        }
        stream(&mut v, backwards);
        assert_eq!(
            coarse_hashes(&v),
            live,
            "backwards {backwards}, level 0 back {level0_back}"
        );
    }
}

#[test]
fn a_crater_stays_visible_from_400_m() {
    // Levels 0-2 small; level 3 (32 m chunks) 28 chunks wide in x, so its
    // window reaches the origin from a camera 400 m away along x.
    let mut w = world(vec![
        UVec3::splat(4),
        UVec3::splat(4),
        UVec3::splat(4),
        UVec3::new(28, 4, 3),
    ]);
    stream(&mut w, false);
    let crater = DVec3::new(1.0, 1.3, 1.0);
    w.apply_edit_propagated(&Edit::Sphere {
        center: crater,
        radius: 2.5,
        material: 0,
    })
    .unwrap()
    .unwrap();
    let centre = IVec3::new(2, 1, 2);
    assert_eq!(w.get_voxel(3, centre), 0, "level 3 shows the crater");
    assert_eq!(material(3, centre), STONE);
    let level3: Vec<_> = coarse_hashes(&w).into_iter().filter(|k| k.0 == 3).collect();

    // Far away: every level leaves the crater; then 400 m away along x,
    // where only level 3 holds it.
    let mut d = RecenterDelta::default();
    let at = |w: &mut World, x_m: i32, d: &mut RecenterDelta| {
        for li in 0..w.levels.len() {
            let chunk_m = 4 << li;
            w.recenter_level(li, IVec3::new(x_m / chunk_m, 0, 0), d)
                .unwrap();
        }
    };
    at(&mut w, 4000, &mut d);
    assert!(w.edited.live_count() == 0 && w.edited.stored_count() > 0);
    at(&mut w, 400, &mut d);
    assert!(!w.levels[2].contains(IVec3::ZERO) && w.levels[3].contains(IVec3::ZERO));
    stream(&mut w, true);
    assert_eq!(w.get_voxel(3, centre), 0, "the crater from 400 m");
    let back: Vec<_> = coarse_hashes(&w).into_iter().filter(|k| k.0 == 3).collect();
    let same = |a: &(usize, IVec3, Option<u64>)| level3.iter().find(|b| b.1 == a.1).map(|b| b.2);
    for k in &back {
        if let Some(h) = same(k) {
            assert_eq!(k.2, h, "L3 {}", k.1);
        }
    }
}

/// Every loaded coarse chunk equals its derivation from the world's
/// current state.
fn assert_all_derived(w: &World, what: &str) {
    for (li, c, h) in coarse_hashes(w) {
        assert_eq!(Some(derived_hash(w, li, c).0), h, "{what}: L{li} {c}");
    }
}

#[test]
fn coarsest_first_streaming_skips_only_rebuilds_that_write_nothing() {
    // As on a flight back: level 0 away, the coarse chunks dropped and
    // streamed again coarsest first, so the chunk above is loaded when
    // each chunk under it inserts. Its rebuild would write nothing and is
    // skipped; the chunks are the same.
    let mut w = edited_world();
    let live = coarse_hashes(&w);
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(40, 0, 0), &mut d).unwrap();
    for li in 1..w.levels.len() {
        w.recenter_level(li, IVec3::new(40, 0, 0), &mut d).unwrap();
        w.recenter_level(li, IVec3::ZERO, &mut d).unwrap();
    }
    for li in (1..w.levels.len()).rev() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            assert!(w.derive_coarse_now(li, c).unwrap());
        }
    }
    assert_eq!(coarse_hashes(&w), live);
    let skipped = w.derived_rebuilds_skipped();
    assert!(skipped > 0, "level 1 chunks under edits skip the rebuild");

    // An edit while a level 1 chunk is away (dropped, back in its window
    // but not loaded yet) and the level 2 chunk above it loaded: neither
    // shows it (the level 2 chunk's derivation is out of date), and the
    // level 1 chunk loading brings it up to level 2. (With level 1
    // outside its window, level 2 is patched from scratch at once,.)
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    stream(&mut w, false);
    w.recenter_level(1, IVec3::new(40, 0, 0), &mut d).unwrap();
    w.recenter_level(1, IVec3::ZERO, &mut d).unwrap();
    w.apply_edit_propagated(&Edit::Sphere {
        center: DVec3::new(-5.0, 1.0, 5.0),
        radius: 1.5,
        material: 0,
    })
    .unwrap()
    .unwrap();
    // Level 0 voxel (-80, 16, 80): level 0 chunk (-2, 0, 1), level 2 (-1, 0, 0).
    let above = IVec3::new(-1, 0, 0);
    assert_ne!(
        Some(derived_hash(&w, 2, above).0),
        w.chunk_hash(2, above),
        "level 2 misses the edit"
    );
    w.recenter_level(1, IVec3::ZERO, &mut d).unwrap();
    stream(&mut w, false);
    assert_all_derived(&w, "after the edit");
}

/// The main thread's part of streaming coarse chunks over edits back in:
/// the snapshot at submit, the fingerprint check and the insert (with its
/// upward rebuild), coarsest level first as on a flight back. The
/// derivation itself (a worker's) is left out. Prints ms per level.
/// `cargo test --release -p lithium-core main_thread_derive_ms -- --ignored --nocapture`.
#[test]
#[ignore = "timing benchmark: run in release mode with --ignored --nocapture"]
fn main_thread_derive_ms() {
    let mut w = world(vec![UVec3::splat(8); 4]);
    stream(&mut w, false);
    for x in -3..=3 {
        for z in -3..=3 {
            w.apply_edit_propagated(&Edit::Sphere {
                center: DVec3::new(x as f64 * 4.0 + 0.3, 1.3, z as f64 * 4.0 - 0.6),
                radius: 2.0,
                material: 0,
            })
            .unwrap()
            .unwrap();
        }
    }
    let mut d = RecenterDelta::default();
    w.recenter_level(0, IVec3::new(400, 0, 0), &mut d).unwrap();
    for li in 1..w.levels.len() {
        w.recenter_level(li, IVec3::new(400, 0, 0), &mut d).unwrap();
        w.recenter_level(li, IVec3::ZERO, &mut d).unwrap();
    }
    let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1e3;
    let mut scratch = Vec::new();
    for li in (1..w.levels.len()).rev() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        let (mut n, mut snap, mut check, mut insert) = (0, 0.0, 0.0, 0.0);
        for c in coords {
            let t = std::time::Instant::now();
            let Some(job) = w.coarse_derive(li, c) else {
                continue;
            };
            snap += ms(t);
            let mut out = PackedChunk::empty();
            Layered.base_chunk(li as u8, c, &mut out);
            let derived = job.derive(
                &mut |lod, cc, o| Layered.base_chunk(lod, cc, o),
                &mut scratch,
                &mut out,
            );
            let t = std::time::Instant::now();
            assert_eq!(w.coarse_fingerprint(li, c), job.fingerprint());
            check += ms(t);
            let t = std::time::Instant::now();
            w.insert_derived(li, c, &out, derived, job.fingerprint())
                .unwrap();
            insert += ms(t);
            n += 1;
        }
        println!(
            "level {li}: {n} derived chunks, main thread ms: snapshot {snap:.3}, fingerprint check {check:.3}, insert {insert:.3}"
        );
    }
    println!("upward rebuilds skipped: {}", w.derived_rebuilds_skipped());
}
