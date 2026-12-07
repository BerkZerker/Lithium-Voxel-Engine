//! Dynamic objects in the app (ARCHITECTURE §4.8, §9): the engine demos
//! ([`crate::demos`]) `objects` (`--demo objects=N` cuts balls out of the
//! terrain for screenshots and benchmarks), `stack` (`--demo stack=N`
//! drops a tower of boxes), `drop` (`--demo drop=D`) and `flotsam`
//! (`--demo flotsam=N` sets wood on the water). The objects item (cut,
//! carry, throw, drop) is `crate::carry`.

use glam::{IVec3, Vec3};
use lithium_core::command::fixed::fixed_velocity;
use lithium_core::{
    CommandKind, CommandOutcome, CutCommand, Edit, FixedEdit, FixedState, ObjectState, Ray,
    Session, SpawnCommand, SpawnShape, World,
};

/// Edge of a `--demo stack=N` box in level 0 voxels (0.5 m).
const STACK_BOX_VOXELS: i32 = 8;
/// Distance of the `--demo stack=N` tower ahead of the camera (m).
pub(crate) const STACK_DISTANCE: f32 = 6.0;
use lithium_render::Camera;

/// Seconds `--demo objects=N` simulates before rendering.
pub(crate) const DEMO_SECONDS: f32 = 3.0;

/// Horizontal unit forward of the camera.
pub(crate) fn flat_forward(camera: &Camera) -> Vec3 {
    let f = camera.forward();
    Vec3::new(f.x, 0.0, f.z).normalize_or(Vec3::NEG_Z)
}

/// Material `name` of the world's table (the demos use the content
/// pack's materials by name); warns for `demo` when the pack has none.
pub(crate) fn demo_material(world: &World, demo: &str, name: &str) -> Option<u8> {
    let id = world.materials.id_of(name);
    if id.is_none() {
        log::warn!("{demo}: the content pack has no {name}");
    }
    id
}

/// SplitMix64, for reproducible demo placements.
struct Rng(u64);

impl Rng {
    fn f32(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }
}

/// `--demo objects=N`: cut `n` balls of 1-2 m out of the terrain 4-14 m in
/// front of the camera (within 40 degrees of the view direction) with cut
/// commands that toss them up and sideways, and simulate `seconds`
/// ([`DEMO_SECONDS`] by default, `--demo-seconds`) at the fixed step.
/// Returns how many objects were made.
pub(crate) fn demo_objects(
    world: &mut World,
    camera: &Camera,
    session: &mut Session,
    n: u32,
    seconds: f32,
) -> u32 {
    let mut rng = Rng(0xD3E0 + n as u64);
    let f = flat_forward(camera);
    let mut made = 0;
    for i in 0..n * 4 {
        if made == n {
            break;
        }
        let yaw = rng.range(-40.0, 40.0).to_radians();
        let dir = glam::Quat::from_rotation_y(yaw) * f;
        let dist = rng.range(4.0, 14.0);
        let above = camera.position.as_vec3() + dir * dist + Vec3::Y * 20.0;
        let Some(ground) = world.raycast(Ray::new(above, Vec3::NEG_Y), 60.0) else {
            continue;
        };
        let radius = rng.range(0.5, 1.0);
        // Centre on the ground: a half ball of earth whose crater has no
        // overhang (a ball cut deeper is held by the rim above its equator).
        let center = above + Vec3::NEG_Y * ground.t;
        let edit = Edit::Sphere {
            center: center.as_dvec3(),
            radius,
            material: 0,
        };
        let side = rng.range(0.0, std::f32::consts::TAU);
        let h = rng.range(0.6, 2.0);
        let velocity = Vec3::new(side.cos() * h, rng.range(3.0, 5.0), side.sin() * h);
        let spin = Vec3::new(
            rng.range(-3.0, 3.0),
            rng.range(-3.0, 3.0),
            rng.range(-3.0, 3.0),
        );
        let cut = CutCommand {
            region: FixedEdit::from_edit(&edit),
            serial: world.allocate_object_serial(),
            velocity: fixed_velocity(velocity),
            angular_velocity: fixed_velocity(spin),
        };
        match world.issue(CommandKind::Cut(cut)) {
            Ok(CommandOutcome::Cut(Some(_))) => made += 1,
            Ok(_) => {}
            Err(e) => log::warn!("demo object {i}: {e}"),
        }
    }
    for (id, o) in world.objects.iter() {
        log::debug!(
            "demo object {}: {} voxels at {:.2}",
            id.0,
            o.shape.voxel_count,
            o.state.position
        );
    }
    // One step at a time for the object physics' per-step p50 and p99.
    let steps = lithium_core::clock::steps_from_seconds(seconds);
    let mut report = lithium_core::object::physics::PhysicsReport::default();
    let mut per_step = Vec::with_capacity(steps as usize);
    for _ in 0..steps {
        let r = session.advance(world, 1);
        report.steps += r.steps;
        report.ms += r.ms;
        report.objects_ms += r.objects_ms;
        report.awake = r.awake;
        per_step.push(r.objects_ms);
    }
    per_step.sort_by(f32::total_cmp);
    let pct = |q: usize| {
        per_step
            .get(per_step.len() * q / 100)
            .copied()
            .unwrap_or(0.0)
    };
    for (id, o) in world.objects.iter() {
        log::debug!(
            "demo object {} after {seconds} s: at {:.2}, v {:.3}, w {:.3}, asleep {}",
            id.0,
            o.state.position,
            o.state.velocity,
            o.state.angular_velocity,
            o.sleeping
        );
    }
    log::info!(
        "demo: {made} objects cut, {seconds} s simulated ({} steps) in {:.1} ms ({:.1} ms object physics, per step p50 {:.3} p99 {:.3} ms), {} still moving",
        report.steps,
        report.ms,
        report.objects_ms,
        pct(50),
        pct(99),
        report.awake
    );
    made
}

/// `--demo stack=N`: build a flat stone plinth on the ground
/// [`STACK_DISTANCE`] in front of the camera and spawn a tower of `n`
/// 0.5 m stone boxes on it (edit and spawn commands; each box a few
/// degrees and centimetres off the one below, from a fixed seed), and
/// simulate `seconds` (`--demo-seconds`) at the fixed step. Returns how many boxes
/// were made.
pub(crate) fn demo_stack(
    world: &mut World,
    camera: &Camera,
    session: &mut Session,
    n: u32,
    seconds: f32,
) -> u32 {
    let Some(stone) = demo_material(world, "demo stack", "stone") else {
        return 0;
    };
    let f = flat_forward(camera);
    let above = camera.position.as_vec3() + f * STACK_DISTANCE + Vec3::Y * 20.0;
    // The terrain, not objects lying there.
    let hit = world
        .trace_world(Ray::new(above, Vec3::NEG_Y), 0.0, 60.0, 0)
        .hit;
    let Some(ground) = hit else {
        log::warn!("demo stack: no ground {STACK_DISTANCE} m ahead");
        return 0;
    };
    let ground = above + Vec3::NEG_Y * ground.t;
    let edge = STACK_BOX_VOXELS as f32 / 16.0;
    // A flat stone plinth with its top on a voxel boundary, and the air
    // above it cleared of grass, so the tower stands on level ground.
    let top = (ground.y * 16.0).round() / 16.0 + 0.25;
    let half = Vec3::new(0.8, 0.0, 0.8);
    let edits = [
        Edit::Box {
            min: (Vec3::new(ground.x, top - 1.0, ground.z) - half).as_dvec3(),
            max: (Vec3::new(ground.x, top, ground.z) + half).as_dvec3(),
            material: stone,
        },
        Edit::Box {
            min: (Vec3::new(ground.x, top, ground.z) - half).as_dvec3(),
            max: (Vec3::new(ground.x, top + n as f32 * (edge + 0.02) + 1.0, ground.z) + half)
                .as_dvec3(),
            material: 0,
        },
    ];
    for e in &edits {
        // The plinth rebuilds the site: a replace.
        if let Err(e) = world.issue(CommandKind::Edit(FixedEdit::from_edit(e).replacing())) {
            log::warn!("demo stack plinth: {e}");
        }
    }
    let base = Vec3::new(ground.x, top, ground.z);
    let cube = lithium_core::object::pack_dense(|v| {
        if v.cmplt(IVec3::splat(STACK_BOX_VOXELS)).all() {
            stone
        } else {
            0
        }
    });
    let mut rng = Rng(0x57AC + n as u64);
    let mut made = 0;
    for k in 0..n {
        let offset = Vec3::new(rng.range(-0.03, 0.03), 0.0, rng.range(-0.03, 0.03));
        let centre = base + offset + Vec3::Y * (edge * 0.5 + 0.05 + k as f32 * (edge + 0.02));
        let mut state = ObjectState::at(centre.as_dvec3(), IVec3::ZERO);
        state.rotation = glam::Quat::from_rotation_y(rng.range(-8.0, 8.0).to_radians());
        let spawn = SpawnCommand {
            serial: world.allocate_object_serial(),
            shape: SpawnShape::Voxels(Box::new(cube.clone())),
            state: FixedState::from_state(&state),
        };
        match world.issue(CommandKind::Spawn(spawn)) {
            Ok(_) => made += 1,
            Err(e) => log::warn!("demo stack box {k}: {e}"),
        }
    }
    let report = session.simulate(world, seconds);
    log::info!(
        "demo stack: {made} boxes, {seconds} s simulated ({} steps) in {:.1} ms, {} still moving",
        report.steps,
        report.ms,
        report.awake
    );
    made
}

/// `--bench-objects N`: drop `n` 0.5 m stone boxes in a loose lattice
/// from 4 m above the ground at `at` (spawn commands; `round` turns the
/// lattice, so drops onto the last heap land unevenly): a windowed heavy
/// physics load for the walk-feel bench. Returns how many were made.
pub(crate) fn bench_drop(world: &mut World, at: glam::DVec3, n: u32, round: u32) -> u32 {
    let Some(stone) = demo_material(world, "bench objects", "stone") else {
        return 0;
    };
    let above = at.as_vec3() + Vec3::Y * 30.0;
    let Some(hit) = world
        .trace_world(Ray::new(above, Vec3::NEG_Y), 0.0, 80.0, 0)
        .hit
    else {
        log::warn!("bench objects: no ground at {at:.1}");
        return 0;
    };
    let ground = above + Vec3::NEG_Y * hit.t;
    let cube = lithium_core::object::pack_dense(|v| {
        if v.cmplt(IVec3::splat(STACK_BOX_VOXELS)).all() {
            stone
        } else {
            0
        }
    });
    let side = (n as f32).cbrt().ceil().max(1.0) as u32;
    let pitch = 0.62;
    let turn = glam::Quat::from_rotation_y(round as f32 * 0.7);
    let mut rng = Rng(0xB0B5 + round as u64);
    let mut made = 0;
    for k in 0..n {
        let (x, y, z) = (k % side, k / (side * side), (k / side) % side);
        let local = (Vec3::new(x as f32, 0.0, z as f32) - Vec3::splat((side - 1) as f32 * 0.5))
            .with_y(y as f32)
            * pitch;
        let centre = ground + turn * local + Vec3::Y * 4.0;
        let mut state = ObjectState::at(centre.as_dvec3(), IVec3::ZERO);
        state.rotation = glam::Quat::from_euler(
            glam::EulerRot::YXZ,
            rng.range(-0.5, 0.5),
            rng.range(-0.3, 0.3),
            rng.range(-0.3, 0.3),
        );
        let spawn = SpawnCommand {
            serial: world.allocate_object_serial(),
            shape: SpawnShape::Voxels(Box::new(cube.clone())),
            state: FixedState::from_state(&state),
        };
        match world.issue(CommandKind::Spawn(spawn)) {
            Ok(_) => made += 1,
            Err(e) => log::warn!("bench objects box {k}: {e}"),
        }
    }
    log::info!("bench objects: round {round}, {made} boxes at {ground:.1}");
    made
}

/// Height above the surface `--demo drop=D` drops its block from, metres.
const DROP_HEIGHT_M: f32 = 10.0;

/// `--demo drop=D`: spawn a 1 m stone block 10 m above the first
/// non-air voxel (ground or water) under the point `D` metres in front of
/// the camera, falling from rest; the caller's `--simulate` runs the
/// splash (water.md "Objects, players, blasts and water"). Returns
/// whether it was made.
pub(crate) fn demo_drop(world: &mut World, camera: &Camera, distance: f32) -> bool {
    let Some(stone) = demo_material(world, "demo drop", "stone") else {
        return false;
    };
    let at = camera.position.as_vec3() + flat_forward(camera) * distance;
    let vpm = lithium_core::consts::VOXELS_PER_METER as f32;
    let mut v = (at * vpm).floor().as_ivec3();
    for _ in 0..(64.0 * vpm) as i32 {
        if world.get_voxel(0, v) != 0 {
            break;
        }
        v.y -= 1;
    }
    let surface = (v.y + 1) as f32 / vpm;
    let block = lithium_core::object::pack_dense(|v| {
        if v.cmplt(IVec3::splat(16)).all() {
            stone
        } else {
            0
        }
    });
    let centre = Vec3::new(at.x, surface + DROP_HEIGHT_M, at.z);
    let spawn = SpawnCommand {
        serial: world.allocate_object_serial(),
        shape: SpawnShape::Voxels(Box::new(block)),
        state: FixedState::from_state(&ObjectState::at(centre.as_dvec3(), IVec3::ZERO)),
    };
    match world.issue(CommandKind::Spawn(spawn)) {
        Ok(_) => {
            log::info!(
                "demo drop: a 1 m stone block at {centre} over the surface at {surface:.2} m"
            );
            true
        }
        Err(e) => {
            log::warn!("demo drop: {e}");
            false
        }
    }
}

/// Sizes of the `--demo flotsam=N` pieces in level 0 voxels, in turn: a
/// half-metre box, a metre box, a 3 m raft (wider than the buoyancy's
/// one-plane limit, so it reads the waves per cell) and a beam.
const FLOTSAM: [IVec3; 4] = [
    IVec3::new(8, 8, 8),
    IVec3::new(16, 16, 16),
    IVec3::new(48, 6, 32),
    IVec3::new(40, 8, 8),
];

/// `--demo flotsam=N`: set `n` pieces of wood ([`FLOTSAM`]) on the water
/// 4-20 m in front of the camera (within 40 degrees of the view
/// direction, from a fixed seed; places without water are skipped), on
/// the waves' surface where the sea is up, and
/// simulate `seconds` (`--demo-seconds`) at the fixed step: floats on
/// the sea's waves. Returns how many were made.
pub(crate) fn demo_flotsam(
    world: &mut World,
    camera: &Camera,
    session: &mut Session,
    n: u32,
    seconds: f32,
) -> u32 {
    let Some(wood) = demo_material(world, "demo flotsam", "wood") else {
        return 0;
    };
    let vpm = lithium_core::consts::VOXELS_PER_METER as f32;
    let mut rng = Rng(0xF107 + n as u64);
    let f = flat_forward(camera);
    let mut made = 0;
    world.prepare_waves();
    for i in 0..n * 4 {
        if made == n {
            break;
        }
        let yaw = rng.range(-40.0, 40.0).to_radians();
        let at =
            camera.position.as_vec3() + glam::Quat::from_rotation_y(yaw) * f * rng.range(4.0, 20.0);
        let mut v = (at * vpm).floor().as_ivec3();
        for _ in 0..(64.0 * vpm) as i32 {
            if world.get_voxel(0, v) != 0 {
                break;
            }
            v.y -= 1;
        }
        if lithium_core::flow::liquid_at(world, v).is_none() {
            continue;
        }
        let size = FLOTSAM[made as usize % FLOTSAM.len()];
        let piece =
            lithium_core::object::pack_dense(|v| if v.cmplt(size).all() { wood } else { 0 });
        let rest = Vec3::new(at.x, (v.y + 1) as f32 / vpm, at.z);
        let y = lithium_core::sea::waves_over(world, rest.as_dvec3(), 0)
            .map_or(rest.y, |(s, _)| s.y / vpm);
        let centre = rest.with_y(y);
        let mut state = ObjectState::at(centre.as_dvec3(), IVec3::ZERO);
        state.rotation = glam::Quat::from_rotation_y(rng.range(0.0, std::f32::consts::TAU));
        let spawn = SpawnCommand {
            serial: world.allocate_object_serial(),
            shape: SpawnShape::Voxels(Box::new(piece)),
            state: FixedState::from_state(&state),
        };
        match world.issue(CommandKind::Spawn(spawn)) {
            Ok(_) => made += 1,
            Err(e) => log::warn!("demo flotsam piece {i}: {e}"),
        }
    }
    let report = session.simulate(world, seconds);
    for (id, o) in world.objects.iter() {
        let surface = lithium_core::sea::waves_over(world, o.state.position, 64)
            .map_or(f32::NAN, |(s, _)| s.y / vpm);
        log::debug!(
            "demo flotsam piece {}: at {:.2}, the surface at {surface:.2} m, v {:.2}",
            id.0,
            o.state.position,
            o.state.velocity
        );
    }
    log::info!(
        "demo flotsam: {made} pieces, {seconds} s simulated ({} steps) in {:.1} ms ({:.1} ms object physics), {} still moving",
        report.steps,
        report.ms,
        report.objects_ms,
        report.awake
    );
    made
}
