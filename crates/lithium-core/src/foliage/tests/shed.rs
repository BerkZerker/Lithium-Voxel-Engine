//! Objects shedding their generated leaves where they strike something
//! (`foliage/shed.rs`).

use super::*;

/// A 2 x 2 log 12 voxels long along x (`log`) with a 6^3 leaf ball over
/// one end, marked placed when `built`, as an object whose centre of
/// mass is at `y` metres. Returns its serial.
fn leafy_object(w: &mut World, y: f64, log: bool, built: bool) -> u64 {
    let ball = |v: IVec3| (8..14).contains(&v.x) && (2..8).contains(&v.y) && v.z < 6;
    let mut p = crate::object::pack_dense(|v| {
        if log && v.x < 12 && v.y < 2 && v.z < 2 {
            WOOD
        } else if ball(v) {
            LEAVES
        } else {
            AIR
        }
    });
    if built {
        let byte = crate::attr::StructureByte::new(0, 0, true).unwrap();
        let ball_voxels = (0..6)
            .flat_map(|z| (2..8).flat_map(move |y| (8..14).map(move |x| IVec3::new(x, y, z))))
            .map(|v| (v, byte));
        p.structure = crate::object::structure::pages_from_bytes(ball_voxels);
    }
    let state = crate::object::ObjectState::at(DVec3::new(1.0, y, 1.0), IVec3::ZERO);
    let id = w.add_object(&p, state).unwrap();
    w.objects.get(id).unwrap().serial
}

/// Physics that never stamps, so what lands stays an object.
fn no_stamps() -> crate::Session {
    crate::Session::new(crate::object::physics::PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    })
}

#[test]
fn a_falling_log_sheds_its_generated_leaves_where_it_strikes() {
    let mut w = world();
    w.observe.enable_particles();
    let serial = leafy_object(&mut w, 1.5, true, false);
    let o = w.objects.get(w.objects.find(serial).unwrap()).unwrap();
    assert!(o.leaves);
    assert_eq!(o.shape.voxel_count, 48 + 216);
    let report = no_stamps().simulate(&mut w, 2.0);
    assert_eq!(report.shed, 1);
    let o = w.objects.get(w.objects.find(serial).unwrap()).unwrap();
    assert!(!o.leaves);
    assert_eq!(o.shape.voxel_count, 48, "the log is left");
    assert!(
        (0.0..0.5).contains(&o.state.position.y),
        "it lies on the ground: {}",
        o.state.position
    );
    let mut s = crate::observe::ParticleSources::default();
    w.observe.take_particle_sources(&mut s);
    assert_eq!(s.leaves.len(), 216, "every leaf fell as a leaf");
    assert!(
        s.leaves
            .iter()
            .all(|&(v, m)| m == LEAVES && (-2..40).contains(&v.y))
    );
}

#[test]
fn a_falling_ball_of_leaves_is_gone_where_it_strikes() {
    let mut w = world();
    let serial = leafy_object(&mut w, 1.5, false, false);
    let report = no_stamps().simulate(&mut w, 2.0);
    assert_eq!(report.shed, 1);
    assert!(!w.has_object(serial));
}

#[test]
fn placed_leaves_on_a_falling_log_stay() {
    let mut w = world();
    let serial = leafy_object(&mut w, 1.5, true, true);
    assert!(
        !w.objects
            .get(w.objects.find(serial).unwrap())
            .unwrap()
            .leaves
    );
    let report = no_stamps().simulate(&mut w, 2.0);
    assert_eq!(report.shed, 0);
    let o = w.objects.get(w.objects.find(serial).unwrap()).unwrap();
    assert_eq!(o.shape.voxel_count, 48 + 216);
}
