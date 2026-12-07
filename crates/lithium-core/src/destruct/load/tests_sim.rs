//! The load checks the simulation issues after rule writes
//! ([`World::load_checks_near`], [`World::removes_support`]).

use glam::IVec3;

use super::tests::world;
use super::{LoadCheck, SIM_CHECK_BRICKS};
use crate::EditHistory;
use crate::place::PlacePose;
use crate::testutil::mat::{CHARCOAL, EMBER, GRASS_BLADE, PLANK, STONE};

#[test]
fn only_support_lost_counts() {
    let w = world();
    assert!(w.removes_support(PLANK, 0));
    assert!(
        w.removes_support(STONE, GRASS_BLADE),
        "foliage holds nothing"
    );
    assert!(!w.removes_support(PLANK, EMBER), "an ember still holds");
    assert!(!w.removes_support(EMBER, CHARCOAL));
    assert!(!w.removes_support(0, STONE));
}

#[test]
fn checks_cluster_by_key_and_skip_bricks_without_pieces() {
    let mut w = world();
    let mut h = EditHistory::default();
    // Two floors 10 m apart (20 storage bricks, beyond one check's box).
    for x in [-120, 40] {
        let pose = PlacePose {
            anchor: IVec3::new(x, 0, 0).as_i64vec3() * 256,
            yaw: 0,
        };
        let mut c = w.patterns.command("floor", pose, [8, 2, 0]).unwrap();
        c.serial = w.allocate_placement_serial();
        h.place(&mut w, &c, &[]).unwrap();
    }
    let near_a = IVec3::new(-15, 0, 0);
    let near_b = IVec3::new(5, 0, 0);
    let nothing = IVec3::new(-5, 6, 3);
    let mut keys = vec![near_b, nothing, near_a, near_b];
    let checks = w.load_checks_near(&mut keys);
    assert_eq!(keys, vec![near_a, near_b], "sorted, deduplicated, filtered");
    assert_eq!(
        checks,
        vec![
            LoadCheck {
                min: near_a,
                max: near_a
            },
            LoadCheck {
                min: near_b,
                max: near_b
            },
        ]
    );
    // Close keys share one check; the box stays under the cap.
    let mut keys = vec![near_a + IVec3::X, near_a];
    let checks = w.load_checks_near(&mut keys);
    assert_eq!(checks.len(), 1);
    assert!(
        (checks[0].max - checks[0].min)
            .cmplt(IVec3::splat(SIM_CHECK_BRICKS))
            .all()
    );
    assert!(w.load_checks_near(&mut vec![nothing]).is_empty());
}
