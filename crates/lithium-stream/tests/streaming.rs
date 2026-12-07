//! Headless streaming tests with a cheap analytic generator.

use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3, UVec3};
use lithium_core::coords::voxel_size_m;
use lithium_core::testutil::mat::{DIRT, STONE};
use lithium_core::{ChunkKind, ChunkRef, LevelConfig, World, WorldConfig};
use lithium_gen::{ChunkBuilder, ChunkGenerator};
use lithium_stream::{Streamer, StreamerConfig, priority};

/// Stone below a stepped surface (0.75..1.5 m high, steps every metre in
/// x), dirt in the top voxel layer. Pure function of (lod, voxel).
struct Steps;

impl Steps {
    fn surface_m(x_m: f32) -> f32 {
        0.75 + (x_m.floor() as i32).rem_euclid(4) as f32 * 0.25
    }

    fn material(lod: u8, v: IVec3) -> u8 {
        let s = voxel_size_m(lod);
        let top = Self::surface_m((v.x as f32 + 0.5) * s);
        let y = (v.y as f32 + 0.5) * s;
        if y > top {
            0
        } else if y > top - s {
            DIRT
        } else {
            STONE
        }
    }
}

impl ChunkGenerator for Steps {
    fn generate(&self, lod: u8, coord: IVec3, out: &mut ChunkBuilder) -> ChunkKind {
        let size = 64.0 * voxel_size_m(lod);
        let (y0, y1) = (coord.y as f32 * size, (coord.y + 1) as f32 * size);
        if y0 > 1.6 {
            return ChunkKind::Empty;
        }
        if y1 < 0.5 {
            return ChunkKind::Uniform(STONE);
        }
        let base = coord * 64;
        for z in 0..64 {
            for y in 0..64 {
                for x in 0..64 {
                    let v = base + IVec3::new(x, y, z);
                    out.set(x as u32, y as u32, z as u32, Self::material(lod, v));
                }
            }
        }
        ChunkKind::Mixed
    }
}

fn world(brick_capacity: u32) -> World {
    let l = |d| LevelConfig {
        dims: UVec3::new(d, 4, d),
        max_trace_distance: f32::INFINITY,
    };
    let mut cfg = WorldConfig::from_levels(vec![l(6), l(6), l(4)]);
    cfg.brick_pool_capacity = brick_capacity;
    lithium_gen::testutil::test_world(cfg)
}

fn streamer(w: &World, config: StreamerConfig) -> Streamer {
    Streamer::new(Arc::new(Steps), w, config).expect("thread pool")
}

fn small_config() -> StreamerConfig {
    StreamerConfig {
        worker_threads: 3,
        max_in_flight: 16,
        ..Default::default()
    }
}

/// Every loaded voxel matches the generator, and the pools hold exactly
/// the bricks and chunks the tables reference (no leaks).
fn check_world(w: &World) {
    for (li, level) in w.levels.iter().enumerate() {
        for c in level.window_coords() {
            let r = level.chunk_ref(c);
            assert_ne!(r, ChunkRef::UNLOADED, "L{li} {c} unloaded");
            for i in (0..64 * 64 * 64).step_by(4099) {
                let v = c * 64 + IVec3::new(i % 64, (i / 64) % 64, i / 4096);
                assert_eq!(
                    w.get_voxel(li, v),
                    Steps::material(level.lod, v),
                    "L{li} voxel {v}"
                );
            }
        }
    }
    let (mut bricks, mut chunks) = (0, 0);
    for level in &w.levels {
        for r in &level.table {
            if let Some(ci) = r.index() {
                chunks += 1;
                bricks += w.chunks.get(ci).pool_bricks().count() as u32;
            }
        }
    }
    assert_eq!((w.bricks.used(), w.chunks.used()), (bricks, chunks));
}

/// Update until idle, as an app would frame by frame.
fn run_until_idle(s: &mut Streamer, w: &mut World, cam: DVec3) {
    let start = Instant::now();
    loop {
        let stats = *s.update(w, cam);
        assert!(stats.inserted_mixed_last_frame <= s.config().max_inserts_per_frame);
        if s.is_idle() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "stuck: {stats:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn streams_every_level_and_follows_the_camera() {
    let mut w = world(200_000);
    let mut s = streamer(&w, small_config());
    let cam = DVec3::new(3.0, 1.2, -2.0);
    assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
    let st = *s.stats();
    assert!(st.fully_loaded(), "{st:?}");
    assert_eq!(st.level_count, 3);
    assert!(st.generated_total >= 6 * 4 * 6 * 2 + 4 * 4 * 4);
    check_world(&w);

    // Fly 40 m in +x and 9 m in -z, a few metres per frame: windows move,
    // chunks are evicted and the new ones stream in.
    let mut evicted = 0;
    let mut p = cam;
    for _ in 0..20 {
        p += DVec3::new(2.0, 0.0, -0.45);
        evicted += s.update(&mut w, p).evicted_last_frame;
    }
    run_until_idle(&mut s, &mut w, p);
    assert!(evicted > 0);
    assert!(s.stats().fully_loaded());
    check_world(&w);
    assert_eq!(w.levels[0].origin.x, (p.x as f32 / 4.0).floor() as i32 - 3);
}

#[test]
fn a_window_move_evicts_before_anything_new_is_inserted() {
    let mut w = world(200_000);
    let mut s = streamer(&w, small_config());
    let cam = DVec3::new(2.0, 1.2, 2.0);
    assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
    let (bricks, chunks) = (w.bricks.used(), w.chunks.used());
    let old_min_x = w.levels[0].origin.x;

    // One level 0 chunk (4 m) in +x; x = 6 m stays in the same level 1
    // and level 2 chunks, so only level 0's window moves.
    let moved = cam + DVec3::new(4.0, 0.0, 0.0);
    let st = *s.update(&mut w, moved);
    let l0 = &w.levels[0];
    let slab = (l0.dims.y * l0.dims.z) as usize;
    assert_eq!(st.evicted_last_frame, slab);
    // The slab that left is freed in the same update, before any chunk of
    // the new slab exists: nothing was in flight, so nothing is inserted.
    assert_eq!(st.inserted_last_frame, 0);
    assert!(w.bricks.used() < bricks && w.chunks.used() < chunks);
    assert_eq!(l0.origin.x, old_min_x + 1);
    let new_x = l0.max_chunk().x - 1;
    for c in l0.window_coords().filter(|c| c.x == new_x) {
        assert_eq!(l0.chunk_ref(c), ChunkRef::UNLOADED, "{c}");
    }
    assert_eq!(st.queued + st.in_flight + st.ready, slab, "{st:?}");
    run_until_idle(&mut s, &mut w, moved);
    check_world(&w);
}

#[test]
fn mixed_inserts_respect_the_frame_budget() {
    let mut w = world(200_000);
    let mut s = streamer(
        &w,
        StreamerConfig {
            max_inserts_per_frame: 2,
            ..small_config()
        },
    );
    let mut hit_budget = false;
    let start = Instant::now();
    while !s.is_idle() || s.stats().generated_total == 0 {
        let st = *s.update(&mut w, DVec3::new(0.0, 1.0, 0.0));
        assert!(st.inserted_mixed_last_frame <= 2, "{st:?}");
        hit_budget |= st.insert_budget_hit;
        assert!(start.elapsed() < Duration::from_secs(30));
        // Give the workers time to finish more than two chunks between
        // frames until the budget has bitten once: on a loaded machine 1
        // ms was not enough and the test failed.
        let pause = if hit_budget { 1 } else { 10 };
        std::thread::sleep(Duration::from_millis(pause));
    }
    assert!(hit_budget, "workers should outpace a budget of 2");
    check_world(&w);
}

#[test]
fn a_full_pool_stops_streaming_and_never_leaks() {
    let mut w = world(300);
    let mut s = streamer(&w, small_config());
    let cam = DVec3::new(0.0, 1.0, 0.0);
    assert!(!s.drain(&mut w, cam, Duration::from_secs(5)));
    let st = *s.stats();
    assert!(st.pool_full_total > 0 && st.pool_full, "{st:?}");
    assert!(w.bricks.used() <= 300);
    // Whatever is loaded is correct; the rest stays UNLOADED.
    let unloaded: usize = w
        .levels
        .iter()
        .map(|l| l.table.iter().filter(|r| **r == ChunkRef::UNLOADED).count())
        .sum();
    assert!(unloaded > 0);
    // Keep updating: retries happen after the back-off, nothing panics.
    for _ in 0..50 {
        s.update(&mut w, cam);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(w.bricks.used() <= 300);
}

/// Voxels sampled around `center` at every level, for before/after checks.
fn sample_around(w: &World, center_m: glam::Vec3) -> Vec<u8> {
    let mut out = Vec::new();
    for (li, level) in w.levels.iter().enumerate() {
        let c = lithium_core::coords::world_to_voxel(center_m, level.lod);
        for z in -20..20 {
            for y in -20..20 {
                for x in -20..20 {
                    out.push(w.get_voxel(li, c + IVec3::new(x, y, z)));
                }
            }
        }
    }
    out
}

#[test]
fn edits_survive_eviction_and_save_load() {
    use glam::Vec3;
    use lithium_core::{Edit, SaveMeta};

    let mut w = world(200_000);
    let mut s = streamer(&w, small_config());
    let cam = DVec3::new(0.0, 1.2, 0.0);
    assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
    let crater = Vec3::new(1.0, 1.0, 1.0);
    w.apply_edit_propagated(&Edit::Sphere {
        center: crater.as_dvec3(),
        radius: 1.2,
        material: 0,
    })
    .unwrap()
    .unwrap();
    let edited = sample_around(&w, crater);
    assert!(w.edited.live_count() > 0);

    // Fly 60 m away (level 0 windows are 24 m wide): the edited level 0
    // chunks are evicted into the store; then come back.
    let far = cam + DVec3::new(60.0, 0.0, 0.0);
    assert!(s.drain(&mut w, far, Duration::from_secs(30)));
    assert!(w.edited.stored_count() > 0);
    assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
    assert!(s.stats().restored_total > 0);
    assert_eq!(sample_around(&w, crater), edited, "edit came back");

    // Save, load into a fresh world and stream: identical.
    let path = std::env::temp_dir().join(format!("lithium-stream-{}.lith", std::process::id()));
    let meta = SaveMeta {
        seed: 0,
        camera_position: cam,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();
    let (mut w2, _, _) = World::load(&path, w.config.clone(), w.materials.clone()).unwrap();
    let mut s2 = streamer(&w2, small_config());
    assert!(s2.drain(&mut w2, cam, Duration::from_secs(30)));
    assert_eq!(sample_around(&w2, crater), edited, "loaded edit");

    // Loading into the running world while it streams works too.
    w.reset();
    s.invalidate();
    s.update(&mut w, cam);
    w.load_edits(&path).unwrap();
    s.invalidate();
    assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
    assert_eq!(sample_around(&w, crater), edited, "reloaded edit");
    std::fs::remove_file(&path).ok();
}

/// Coarse chunks over edits are never stored, and the workers derive them
/// when they stream in again. What they hold equals what live propagation
/// built, whatever path the camera took and however many workers raced.
#[test]
fn derived_coarse_chunks_do_not_depend_on_stream_order() {
    use lithium_core::Edit;

    let hashes = |w: &World| -> Vec<Option<u64>> {
        w.levels
            .iter()
            .enumerate()
            .flat_map(|(li, l)| l.window_coords().map(move |c| w.chunk_hash(li, c)))
            .collect()
    };
    let cam = DVec3::new(0.0, 1.2, 0.0);
    let run = |threads: usize, path: &[DVec3]| {
        let mut w = world(200_000);
        let config = StreamerConfig {
            worker_threads: threads,
            ..small_config()
        };
        let mut s = streamer(&w, config);
        assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
        w.apply_edit_propagated(&Edit::Sphere {
            center: DVec3::new(1.0, 1.0, 1.0),
            radius: 1.6,
            material: 0,
        })
        .unwrap()
        .unwrap();
        let live = hashes(&w);
        for &p in path {
            assert!(s.drain(&mut w, p, Duration::from_secs(30)));
        }
        assert!(s.drain(&mut w, cam, Duration::from_secs(30)));
        (live, hashes(&w), s.stats().derived_total)
    };
    let (live, a, derived_a) = run(3, &[cam + DVec3::new(60.0, 0.0, 0.0)]);
    let (live_b, b, derived_b) = run(
        1,
        &[
            cam + DVec3::new(0.0, 0.0, -70.0),
            cam + DVec3::new(30.0, 0.0, 20.0),
        ],
    );
    assert!(derived_a > 0 && derived_b > 0, "{derived_a} {derived_b}");
    assert_eq!(live_b, live);
    assert_eq!(a, live, "away along x and back, 3 workers");
    assert_eq!(b, live, "another path, 1 worker");
}

/// Stone below y = 0, air above, but always claims `Mixed` (allowed: fast
/// paths are optional), so every chunk packs empty or uniform.
struct ClaimsMixed;

impl ChunkGenerator for ClaimsMixed {
    fn generate(&self, _lod: u8, coord: IVec3, out: &mut ChunkBuilder) -> ChunkKind {
        out.fill(if coord.y < 0 { STONE } else { 0 });
        ChunkKind::Mixed
    }
}

/// Run updates (inserting at most one mixed chunk per frame) until the
/// windows around `cam` are full; returns the mixed inserts counted.
fn stream_counting_mixed(s: &mut Streamer, w: &mut World, cam: DVec3) -> usize {
    let start = Instant::now();
    let mut mixed = 0;
    loop {
        let st = *s.update(w, cam);
        mixed += st.inserted_mixed_last_frame;
        if st.fully_loaded() && s.is_idle() {
            return mixed;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "streaming stalled"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Chunks are budgeted by what they pack to, not by the generator's
/// claim, so trivially packed chunks never use the mixed insert budget.
#[test]
fn chunks_are_budgeted_by_their_packed_kind() {
    let mut w = world(10_000);
    let config = StreamerConfig {
        max_inserts_per_frame: 1,
        ..small_config()
    };
    let mut s = Streamer::new(Arc::new(ClaimsMixed), &w, config).expect("workers");
    let mixed = stream_counting_mixed(&mut s, &mut w, DVec3::new(0.0, 1.0, 0.0));
    assert_eq!(mixed, 0);
    assert_eq!(w.bricks.used(), 0);
}

/// A stored edited chunk is budgeted by its own kind when it is restored
/// (an edited-to-air chunk is a trivial insert).
#[test]
fn restores_are_budgeted_by_the_stored_kind() {
    use lithium_core::PackedChunk;
    let mut w = world(10_000);
    let config = StreamerConfig {
        max_inserts_per_frame: 1,
        ..small_config()
    };
    let mut s = Streamer::new(Arc::new(ClaimsMixed), &w, config).expect("workers");
    // Edited chunks outside the window go straight into the store.
    for z in -2..2 {
        for x in 20..24 {
            w.put_chunk(0, IVec3::new(x, -1, z), PackedChunk::empty())
                .unwrap();
        }
    }
    assert_eq!(w.edited.stored_count(), 16);
    let cam = DVec3::new(22.0 * 4.0, 1.0, 0.0);
    let mixed = stream_counting_mixed(&mut s, &mut w, cam);
    assert_eq!(s.stats().restored_total, 16);
    // The restores are trivial inserts; only the coarse chunks derived
    // over them (stone with air bricks now) count as mixed.
    assert!(s.stats().derived_total > 0);
    assert!(mixed as u64 <= s.stats().derived_total, "{mixed} mixed");
    assert_eq!(w.chunk_ref(0, IVec3::new(21, -1, 0)), ChunkRef::EMPTY);
}

/// Whether `Steps` makes chunk `coord` at `lod` mixed (it holds bricks).
fn steps_mixed(lod: u8, coord: IVec3) -> bool {
    let size = 64.0 * voxel_size_m(lod);
    let (y0, y1) = (coord.y as f32 * size, (coord.y + 1) as f32 * size);
    !(y0 > 1.6 || y1 < 0.5)
}

/// Every loaded mixed chunk is at least as near (by request priority) as every
/// mixed chunk still missing, and streaming kept the reserve free.
fn check_nearest_loaded(w: &World, cam: DVec3) {
    let cam = cam.as_vec3();
    let (mut loaded_max, mut missing_min) = (0u64, u64::MAX);
    for level in &w.levels {
        for c in level.window_coords() {
            if !steps_mixed(level.lod, c) {
                continue;
            }
            let k = priority(cam, level.lod, c);
            if level.chunk_ref(c) == ChunkRef::UNLOADED {
                missing_min = missing_min.min(k);
            } else {
                loaded_max = loaded_max.max(k);
            }
        }
    }
    assert!(missing_min < u64::MAX, "the pool should be too small");
    assert!(
        loaded_max <= missing_min,
        "a far chunk is loaded ({:x}) while a nearer one is missing ({:x}); bricks {}",
        loaded_max,
        missing_min,
        w.bricks.used()
    );
    assert!(w.bricks.used() <= w.config.streaming_brick_limit());
}

/// Update until nothing more can load at `cam` with this pool.
fn run_until_settled(s: &mut Streamer, w: &mut World, cam: DVec3) {
    let start = Instant::now();
    loop {
        let stats = *s.update(w, cam);
        if s.is_settled() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "never settled: {stats:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// With a pool too small for the windows, the nearest chunks are the ones
/// loaded, and after the camera moves the streamer evicts the chunks now
/// farthest to load the ones now nearest, instead of backing off with the
/// near world missing; the reserve stays free for edits.
#[test]
fn a_full_pool_evicts_the_farthest_chunks_for_nearer_ones() {
    let mut w = world(1500);
    let mut s = streamer(&w, small_config());
    let cam = DVec3::new(0.0, 1.0, 0.0);
    assert!(!s.drain(&mut w, cam, Duration::from_secs(10)));
    run_until_settled(&mut s, &mut w, cam);
    check_nearest_loaded(&w, cam);
    // Move 10 m: the window recentres by two level 0 chunks, and the
    // near chunks ahead were far (unloaded) before.
    let moved = cam + DVec3::new(10.0, 0.0, 6.0);
    assert!(!s.drain(&mut w, moved, Duration::from_secs(10)));
    run_until_settled(&mut s, &mut w, moved);
    assert!(s.stats().evicted_for_room_total > 0);
    check_nearest_loaded(&w, moved);
    // The reserve takes an edit while streaming is at its limit.
    w.apply_edit_propagated(&lithium_core::Edit::Sphere {
        center: (moved.as_vec3() + glam::Vec3::new(0.0, 0.2, 0.0)).as_dvec3(),
        radius: 0.3,
        material: STONE,
    })
    .expect("the reserve holds the edit");
}

/// Every chunk mixed: a sparse lattice of stone voxels everywhere (a
/// world whose deep chunks need bricks too, like the shaft a player digs).
struct Sieve;

impl ChunkGenerator for Sieve {
    fn generate(&self, _lod: u8, _coord: IVec3, out: &mut ChunkBuilder) -> ChunkKind {
        for z in (0..64).step_by(16) {
            for y in (0..64).step_by(16) {
                for x in (0..64).step_by(16) {
                    out.set(x as u32, y as u32, z as u32, STONE);
                }
            }
        }
        ChunkKind::Mixed
    }
}

/// With the pool too small for the windows, a camera that goes down
/// underground keeps the chunks around it loaded at every level, evicting
/// the farthest for them, instead of leaving it in unloaded space that
/// the coarsest level reads as air.
#[test]
fn a_descent_with_a_full_pool_keeps_the_camera_in_loaded_chunks() {
    let l = |d| LevelConfig {
        dims: UVec3::new(d, 4, d),
        max_trace_distance: f32::INFINITY,
    };
    let mut cfg = WorldConfig::from_levels(vec![l(6), l(6), l(4)]);
    // 64 bricks per chunk (one voxel each): room for about half the
    // windows.
    cfg.brick_pool_capacity = 64 * 60;
    let mut w = lithium_gen::testutil::test_world(cfg);
    let mut s = Streamer::new(Arc::new(Sieve), &w, small_config()).expect("thread pool");
    let mut cam = DVec3::new(0.5, 1.0, 0.5);
    s.drain(&mut w, cam, Duration::from_secs(10));
    for _ in 0..6 {
        cam.y -= 9.0;
        s.drain(&mut w, cam, Duration::from_secs(10));
        run_until_settled(&mut s, &mut w, cam);
        for (li, level) in w.levels.iter().enumerate() {
            let c = lithium_core::coords::world_to_chunk(cam.as_vec3(), level.lod);
            assert_ne!(
                level.chunk_ref(c),
                ChunkRef::UNLOADED,
                "L{li}: the camera's chunk at y = {}",
                cam.y
            );
        }
        assert!(w.bricks.used() <= w.config.streaming_brick_limit());
    }
    assert!(s.stats().evicted_for_room_total > 0);
}
