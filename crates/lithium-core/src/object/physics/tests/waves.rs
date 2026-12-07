//! Objects on the sea's waves: a float rides the drawn surface and the
//! waves' own motion carries it.

use glam::{DVec3, IVec2, IVec3, Vec3};

use super::{awake, flat_world, pack_dense};
use crate::object::ObjectState;
use crate::object::physics::ObjectPhysics;
use crate::sea::{SeaParams, SeaPlace};
use crate::testutil::mat::{WATER, WOOD};
use crate::{PackedChunk, World};

const VPM: f32 = crate::consts::VOXELS_PER_METER as f32;

/// [`flat_world`] with 4 m of water on its floor.
fn sea_world() -> World {
    let mut w = flat_world();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        if c.y == 0 {
            w.insert_packed(0, c, &PackedChunk::uniform(WATER)).unwrap();
        }
    }
    w
}

/// A wood cube half a metre a side on a swell 0.6 m high and 20 m long
/// (far slower than the cube bobs by itself, so it can follow) for
/// `steps` steps, the waves pushing with `push` of their velocity: at each step
/// its position, the surface's height at it (metres) and its velocity.
fn ride(push: f32, steps: u32) -> Vec<(DVec3, f32, Vec3)> {
    let params = SeaParams {
        height_m: 0.6,
        swell: 1.0,
        swell_steepness: 0.03,
        choppiness: 1.0,
        push,
        ..SeaParams::default()
    };
    let mut w = sea_world();
    let block = pack_dense(|v| {
        if v.cmplt(IVec3::splat(8)).all() {
            WOOD
        } else {
            0
        }
    });
    let id = w
        .add_object(
            &block,
            ObjectState::at(DVec3::new(0.5, 3.95, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(awake(1.0));
    let mut out = Vec::new();
    for _ in 0..steps {
        w.waves.prepare_for(&params, w.clock.step);
        p.step(&mut w);
        w.clock.advance();
        let s = w.objects.get(id).unwrap().state;
        let v = (s.position * VPM as f64).floor().as_ivec3();
        let place = SeaPlace::at(&w, IVec2::new(v.x, v.z), v.y, 64).expect("on the sea");
        let y = w.waves.surface(&place, s.position.x, s.position.z).y / VPM;
        out.push((s.position, y, s.velocity));
    }
    out
}

fn rms(v: impl Iterator<Item = f32> + Clone) -> f32 {
    let n = v.clone().count() as f32;
    let mean = v.clone().sum::<f32>() / n;
    (v.map(|x| (x - mean) * (x - mean)).sum::<f32>() / n).sqrt()
}

#[test]
fn a_float_rides_the_swells_and_is_carried_by_them() {
    let pushed = ride(1.0, 2400);
    // Past the first ten seconds: dropped in, it bobs for a while (the
    // water's drag is weak at such speeds).
    let settled = &pushed[1200..];
    let surface = rms(settled.iter().map(|s| s.1));
    let off = rms(settled.iter().map(|s| s.0.y as f32 - s.1));
    let speed = rms(settled.iter().map(|s| s.2.x.hypot(s.2.z)));
    // The sea moves under it by its height; it stays on the surface.
    assert!(surface > 0.08, "the sea is up: {surface}");
    // (About a fifth of the swell's own motion: it rides a little
    // high on the crests, the water under it being taken as at rest.)
    assert!(
        off < 0.25 * surface,
        "off the surface by {off} of {surface}"
    );
    // The orbital motion swings it to and fro.
    assert!(speed > 0.05, "carried at {speed}");
    // Without the push it only rides up and down.
    let riding = ride(0.0, 2400);
    let still = rms(riding[1200..].iter().map(|s| s.2.x.hypot(s.2.z)));
    let off_riding = rms(riding[1200..].iter().map(|s| s.0.y as f32 - s.1));
    assert!(still < 0.4 * speed, "{still} against {speed}");
    assert!(off_riding < 0.25 * surface, "{off_riding} of {surface}");
}

#[test]
fn a_flat_sea_changes_nothing() {
    let run = |prepare: bool| {
        let mut w = sea_world();
        let block = pack_dense(|v| {
            if v.cmplt(IVec3::splat(8)).all() {
                WOOD
            } else {
                0
            }
        });
        let id = w
            .add_object(
                &block,
                ObjectState::at(DVec3::new(0.5, 4.3, 0.5), IVec3::ZERO),
            )
            .unwrap();
        let mut p = ObjectPhysics::new(awake(1.0));
        for _ in 0..600 {
            if prepare {
                w.waves.prepare_for(&SeaParams::default(), w.clock.step);
            }
            p.step(&mut w);
            w.clock.advance();
        }
        let s = w.objects.get(id).unwrap().state;
        (s.position, s.velocity, s.angular_velocity)
    };
    assert_eq!(run(true), run(false));
}
