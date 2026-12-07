use glam::{DVec3, IVec3, Quat, UVec3, Vec3};

use super::physics::PhysicsSettings;
use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::Rng;
use crate::testutil::mat::{DIRT, GRASS, STONE};
use crate::{Edit, EditHistory, PackedChunk, Ray, SaveMeta, World};

/// One level, 4^3 chunks (-8..8 m): uniform stone below y = 0 with a
/// dirt layer and a few grass voxels on top.
fn ground_world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w.apply_edit(&Edit::Box {
        min: DVec3::new(-8.0, -0.5, -8.0),
        max: DVec3::new(8.0, 0.0, 8.0),
        material: DIRT,
    })
    .unwrap();
    for i in 0..40 {
        let v = IVec3::new(i * 3 - 60, 0, (i * 7) % 50 - 25);
        w.set_voxel(0, v, GRASS).unwrap();
    }
    w
}

fn solid_count(w: &World, lo: IVec3, hi: IVec3) -> usize {
    let mut n = 0;
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                n += (w.get_voxel(0, IVec3::new(x, y, z)) != 0) as usize;
            }
        }
    }
    n
}

const BOX_LO: IVec3 = IVec3::splat(-40);
const BOX_HI: IVec3 = IVec3::splat(40);

#[test]
fn cut_object_holds_exactly_the_removed_voxels() {
    let mut w = ground_world();
    let before = w.clone();
    let edit = Edit::Sphere {
        center: DVec3::new(0.3, -0.2, 0.1),
        radius: 1.2,
        material: STONE, // ignored by the cut
    };
    let n0 = solid_count(&w, BOX_LO, BOX_HI);
    let id = w.cut_to_object(&edit).unwrap().expect("an object");
    let n1 = solid_count(&w, BOX_LO, BOX_HI);
    let o = w.objects.get(id).unwrap();
    assert_eq!(o.shape.voxel_count as usize, n0 - n1);
    assert!(o.shape.voxel_count > 1000);
    // Voxel for voxel: the object holds what the world held there.
    let origin = o.state.voxel_origin;
    let mut checked = 0;
    for z in 0..OBJECT_GRID {
        for y in 0..OBJECT_GRID {
            for x in 0..OBJECT_GRID {
                let l = IVec3::new(x, y, z);
                let m = w.object_voxel(id, l);
                let wv = l + origin;
                let expect = if edit.contains_voxel(wv) {
                    before.get_voxel(0, wv)
                } else {
                    0
                };
                assert_eq!(m, expect, "object voxel {l}");
                checked += (m != 0) as usize;
            }
        }
    }
    assert_eq!(checked, n0 - n1);
    // At rest where it was: the centre of mass maps back to itself.
    let com_world = o.local_to_world(o.shape.com);
    let expect = (origin.as_dvec3() + o.shape.com.as_dvec3()) / 16.0;
    assert!(com_world.distance(expect) < 1e-6);
    // Too large regions are refused without changing anything.
    let big = Edit::Sphere {
        center: DVec3::new(0.0, -1.0, 0.0),
        radius: 2.5,
        material: 0,
    };
    assert_eq!(
        w.cut_to_object(&big),
        Err(crate::WorldError::ObjectTooLarge)
    );
    assert_eq!(solid_count(&w, BOX_LO, BOX_HI), n1);
    // Removing the object frees its pool entries.
    let (bricks, chunks) = (w.bricks.used(), w.chunks.used());
    let mixed = w.pack_object(id).unwrap().0.mixed.len() as u32;
    w.remove_object(id).unwrap();
    assert_eq!(
        (w.bricks.used(), w.chunks.used()),
        (bricks - mixed, chunks - 1)
    );
    assert!(w.objects.is_empty());
}

#[test]
fn stamping_an_unmoved_object_restores_the_world() {
    let mut w = ground_world();
    let before = w.clone();
    let edit = Edit::Box {
        min: DVec3::new(-1.0, -0.7, -0.4),
        max: DVec3::new(0.6, 0.3, 0.9),
        material: 0,
    };
    let id = w.cut_to_object(&edit).unwrap().unwrap();
    assert_ne!(
        solid_count(&w, BOX_LO, BOX_HI),
        solid_count(&before, BOX_LO, BOX_HI)
    );
    assert!(w.stamp_object(id).unwrap());
    assert!(w.objects.is_empty());
    for z in BOX_LO.z..BOX_HI.z {
        for y in BOX_LO.y..BOX_HI.y {
            for x in BOX_LO.x..BOX_HI.x {
                let v = IVec3::new(x, y, z);
                assert_eq!(w.get_voxel(0, v), before.get_voxel(0, v), "voxel {v}");
            }
        }
    }
}

#[test]
fn stamping_a_turned_object_keeps_its_volume() {
    let mut w = ground_world();
    let packed = solid_sphere(0.6, STONE);
    let shape = measure(&packed, &w.materials).unwrap();
    let mut state = ObjectState::at(DVec3::new(2.0, 2.0, -1.0), IVec3::ZERO);
    state.rotation = Quat::from_euler(glam::EulerRot::XYZ, 0.4, 1.1, -0.3);
    let id = w.add_object(&packed, state).unwrap();
    let (lo, hi) = (IVec3::splat(-64), IVec3::splat(64));
    let n0 = solid_count(&w, lo, hi);
    assert!(w.stamp_object(id).unwrap());
    let added = solid_count(&w, lo, hi) - n0;
    let rel = added as f32 / shape.voxel_count as f32;
    assert!(
        (0.97..1.03).contains(&rel),
        "{added} of {}",
        shape.voxel_count
    );
}

#[test]
fn a_dropped_object_comes_to_rest_on_the_ground() {
    for (radius, rotation) in [
        (0.5, Quat::IDENTITY),
        (
            0.35,
            Quat::from_rotation_z(0.7) * Quat::from_rotation_x(0.3),
        ),
    ] {
        let mut w = ground_world();
        let mut state = ObjectState::at(DVec3::new(1.0, 2.0, -2.0), IVec3::ZERO);
        state.rotation = rotation;
        state.angular_velocity = Vec3::new(0.0, 0.0, 1.5);
        let id = w.add_object(&solid_sphere(radius, STONE), state).unwrap();
        let mut physics = crate::Session::new(PhysicsSettings {
            stamp_after: None,
            ..Default::default()
        });
        physics.simulate(&mut w, 5.0);
        let o = w.objects.get(id).unwrap();
        assert!(o.sleeping, "radius {radius}: still moving: {:?}", o.state);
        // The lowest point of the ball touches the ground (y = 0) within a
        // voxel and a half.
        let bottom = o.state.position.y - radius as f64;
        assert!(
            bottom.abs() < 1.5 / 16.0,
            "radius {radius}: bottom at {bottom}"
        );
        assert!(o.state.position.x.abs() < 6.0 && o.state.position.z.abs() < 6.0);
    }
}

#[test]
fn physics_is_deterministic() {
    let run = || {
        let mut w = ground_world();
        let mut state = ObjectState::at(DVec3::new(0.0, 1.5, 0.0), IVec3::ZERO);
        state.velocity = Vec3::new(1.5, 2.0, -0.5);
        state.angular_velocity = Vec3::new(2.0, -1.0, 3.0);
        let packed = pack_dense(|v| {
            let c = v - IVec3::splat(28);
            (c.cmpge(IVec3::ZERO).all() && c.cmplt(IVec3::new(14, 6, 9)).all()) as u8 * DIRT
        });
        let id = w.add_object(&packed, state).unwrap();
        let mut p = crate::Session::default();
        for _ in 0..200 {
            p.update(&mut w, std::time::Duration::from_nanos(16_666_667));
        }
        w.objects.get(id).map(|o| o.state)
    };
    let a = run();
    assert!(a.is_some());
    assert_eq!(a, run());
}

#[test]
fn resting_objects_are_stamped_back() {
    let mut w = ground_world();
    let state = ObjectState::at(DVec3::new(0.0, 0.6, 0.0), IVec3::ZERO);
    w.add_object(&solid_sphere(0.5, STONE), state).unwrap();
    let n0 = solid_count(&w, BOX_LO, BOX_HI);
    let mut p = crate::Session::new(PhysicsSettings {
        stamp_after: Some(120),
        ..Default::default()
    });
    let mut stamped = 0;
    for _ in 0..(4 * 60) {
        stamped += p
            .update(&mut w, std::time::Duration::from_nanos(16_666_667))
            .stamped;
    }
    assert_eq!(stamped, 1);
    assert!(w.objects.is_empty());
    let ball = measure(&solid_sphere(0.5, STONE), &w.materials)
        .unwrap()
        .voxel_count as usize;
    assert!(solid_count(&w, BOX_LO, BOX_HI) > n0 + ball * 9 / 10);
}

#[test]
fn undoing_a_cut_deletes_the_object_and_redo_recreates_it() {
    let mut w = ground_world();
    let before = w.clone();
    let mut h = EditHistory::default();
    let edit = Edit::Sphere {
        center: DVec3::new(-1.0, -0.3, 2.0),
        radius: 0.9,
        material: 0,
    };
    let cut = crate::CutCommand::at_rest(
        crate::FixedEdit::from_edit(&edit),
        w.allocate_object_serial(),
    );
    let serial = h.cut(&mut w, &cut).unwrap().unwrap();
    let id = w.objects.find(serial).unwrap();
    let count = w.objects.get(id).unwrap().shape.voxel_count;
    let cut_n = solid_count(&w, BOX_LO, BOX_HI);
    w.objects.get_mut(id).unwrap().state.position.y += 1.0;
    let moved_y = w.objects.get(id).unwrap().state.position.y;
    assert!(h.undo(&mut w).unwrap());
    assert!(w.objects.is_empty());
    assert_eq!(
        solid_count(&w, BOX_LO, BOX_HI),
        solid_count(&before, BOX_LO, BOX_HI)
    );
    assert_eq!(
        (w.bricks.used(), w.chunks.used()),
        (before.bricks.used(), before.chunks.used())
    );
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(solid_count(&w, BOX_LO, BOX_HI), cut_n);
    let (id2, o) = w.objects.iter().next().unwrap();
    assert_eq!(o.shape.voxel_count, count);
    assert!(
        (o.state.position.y - moved_y).abs() < 1e-3,
        "{id2:?} kept its moved position"
    );
    assert!(h.undo(&mut w).unwrap());
    assert!(w.objects.is_empty());
}

/// A world with random spheres of random materials and its twin whose
/// voxels were all cut into one unmoved object: rays must hit the same
/// voxels, through the same faces, at the same `t`.
#[test]
fn an_unmoved_object_traces_like_the_world_it_was_cut_from() {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
    }
    let mut rng = Rng(9);
    for _ in 0..30 {
        w.apply_edit(&Edit::Sphere {
            center: (rng.vec3(Vec3::splat(0.5), Vec3::splat(3.0))).as_dvec3(),
            radius: rng.range(0.1, 0.8),
            // Solid materials only: a cut leaves liquids in the world.
            material: match 1 + rng.below(8) as u8 {
                crate::testutil::mat::WATER => crate::testutil::mat::STONE,
                m => m,
            },
        })
        .unwrap();
    }
    let mut cut = w.clone();
    let all = Edit::Box {
        min: (Vec3::splat(-0.5)).as_dvec3(),
        max: (Vec3::splat(3.9)).as_dvec3(),
        material: 0,
    };
    let id = cut.cut_to_object(&all).unwrap().unwrap();
    assert_eq!(solid_count(&cut, IVec3::splat(-64), IVec3::splat(64)), 0);
    let (mut hits, mut ties) = (0, 0);
    for _ in 0..3000 {
        let o = rng.vec3(Vec3::splat(-3.0), Vec3::splat(7.0));
        let target = rng.vec3(Vec3::splat(0.5), Vec3::splat(3.0));
        let ray = Ray::new(o, target - o);
        let a = w.raycast(ray, 20.0);
        let b = cut.raycast(ray, 20.0);
        match (a, b) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                hits += 1;
                assert_eq!(b.object, cut.objects.get(id).map(|o| o.serial));
                assert!((a.t - b.t).abs() * 16.0 < 1e-3, "{a:?} {b:?}");
                if a.voxel != b.voxel || a.normal != b.normal {
                    let p = ray.at(a.t) * 16.0;
                    let edges = (p - p.round())
                        .abs()
                        .cmplt(Vec3::splat(1e-3))
                        .bitmask()
                        .count_ones();
                    assert!(edges >= 2, "not an edge tie: {a:?} {b:?}");
                    ties += 1;
                } else {
                    assert_eq!(a.material, b.material);
                }
                assert_eq!(cut.hit_normal(&b), a.normal.as_vec3());
            }
            (a, b) => panic!("{ray:?}: world {a:?} object {b:?}"),
        }
    }
    assert!(hits > 1500, "{hits} hits");
    assert!(ties < 10, "{ties} ties");
}

/// Rays against a turned object agree with a fine march through its
/// voxels.
#[test]
fn a_turned_object_traces_like_a_brute_force_march() {
    let mut w = ground_world();
    let packed = pack_dense(|v| {
        let c = (v.as_vec3() + 0.5 - 32.0).abs();
        if c.x < 14.0 && c.y < 6.0 && c.z < 10.0 && (v.x + v.y * 3 + v.z) % 7 != 0 {
            // One material: a density-weighted centre of mass moves the
            // grid, and this ray set then grazes a corner by chance.
            crate::testutil::mat::STONE
        } else {
            0
        }
    });
    let mut state = ObjectState::at(DVec3::new(0.4, 3.0, -0.7), IVec3::new(100, -20, 7));
    state.rotation = Quat::from_euler(glam::EulerRot::YXZ, 0.6, -0.35, 0.9);
    let id = w.add_object(&packed, state).unwrap();
    let o = w.objects.get(id).unwrap().clone();
    let mut rng = Rng(77);
    let (mut hits, mut checked) = (0, 0);
    for _ in 0..400 {
        let origin = Vec3::new(0.4, 3.0, -0.7) + rng.unit() * rng.range(2.0, 4.0);
        let target = Vec3::new(0.4, 3.0, -0.7) + rng.vec3(Vec3::splat(-0.8), Vec3::splat(0.8));
        let ray = Ray::new(origin, target - origin);
        let h = w.trace_objects(ray, 0.0, 8.0).hit;
        // Brute force: march in 1/200 voxel steps.
        let step = 1.0 / (16.0 * 200.0);
        let mut bf = None;
        let mut t = 0.0f32;
        while t < 8.0 {
            let l = o.world_to_local(ray.at(t).as_dvec3());
            if w.object_voxel(id, l.floor().as_ivec3()) != 0 {
                bf = Some(t);
                break;
            }
            t += step;
        }
        match (h, bf) {
            (None, None) => {}
            (Some(h), Some(t)) => {
                hits += 1;
                assert_eq!(h.object, w.objects.get(id).map(|o| o.serial));
                // The march finds the first sample past the entry.
                let err = (h.t - t).abs() * 16.0;
                if err < 0.02 {
                    checked += 1;
                } else {
                    panic!("ray {ray:?}: trace t {} march t {t}", h.t);
                }
                let n = w.hit_normal(&h);
                assert!(n.dot(ray.dir) < 0.0, "normal faces the ray");
                let l = o.world_to_local(ray.at(h.t + 1e-4).as_dvec3());
                assert_eq!(l.floor().as_ivec3() + o.state.voxel_origin, h.voxel);
            }
            (h, bf) => panic!("ray {ray:?}: trace {h:?} march {bf:?}"),
        }
    }
    assert!(hits > 150 && checked == hits, "{hits} hits");
}

#[test]
fn objects_survive_a_save_round_trip() {
    let dir = std::env::temp_dir().join(format!("lithium-objects-{}", std::process::id()));
    let path = dir.join("world.lith");
    let mut w = ground_world();
    let a = w
        .cut_to_object(&Edit::Sphere {
            center: DVec3::new(1.0, -0.2, 1.0),
            radius: 0.7,
            material: 0,
        })
        .unwrap()
        .unwrap();
    let mut state = ObjectState::at(DVec3::new(-2.0, 1.5, 3.0), IVec3::new(5, 6, 7));
    state.rotation = Quat::from_rotation_y(0.8);
    state.velocity = Vec3::new(1.0, 2.0, 3.0);
    state.angular_velocity = Vec3::new(-0.5, 0.25, 4.0);
    let b = w.add_object(&solid_sphere(0.4, GRASS), state).unwrap();
    w.objects.get_mut(a).unwrap().sleeping = true;
    let meta = SaveMeta {
        seed: 3,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    let saved = w.save(&path, &meta).unwrap();
    assert_eq!(saved.objects, 2);
    let mut w2 = ground_world();
    let (_, loaded) = w2.load_edits(&path).unwrap();
    assert_eq!(loaded, saved);
    assert_eq!(w2.objects.len(), 2);
    for ((ia, oa), (ib, ob)) in w.objects.iter().zip(w2.objects.iter()) {
        assert_eq!(oa.state, ob.state);
        assert_eq!(oa.shape, ob.shape);
        assert_eq!(oa.sleeping, ob.sleeping);
        assert_eq!(
            w.pack_object(ia).unwrap().0.mixed,
            w2.pack_object(ib).unwrap().0.mixed
        );
    }
    assert!(w2.objects.get(b).is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_cut_object_hops_out_of_its_crater_and_lands() {
    let mut w = ground_world();
    // Centre above the ground: the crater is a bowl, nothing overhangs.
    let id = w
        .cut_to_object(&Edit::Sphere {
            center: DVec3::new(0.3, 0.2, 0.1),
            radius: 0.7,
            material: 0,
        })
        .unwrap()
        .unwrap();
    let start = w.objects.get(id).unwrap().state.position;
    w.objects.get_mut(id).unwrap().state.velocity = Vec3::new(1.0, 4.5, 0.0);
    let mut p = crate::Session::new(PhysicsSettings {
        stamp_after: None,
        ..Default::default()
    });
    p.simulate(&mut w, 0.3);
    let mid = w.objects.get(id).unwrap().state.position;
    assert!(mid.y > start.y + 0.5, "flew up: {start} -> {mid}");
    p.simulate(&mut w, 4.0);
    let o = w.objects.get(id).unwrap();
    assert!(o.sleeping, "{:?}", o.state);
    assert!(
        o.state.position.x > start.x + 0.5,
        "landed beside the crater: {}",
        o.state.position
    );
    assert!(
        o.state.position.y > -0.1,
        "on the ground: {}",
        o.state.position
    );
}

/// Like `trace` in `trace.wgsl`, the winning hit carries the world
/// trace's steps plus the object trace's, for object and world hits.
#[test]
fn hit_iterations_count_world_and_object_steps() {
    let mut w = ground_world();
    w.add_object(
        &solid_sphere(0.5, STONE),
        ObjectState::at(DVec3::new(0.0, 2.0, 0.0), IVec3::ZERO),
    )
    .unwrap();
    let down = |x: f32| Ray {
        anchor: IVec3::ZERO,
        origin: Vec3::new(x, 6.0, 0.1),
        dir: Vec3::NEG_Y,
    };
    let obj = w.trace(down(0.0), 0.0, 100.0);
    let h = obj.hit.expect("hits the object");
    assert!(h.object.is_some());
    let world_only = w.trace_world(down(0.0), 0.0, 100.0, 0);
    assert!(h.iterations > world_only.iterations);
    assert_eq!(h.iterations, obj.iterations);

    let ground = w.trace(down(5.0), 0.0, 100.0);
    let h = ground.hit.expect("hits the ground");
    assert!(h.object.is_none());
    assert_eq!(h.iterations, ground.iterations);
}

/// A cut far larger than an object is refused early (the voxels collected
/// stay bounded by one grid) and changes nothing.
#[test]
fn oversized_cut_is_refused_early() {
    let mut w = ground_world();
    let before = w.clone();
    let edit = Edit::Box {
        min: DVec3::new(-7.5, -7.5, -7.5),
        max: DVec3::new(7.5, 0.0, 7.5),
        material: 0,
    };
    let t = std::time::Instant::now();
    assert_eq!(
        w.cut_to_object(&edit),
        Err(crate::WorldError::ObjectTooLarge)
    );
    println!("refused in {:.2} ms", t.elapsed().as_secs_f64() * 1e3);
    assert!(w.objects.is_empty());
    assert_eq!(
        solid_count(&w, BOX_LO, BOX_HI),
        solid_count(&before, BOX_LO, BOX_HI)
    );
}
