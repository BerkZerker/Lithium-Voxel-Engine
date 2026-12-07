//! The objects' still and rest steps, live and parked, survive a save and
//! are in the state hash; so do the contact warm starts.

use glam::Vec3;

use super::tests::{config, meta, stream};
use super::*;
use crate::ObjectState;
use crate::object::solid_sphere;
use crate::testutil::mat::STONE;

/// A streamed world with two objects: one asleep with rest steps counted,
/// one awake with still steps counted and parked; their serials.
fn counting_world() -> (World, u64, u64) {
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    let mut add = |at: DVec3, still: u32, rest: u32, sleeping: bool| {
        let id = w
            .add_object(&solid_sphere(0.4, STONE), ObjectState::at(at, IVec3::ZERO))
            .unwrap();
        let o = w.objects.get_mut(id).unwrap();
        (o.still_steps, o.rest_steps, o.sleeping) = (still, rest, sleeping);
        (id, o.serial)
    };
    let (_, live) = add(DVec3::new(1.0, 3.0, 1.0), 31, 412, true);
    let (id, parked) = add(DVec3::new(-2.0, 2.0, -1.0), 17, 0, false);
    assert_eq!(w.park_object(id), Some(parked));
    (w, live, parked)
}

/// An object's (still, rest, asleep), live or parked.
fn counters(w: &World, serial: u64) -> (u32, u32, bool) {
    match w.object(serial) {
        Some(o) => (o.still_steps, o.rest_steps, o.sleeping),
        None => {
            let f = w.far_objects.get(serial).unwrap();
            (f.still_steps, f.rest_steps, f.sleeping)
        }
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("lithium-save-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn rest_counters_round_trip_live_and_parked() {
    let dir = temp_dir("rest");
    let (w, live, parked) = counting_world();
    assert!(w.far_objects.contains(parked));
    let path = dir.join("w.lith");
    w.save(&path, &meta()).unwrap();
    let (w2, _, stats) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(stats.objects, 2);
    for s in [live, parked] {
        assert_eq!(counters(&w2, s), counters(&w, s), "object {s}");
    }
    assert_eq!(counters(&w2, live), (31, 412, true));
    assert_eq!(counters(&w2, parked), (17, 0, false));
    assert_eq!(w2.state_hash(), w.state_hash());

    // A diverging rest shows in the hash.
    let mut w3 = w2;
    let id = w3.objects.find(live).unwrap();
    w3.objects.get_mut(id).unwrap().rest_steps += 1;
    assert_ne!(w3.state_hash(), w.state_hash(), "rest steps");
    w3.objects.get_mut(id).unwrap().rest_steps -= 1;
    w3.objects.get_mut(id).unwrap().still_steps += 1;
    assert_ne!(w3.state_hash(), w.state_hash(), "still steps");
    std::fs::remove_dir_all(&dir).ok();
}

/// A contact warm start of `owner` on the world at `sample`.
fn warm(owner: u64, sample: u32, jn: f32) -> crate::object::physics::WarmStart {
    crate::object::physics::WarmStart {
        key: crate::object::physics::ContactKey {
            owner,
            other: u64::MAX,
            sample,
        },
        n: Vec3::Y,
        jn,
        jt: Vec3::new(0.01, 0.0, -0.02),
    }
}

/// The contact warm starts survive a save in
/// key order and are in the state hash, per object that has any; entries
/// of objects that are gone are kept but never hashed.
#[test]
fn warm_starts_round_trip_and_move_the_hash() {
    let dir = temp_dir("warm");
    let (mut w, live, _) = counting_world();
    let before = w.state_hash();
    let gone = live + 1000;
    w.contact_warm.restore(vec![
        warm(live, 3, 0.5),
        warm(live, 7, 0.25),
        warm(gone, 1, 1.0),
    ]);
    assert_eq!(w.warm_contacts(live), 2);
    assert_ne!(w.state_hash(), before, "the live object's entries");
    let path = dir.join("w.lith");
    w.save(&path, &meta()).unwrap();
    let (w2, _, _) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(w2.contact_warm.entries(), w.contact_warm.entries());
    assert_eq!(w2.state_hash(), w.state_hash());

    let mut w3 = w2;
    w3.contact_warm.restore(vec![
        warm(live, 3, 0.5),
        warm(live, 7, 0.25),
        warm(gone, 1, 2.0),
    ]);
    assert_eq!(w3.state_hash(), w.state_hash(), "a gone object's entry");
    w3.contact_warm.restore(vec![
        warm(live, 3, 0.5),
        warm(live, 7, 0.26),
        warm(gone, 1, 1.0),
    ]);
    assert_ne!(w3.state_hash(), w.state_hash(), "an impulse");

    // A world without objects hashes as before whatever its cache holds.
    let mut empty = crate::testutil::world(config());
    stream(&mut empty);
    let h = empty.state_hash();
    empty.contact_warm.restore(vec![warm(gone, 1, 1.0)]);
    assert_eq!(empty.state_hash(), h);
    std::fs::remove_dir_all(&dir).ok();
}
