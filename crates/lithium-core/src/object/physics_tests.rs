//! Where objects freeze, move on and are deleted when the window has no
//! data under them.

use glam::{DVec3, IVec3, UVec3, Vec3};

use super::physics::PhysicsSettings;
use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::STONE;
use crate::{PackedChunk, World};

/// `n` levels of 4^3 chunks, stone below y = 0, every window filled.
fn world(n: usize) -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(
        (0..n)
            .map(|i| LevelConfig {
                dims: UVec3::splat(4),
                max_trace_distance: if i + 1 == n {
                    f32::INFINITY
                } else {
                    8.0 * (1 << i) as f32
                },
            })
            .collect(),
    ));
    // Contact tests run in calm air: wind drag (the force hook) would
    // add its own push to the solver's numbers.
    w.wind = crate::wind::WindField::new(crate::wind::WindSettings::default().calm());
    fill(&mut w);
    w
}

fn fill(w: &mut World) {
    for li in 0..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            if w.chunk_ref(li, c) == crate::ChunkRef::UNLOADED {
                let p = if c.y < 0 {
                    PackedChunk::uniform(STONE)
                } else {
                    PackedChunk::empty()
                };
                w.insert_packed(li, c, &p).unwrap();
            }
        }
    }
}

fn ball(w: &mut World, at: DVec3) -> ObjectId {
    w.add_object(&solid_sphere(0.3, STONE), ObjectState::at(at, IVec3::ZERO))
        .unwrap()
}

/// Two worlds whose object moves differently hash differently before
/// their poses part.
#[test]
fn an_objects_velocity_is_in_the_state_hash() {
    let at = DVec3::new(1.0, 2.0, 1.0);
    let mut a = world(1);
    let mut b = world(1);
    let ia = ball(&mut a, at);
    let ib = ball(&mut b, at);
    assert_eq!(a.state_hash(), b.state_hash());
    a.objects.get_mut(ia).unwrap().state.velocity = Vec3::new(0.0, -1.0, 0.0);
    assert_ne!(a.state_hash(), b.state_hash(), "linear velocity");
    b.objects.get_mut(ib).unwrap().state.velocity = Vec3::new(0.0, -1.0, 0.0);
    assert_eq!(a.state_hash(), b.state_hash());
    b.objects.get_mut(ib).unwrap().state.angular_velocity = Vec3::new(0.0, 0.0, 2.0);
    assert_ne!(a.state_hash(), b.state_hash(), "angular velocity");
}

/// Repro `b_`: a resting object is not deleted because the camera rose.
#[test]
fn resting_object_survives_the_camera_rising() {
    let mut w = world(1);
    let mut ph = crate::Session::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    let id = ball(&mut w, DVec3::new(1.0, 0.5, 1.0));
    let serial = w.objects.get(id).unwrap().serial;
    ph.simulate(&mut w, 3.0);
    assert!(w.objects.get(id).unwrap().sleeping);
    let rest = w.objects.get(id).unwrap().state;
    let mut d = Vec::new();
    w.recenter_all(glam::DVec3::new(0.0, 100.0, 0.0), &mut d);
    let rep = ph.update(&mut w, std::time::Duration::from_secs_f64(0.5));
    assert_eq!(rep.removed, 0);
    // Outside the level 0 window and asleep: parked as it was.
    let parked = w.far_objects.get(serial).expect("parked, not deleted");
    assert_eq!((parked.state, parked.sleeping), (rest, true));
    // Back down: it is still there and still asleep.
    w.recenter_all(glam::DVec3::ZERO, &mut d);
    fill(&mut w);
    ph.simulate(&mut w, 1.0);
    let id = w.objects.find(serial).expect("restored");
    assert!(w.objects.get(id).unwrap().sleeping);
}

/// The ground of [`fill`] as a chunk base: stone below y = 0, air above
/// (the world streams: objects outside the loaded window freeze).
struct Ground;

impl crate::ChunkBase for Ground {
    fn base_chunk(&self, _lod: u8, coord: IVec3, out: &mut PackedChunk) {
        *out = if coord.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
    }
}

/// Air everywhere outside the windows: a void under the world.
struct Void;

impl crate::ChunkBase for Void {
    fn base_chunk(&self, _lod: u8, _coord: IVec3, out: &mut PackedChunk) {
        *out = PackedChunk::empty();
    }
}

/// An object below the only window, in a world that streams, is outside
/// the loaded window: it freezes (parked where it was, its velocity kept)
/// instead of falling, and is never deleted.
#[test]
fn object_below_every_window_freezes() {
    let mut w = world(1);
    w.set_chunk_base(std::sync::Arc::new(Void));
    let bottom = w.levels[0].window_min_m().y as f64;
    let mut ph = crate::Session::new(PhysicsSettings {
        fall_limit_y: bottom - 64.0,
        ..Default::default()
    });
    let id = ball(&mut w, DVec3::new(1.0, bottom - 0.5, 1.0));
    let serial = w.objects.get(id).unwrap().serial;
    let before = w.objects.get(id).unwrap().state;
    let rep = ph.simulate(&mut w, 5.0);
    assert_eq!(rep.removed, 0, "{rep:?}");
    let parked = w.far_objects.get(serial).expect("parked");
    assert_eq!(parked.state, before, "frozen where it was");
}

/// In a world without a chunk base (the loaded window is the whole world,
/// as in `rubble_blast`) a body whose box reaches past the window's edge
/// lands and sleeps as before instead of freezing in the air, awake; one
/// whose centre is past the edge freezes and is parked, as before.
#[test]
fn a_body_at_the_edge_of_a_world_without_a_base_lands_and_sleeps() {
    let mut w = world(1);
    let mut ph = crate::Session::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    // Level 0 spans -8..8 m: the box (0.3 m and the 0.25 m margin)
    // reaches chunk x 2, outside the window.
    let id = ball(&mut w, DVec3::new(7.6, 1.5, 1.0));
    let mut state = ObjectState::at(DVec3::new(9.0, 1.5, 1.0), IVec3::ZERO);
    state.velocity = Vec3::new(1.0, 0.0, 0.0);
    let far = w.add_object(&solid_sphere(0.3, STONE), state).unwrap();
    let past = w.objects.get(far).unwrap().serial;
    ph.simulate(&mut w, 8.0);
    let o = w.objects.get(id).unwrap();
    let y = o.state.position.y;
    assert!(
        o.sleeping && y > 0.2 && y < 0.4,
        "on the ground, y {y}, {:?} {}",
        o.state,
        o.sleeping
    );
    let parked = w.far_objects.get(past).expect("past the edge: parked");
    assert_eq!(parked.state, state, "frozen where it was");
}

/// Outside the loaded level 0 window an awake object freezes (the coarse
/// free fall is gone): parked in mid-air with its velocity, it falls on
/// when the window reaches it, lands on level 0 ground and sleeps.
#[test]
fn an_awake_object_past_the_window_freezes_until_the_window_reaches_it() {
    let mut w = world(2);
    w.set_chunk_base(std::sync::Arc::new(Ground));
    // Level 0 spans -8..8 m; drop at x = 12 m.
    let id = ball(&mut w, DVec3::new(12.0, 6.0, 1.0));
    let serial = w.objects.get(id).unwrap().serial;
    let before = w.objects.get(id).unwrap().state;
    let mut ph = crate::Session::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    ph.simulate(&mut w, 2.0);
    let o = w.far_objects.get(serial).expect("parked, frozen");
    assert_eq!(o.state, before, "frozen where it was");
    assert!(!o.sleeping);
    // The window reaches it: restored, it falls and lands.
    let mut d = Vec::new();
    w.recenter_all(glam::DVec3::new(12.0, 0.0, 0.0), &mut d);
    fill(&mut w);
    ph.simulate(&mut w, 12.0);
    let o = w
        .objects
        .get(w.objects.find(serial).expect("restored"))
        .unwrap();
    let y = o.state.position.y;
    assert!(
        o.sleeping && y > 0.2 && y < 0.4,
        "on level 0 ground, y {y}, asleep {}",
        o.sleeping
    );
}

/// An awake object whose level 0 chunk is unloaded inside the window
/// freezes (streaming will bring the ground) and is never deleted.
#[test]
fn object_over_unloaded_ground_freezes() {
    let mut w = world(1);
    let c = IVec3::new(0, -1, 0);
    w.evict_chunk(0, c);
    w.evict_chunk(0, IVec3::ZERO);
    let id = ball(&mut w, DVec3::new(1.0, 2.0, 1.0));
    let before = w.objects.get(id).unwrap().state;
    let mut ph = crate::Session::default();
    let rep = ph.simulate(&mut w, 2.0);
    assert_eq!(rep.removed, 0);
    assert_eq!(w.objects.get(id).unwrap().state, before);
}

/// Sleep and stamp timing count steps: the same number of steps gives
/// the same world whether frames are 30, 60 or 144 per second.
#[test]
fn physics_step_counts_do_not_depend_on_frame_rate() {
    let run = |fps: u32| {
        let mut w = world(1);
        let mut s = crate::Session::new(PhysicsSettings {
            stamp_after: Some(120),
            ..Default::default()
        });
        let mut state = ObjectState::at(DVec3::new(1.0, 0.9, 1.0), IVec3::ZERO);
        state.velocity = Vec3::new(0.4, 0.0, -0.2);
        w.add_object(&solid_sphere(0.4, STONE), state).unwrap();
        let frame = std::time::Duration::from_secs(1) / fps;
        let mut stamped = 0;
        while w.clock.step < 600 {
            let n = s.pacer.steps_for(frame).min((600 - w.clock.step) as u32);
            stamped += s.advance(&mut w, n).stamped;
        }
        let chunks: Vec<_> = w.levels[0]
            .window_coords()
            .map(|c| w.pack_chunk(0, c))
            .collect();
        (stamped, w.objects.len(), chunks)
    };
    let a = run(60);
    assert_eq!(
        a.0,
        1,
        "the ball rests and is stamped within 5 s: {:?}",
        (a.0, a.1)
    );
    assert_eq!(a.1, 0);
    assert!(a == run(30) && a == run(144));
}

/// A replay holds an object still where the recorded run had its ground
/// unloaded, though the replay has it loaded throughout: the load track
/// gives both runs one answer.
#[test]
fn a_replay_freezes_where_the_recording_had_not_loaded() {
    let at = DVec3::new(1.0, 2.0, 1.0);
    let unloaded = [IVec3::new(0, -1, 0), IVec3::ZERO];
    let mut w = world(1);
    for c in unloaded {
        w.evict_chunk(0, c);
    }
    ball(&mut w, at);
    w.residency.record();
    let mut s = crate::Session::default();
    s.advance(&mut w, 20);
    fill(&mut w);
    s.advance(&mut w, 100);
    let track = w.residency.take_recording().changes;
    let want = (w.state_hash(), w.objects.iter().next().unwrap().1.state);
    assert_eq!(
        track.iter().filter(|e| e.step == 20).count(),
        2,
        "the two chunks arrive at step 20: {track:?}"
    );

    let replay = |track: Option<Vec<_>>| {
        let mut w = world(1);
        ball(&mut w, at);
        if let Some(t) = track {
            w.residency.replay(t);
        }
        crate::Session::default().advance(&mut w, 120);
        (w.state_hash(), w.objects.iter().next().unwrap().1.state)
    };
    assert_eq!(replay(Some(track)), want);
    assert_ne!(
        replay(None),
        want,
        "without the track the ball falls 20 steps early"
    );
}

/// The load track notes level 0's window where it moved, at the step
/// head it first holds for, so a replay moves it at the same step.
#[test]
fn the_load_track_notes_the_window_moving() {
    let mut w = world(1);
    let o0 = w.levels[0].origin;
    w.residency.record();
    let mut s = crate::Session::default();
    s.advance(&mut w, 5);
    let centre = o0 + (w.levels[0].dims / 2).as_ivec3() + IVec3::X;
    w.recenter_level(0, centre, &mut Default::default())
        .unwrap();
    fill(&mut w);
    s.advance(&mut w, 5);
    let track = w.residency.take_recording();
    assert_eq!(track.windows, [(0, o0), (5, o0 + IVec3::X)]);
    let moved: Vec<_> = track.changes.iter().filter(|e| e.step == 5).collect();
    assert_eq!(
        moved.len(),
        2 * 4 * 4,
        "a face left, a face came: {moved:?}"
    );
}
