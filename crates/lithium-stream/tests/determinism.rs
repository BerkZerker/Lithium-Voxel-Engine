//! Thread-count independence: the real
//! terrain generator streamed with 1 and 8 worker threads gives identical
//! chunks, and a recorded command log replays into worlds streamed with 1
//! and 8 threads with the same state hash at every step.

use std::sync::Arc;
use std::time::Duration;

use glam::{DVec3, IVec3, UVec3, Vec3};
use lithium_core::command::fixed::{fixed_m, fixed_velocity};
use lithium_core::object::physics::PhysicsSettings;
use lithium_core::testutil::mat::{DIRT, STONE};
use lithium_core::{
    CommandKind, CutCommand, Edit, EditHistory, FixedEdit, FixedState, LevelConfig, ObjectState,
    Session, SpawnCommand, SpawnShape, World, WorldConfig,
};
use lithium_stream::{Streamer, StreamerConfig};

const SEED: u64 = 7;

fn config() -> WorldConfig {
    let l = |d: UVec3, t: f32| LevelConfig {
        dims: d,
        max_trace_distance: t,
    };
    let mut c = WorldConfig::from_levels(vec![
        l(UVec3::new(8, 6, 8), 14.0),
        l(UVec3::new(6, 4, 6), f32::INFINITY),
    ]);
    c.brick_pool_capacity = 200_000;
    c
}

/// A world streamed in around `eye` with `threads` generation workers.
fn streamed(threads: usize, eye: DVec3) -> World {
    let mut world = lithium_gen::testutil::test_world(config());
    let generator = Arc::new(lithium_gen::testutil::world_pipeline(SEED));
    let mut streamer = Streamer::new(
        generator,
        &world,
        StreamerConfig {
            worker_threads: threads,
            ..Default::default()
        },
    )
    .expect("streamer");
    assert!(
        streamer.drain(&mut world, eye, Duration::from_secs(60)),
        "streamed in"
    );
    world
}

fn eye() -> DVec3 {
    let g = lithium_gen::testutil::world_pipeline(SEED);
    DVec3::new(0.0, g.height_at(0.0, 0.0) as f64 + 2.0, 0.0)
}

fn all_chunk_hashes(w: &World) -> Vec<(usize, IVec3, Option<u64>)> {
    let mut out = Vec::new();
    for (li, level) in w.levels.iter().enumerate() {
        for c in level.window_coords() {
            out.push((li, c, w.chunk_hash(li, c)));
        }
    }
    out
}

#[test]
fn generation_is_thread_count_independent() {
    let a = all_chunk_hashes(&streamed(1, eye()));
    let b = all_chunk_hashes(&streamed(8, eye()));
    assert!(a.iter().all(|(_, _, h)| h.is_some()), "all loaded");
    assert_eq!(a, b);
}

/// Record a session on a 1-thread world: brush edits on the terrain, a
/// launched cut, a thrown ball that the authority stamps once it rests,
/// an undo. Replay it into fresh worlds streamed with 1 and 8 threads:
/// the state hash agrees at every step.
#[test]
fn replay_matches_with_1_and_8_threads() {
    let g = lithium_gen::testutil::world_pipeline(SEED);
    let ground = |x: f32, z: f32| Vec3::new(x, g.height_at(x, z), z);
    let settings = PhysicsSettings {
        stamp_after: Some(120),
        ..Default::default()
    };
    let mut w = streamed(1, eye());
    w.log.start();
    let mut s = Session::new(settings);
    s.hash_steps = true;
    let mut h = EditHistory::default();
    let steps = 900u64;
    for step in 0..steps {
        match step {
            2 => {
                h.apply(
                    &mut w,
                    &Edit::Sphere {
                        center: (ground(3.0, -4.0)).as_dvec3(),
                        radius: 1.5,
                        material: 0,
                    },
                )
                .expect("carve");
            }
            5 => {
                h.apply(
                    &mut w,
                    &Edit::Box {
                        min: (ground(-5.0, 2.0)).as_dvec3(),
                        max: (ground(-5.0, 2.0) + Vec3::new(1.0, 1.5, 0.75)).as_dvec3(),
                        material: STONE,
                    },
                )
                .expect("place");
            }
            12 => {
                let cut = CutCommand {
                    region: FixedEdit::from_edit(&Edit::Sphere {
                        center: (ground(-3.0, -5.0)).as_dvec3(),
                        radius: 0.7,
                        material: 0,
                    }),
                    serial: w.allocate_object_serial(),
                    velocity: fixed_velocity(Vec3::new(0.4, 3.5, -0.3)),
                    angular_velocity: fixed_velocity(Vec3::new(2.0, 0.5, -1.0)),
                };
                h.cut(&mut w, &cut).expect("cut").expect("an object");
            }
            30 => {
                let mut state =
                    ObjectState::at((ground(4.0, 4.0) + Vec3::Y * 1.2).as_dvec3(), IVec3::ZERO);
                state.velocity = Vec3::new(0.2, 0.5, 0.1);
                let serial = w.allocate_object_serial();
                w.issue(CommandKind::Spawn(SpawnCommand {
                    serial,
                    shape: SpawnShape::Ball {
                        radius: fixed_m(0.4),
                        material: DIRT,
                    },
                    state: FixedState::from_state(&state),
                }))
                .expect("spawn");
            }
            50 => assert!(h.undo(&mut w).expect("undo")),
            _ => {}
        }
        s.advance(&mut w, 1);
    }
    let log = w.log.take();
    assert!(log.len() >= 6, "{} commands", log.len());
    assert!(
        log.iter()
            .any(|(_, c)| matches!(c.kind, CommandKind::Stamp { .. })),
        "the ball rests and the authority stamps it"
    );
    let recorded = std::mem::take(&mut s.step_hashes);
    let end = w.state_hash();
    for threads in [1, 8] {
        let mut r = streamed(threads, eye());
        let mut rs = Session::replay(settings, log.clone());
        rs.hash_steps = true;
        rs.advance(&mut r, steps as u32);
        rs.apply_due(&mut r);
        assert_eq!(rs.replay_errors, 0, "{threads} threads");
        assert_eq!(rs.step_hashes.len(), recorded.len());
        for (a, b) in recorded.iter().zip(&rs.step_hashes) {
            assert_eq!(a, b, "{threads} threads: first divergence at step {}", a.0);
        }
        assert_eq!(r.state_hash(), end, "{threads} threads");
    }
}
