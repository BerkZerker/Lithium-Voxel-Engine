//! Terrain edits and sleepers, and same-machine repeatability:
//! solver-independent behaviour, kept from the Rapier integration when
//! the solver came back.

use glam::{DVec3, IVec3, Vec3};

use super::tests::{ball, cube, flat_world, run};
use super::{ObjectPhysics, PhysicsSettings};
use crate::object::ObjectState;

/// Digging the ground out from under a sleeping box wakes it (at its next
/// support check), and it falls to the floor of the hole.
#[test]
fn terrain_edits_wake_objects() {
    use crate::Edit;
    let mut w = flat_world();
    let id = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    run(&mut w, &mut p, 120);
    assert!(w.objects.get(id).unwrap().sleeping);
    let rest = w.objects.get(id).unwrap().state.position;
    w.apply_edit(&Edit::Box {
        min: DVec3::new(-0.5, -1.0, -0.5),
        max: DVec3::new(1.5, 0.0, 1.5),
        material: 0,
    })
    .unwrap();
    run(&mut w, &mut p, 180);
    let o = w.objects.get(id).unwrap();
    assert!(
        (o.state.position.y - (rest.y - 1.0)).abs() < 0.05,
        "fell into the hole: {:?}",
        o.state.position
    );
}

/// Terrain edits a metre and more away on the same chunk (a stamp, a dug
/// voxel) leave a sleeping box asleep, bit for bit, still counting rest
/// steps (kept, where Rapier woke every body on a changed chunk
/// collider).
#[test]
fn far_terrain_edits_leave_sleepers_asleep() {
    use crate::Edit;
    let mut w = flat_world();
    let id = w
        .add_object(
            &cube(8),
            ObjectState::at(DVec3::new(0.5, 0.26, 0.5), IVec3::ZERO),
        )
        .unwrap();
    let mut p = ObjectPhysics::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    run(&mut w, &mut p, 120);
    let before = w.objects.get(id).unwrap().clone();
    assert!(before.sleeping);
    for k in 0..4 {
        let x = 1.6 + 0.5 * k as f64;
        w.apply_edit(&Edit::Box {
            min: DVec3::new(x, 0.0, 0.5),
            max: DVec3::new(x + 0.25, 0.25, 0.75),
            material: crate::testutil::mat::STONE,
        })
        .unwrap();
        run(&mut w, &mut p, 3);
    }
    let after = w.objects.get(id).unwrap();
    assert!(after.sleeping);
    assert_eq!(after.state, before.state);
    assert!(
        after.rest_steps > before.rest_steps,
        "rest steps kept counting"
    );
}

/// Same-machine repeatability: two runs of a tumbling pile with a terrain
/// edit under it end bit-identical.
#[test]
fn two_runs_give_identical_states() {
    use crate::Edit;
    let run_once = || {
        let mut w = flat_world();
        for k in 0..10 {
            let f = k as f64;
            let mut s = ObjectState::at(
                DVec3::new(0.3 * f - 1.5, 0.5 + 0.6 * f, 0.2 * (f % 3.0)),
                IVec3::ZERO,
            );
            s.velocity = Vec3::new(0.5 - 0.1 * k as f32, 0.0, 0.3);
            s.angular_velocity = Vec3::new(0.0, 1.0, 2.0) * (k % 4) as f32;
            let shape = if k % 2 == 0 { cube(6) } else { ball(0.2) };
            w.add_object(&shape, s).unwrap();
        }
        let mut p = ObjectPhysics::new(PhysicsSettings {
            stamp_after: None,
            ..Default::default()
        });
        run(&mut w, &mut p, 150);
        w.apply_edit(&Edit::Sphere {
            center: DVec3::new(-0.5, 0.0, 0.2),
            radius: 0.8,
            material: 0,
        })
        .unwrap();
        run(&mut w, &mut p, 210);
        let mut out: Vec<_> = w
            .objects
            .iter()
            .map(|(_, o)| (o.serial, o.state, o.sleeping, o.rest_steps))
            .collect();
        out.sort_by_key(|o| o.0);
        out
    };
    let a = run_once();
    assert_eq!(a, run_once());
    assert!(a.iter().any(|o| o.1.position.y < 0.0), "something fell in");
}

/// Same-machine repeatability across thread counts: a scene with many
/// islands (eight piles of boxes and balls thrown together) stepped on a
/// 1-thread and a 4-thread pool ends bit-identical.
#[test]
fn one_and_many_threads_give_identical_states() {
    let run_on = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let mut w = flat_world();
        for k in 0..192 {
            let (pile, n) = (k % 8, k / 8);
            let centre = DVec3::new(
                -6.0 + 1.7 * pile as f64,
                0.0,
                -1.0 + 0.4 * (pile % 3) as f64,
            );
            let at = centre
                + DVec3::new(
                    0.11 * (n % 4) as f64,
                    0.3 + 0.27 * n as f64,
                    0.07 * (n % 3) as f64,
                );
            let mut s = ObjectState::at(at, IVec3::ZERO);
            s.velocity = Vec3::new(0.3 - 0.05 * (n % 5) as f32, -1.0, 0.2);
            s.angular_velocity = Vec3::new(0.5, 1.0, -0.7) * (k % 3) as f32;
            let shape = if k % 5 == 0 { ball(0.12) } else { cube(4) };
            w.add_object(&shape, s).unwrap();
        }
        let mut p = ObjectPhysics::new(PhysicsSettings {
            stamp_after: None,
            ..Default::default()
        });
        pool.install(|| run(&mut w, &mut p, 240));
        let mut out: Vec<_> = w
            .objects
            .iter()
            .map(|(_, o)| (o.serial, o.state, o.sleeping, o.rest_steps))
            .collect();
        out.sort_by_key(|o| o.0);
        out
    };
    let one = run_on(1);
    assert_eq!(one, run_on(4));
    assert!(one.iter().any(|o| o.2), "some came to rest");
}
