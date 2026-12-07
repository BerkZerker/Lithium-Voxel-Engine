//! Debris objects take their voxels' structure bytes.

use glam::IVec3;

use super::MAX_DEBRIS_OBJECTS;
use super::tests::{random_command, random_world};
use crate::attr::StructureByte;
use crate::command::CommandKind;
use crate::object::structure::page_byte;
use crate::testutil::Rng;

/// A byte for every voxel, from its position.
fn byte_of(v: IVec3) -> StructureByte {
    let h = crate::hash::hash3(5, v.x, v.y, v.z);
    StructureByte::new((h % 14) as u8, (h >> 4) as u8 % 8, h & 1 << 9 != 0).unwrap()
}

#[test]
fn debris_objects_take_their_bytes_and_the_world_drops_them() {
    let half = 24;
    let mut w = random_world(17, half);
    for z in -half..half {
        for y in -half..half {
            for x in -half..half {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) != 0 {
                    w.set_structure(v, byte_of(v)).unwrap();
                }
            }
        }
    }
    let mut rng = Rng(4);
    let mut checked = 0;
    for _ in 0..12 {
        let first = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        let cmd = random_command(&w, &mut rng, 3.0).with_serial(first);
        // Debris takes the bytes as they were when the destroy began (a
        // settle in the same event may move voxels into air first).
        let before = w.structure_layer.clone();
        w.issue(CommandKind::Destroy(cmd)).unwrap();
        let made = (first..first + MAX_DEBRIS_OBJECTS as u64).filter_map(|s| w.objects.find(s));
        for id in made.collect::<Vec<_>>() {
            let o = w.objects.get(id).unwrap();
            let (lo, hi) = (o.shape.local_min, o.shape.local_max);
            for z in lo.z..hi.z {
                for y in lo.y..hi.y {
                    for x in lo.x..hi.x {
                        let l = IVec3::new(x, y, z);
                        let v = o.state.voxel_origin + l;
                        let solid = w.object_voxel(id, l) != 0;
                        let want = if solid { before.get(v).0 } else { 0 };
                        assert_eq!(page_byte(&o.structure, l), want, "voxel {v}");
                        if solid {
                            checked += (want != 0) as u32;
                            // The world's copy left with the voxel.
                            assert_eq!(
                                w.structure(v),
                                StructureByte::NONE,
                                "voxel {v} now {} object {}",
                                w.get_voxel(0, v),
                                w.object_voxel(id, l)
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 0, "the destroys made debris with bytes");
    // Every byte left in the world sits on a solid voxel with its own byte.
    for (key, page) in w.structure_layer.iter() {
        for (i, &b) in page.iter().enumerate() {
            let v = key * 8 + crate::consts::brick_coord(i).as_ivec3();
            if b != 0 {
                assert!(w.get_voxel(0, v) != 0);
                assert_eq!(b, byte_of(v).0);
            }
        }
    }
}

/// Phase, bytes on the move: landed granular material is natural. A voxel
/// the settle moves (or a remnant deposit) arrives without a byte, so
/// after any destroy every byte left in the world sits on the material it
/// was set on.
#[test]
fn moved_material_never_inherits_a_byte() {
    use crate::testutil::mat::{SAND, STONE};
    let mut w = super::tests::empty_world();
    super::tests::paint(
        &mut w,
        IVec3::new(-32, -24, -32),
        IVec3::new(32, 0, 32),
        |_| STONE,
    );
    super::tests::paint(
        &mut w,
        IVec3::new(-32, 0, -32),
        IVec3::new(32, 12, 32),
        |_| SAND,
    );
    let mut set_on = std::collections::BTreeMap::new();
    for z in -32..32 {
        for y in -24..12 {
            for x in -32..32 {
                let v = IVec3::new(x, y, z);
                let m = w.get_voxel(0, v);
                w.set_structure(v, byte_of(v)).unwrap();
                set_on.insert((x, y, z), m);
            }
        }
    }
    for (i, x) in [-12, 0, 12].into_iter().enumerate() {
        let first = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        let cmd = crate::testutil::tools::blast()
            .command(IVec3::new(x, -4, 0), glam::Vec3::ZERO, 1.5, i as u32)
            .with_serial(first);
        let plan = w.plan_destroy(&cmd).unwrap();
        crate::EditHistory::default().destroy(&mut w, plan).unwrap();
    }
    let landed = set_on
        .iter()
        .filter(|&(&(x, y, z), &m)| {
            let now = w.get_voxel(0, IVec3::new(x, y, z));
            now != 0 && now != m
        })
        .count();
    assert!(landed > 0, "sand landed where stone was");
    for (key, page) in w.structure_layer.iter() {
        for (i, &b) in page.iter().enumerate() {
            let v = key * 8 + crate::consts::brick_coord(i).as_ivec3();
            if b == 0 {
                continue;
            }
            let now = w.get_voxel(0, v);
            assert_eq!(
                set_on.get(&(v.x, v.y, v.z)),
                Some(&now),
                "byte on voxel {v}"
            );
        }
    }
}
