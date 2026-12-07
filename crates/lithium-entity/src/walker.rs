//! The default [`Controller`], [`Walker`] (unit c, characters.md §4):
//! walking with gravity, jumps, step climbing and object pushes as a box
//! swept through the voxels, swimming in liquids, gliding
//! ([`crate::glider`]) and free flight; the player's weight on the
//! objects it stands on (impulses the session applies at the step). Runs
//! inside the entity step, so a replay walks the same path.

use std::f32::consts::{PI, TAU};

use glam::{DVec3, Quat, Vec3};
use lithium_core::World;
use lithium_core::coords::clamp_to_world;
use lithium_core::sea::{SeaSurface, waves_over};
use lithium_core::session::Push;
use lithium_core::sweep::{Aabb, SKIN, SweepOptions, aabb_free, sweep_aabb};

use crate::config::PlayerConfig;
use crate::glider;
use crate::player::{Control, Controller, DT, MoveMode, VPM};

/// The default controller (see the module docs): the walking player of
/// ARCHITECTURE §9 at the fixed step.
#[derive(Debug, Clone, Copy, Default)]
pub struct Walker;

/// The box of a `config` player standing at `feet`.
pub fn player_box(config: &PlayerConfig, feet: DVec3) -> Aabb {
    Aabb::standing_at(feet, config.width_m, config.height_m)
}

impl Controller for Walker {
    fn step(&self, c: &mut Control<'_>) {
        let input = c.player.input;
        c.player.previous = c.transform.position;
        if input.mode != c.player.mode {
            c.player.mode = input.mode;
            c.player.body = None;
            c.player.vertical_speed = 0.0;
            c.player.on_ground = false;
            c.player.in_liquid = false;
            c.player.glider.open = false;
            c.player.glider.carry = Vec3::ZERO;
        }
        let before = c.transform.position;
        let space = glider::space_pressed(c.player);
        match c.player.mode {
            MoveMode::Fly => fly(c),
            MoveMode::Walk => {
                let opens = space && glider::can_open(c.player);
                if opens {
                    glider::open(c.player);
                } else if c.player.glider.open && (space || input.down) {
                    glider::close(c.player, false);
                }
                if c.player.glider.open {
                    glider::glide(c, input.sprint);
                } else {
                    walk(c);
                }
            }
        }
        c.player.velocity = ((c.transform.position - before) / DT as f64).as_vec3();
        // The body faces where the player looks, or the glider's nose (the
        // model's front is +z, the camera's -z).
        let heading = if c.player.glider.open {
            let nose = c.player.glider.attitude * Vec3::NEG_Z;
            (-nose.x).atan2(-nose.z)
        } else {
            input.yaw
        };
        c.transform.yaw = (heading + PI).rem_euclid(TAU);
    }
}

/// Free flight: along the look, the right and up, through everything,
/// kept inside the world's edge (`WORLD_LIMIT_M`).
fn fly(c: &mut Control<'_>) {
    let p = &c.config.walker;
    let i = c.player.input;
    let right = Quat::from_rotation_y(i.yaw) * Vec3::X;
    let dir = i.look() * i.forward as f32
        + right * i.right as f32
        + Vec3::Y * (i.up as i8 - i.down as i8) as f32;
    if dir != Vec3::ZERO {
        let speed = p.fly_mps * if i.sprint { p.fly_sprint_factor } else { 1.0 };
        let next = c.transform.position + (dir.normalize() * speed * DT).as_dvec3();
        c.transform.position = clamp_to_world(next);
    }
}

/// Share of the box's height, from the feet, of the point that decides
/// swimming (about the chest).
const SWIM_DEPTH: f32 = 0.35;

/// How far under the sea's waves a swimmer still feels them, level 0
/// voxels (8 m: [`lithium_core::sea::Sea::depth_fade`] has taken most of
/// a storm's motion by then).
const WAVE_DEPTH: i32 = 128;

/// Box `b`'s chest point, level 0 voxels.
fn chest(b: &Aabb) -> DVec3 {
    let mut mid = (b.min + b.max) * 0.5;
    mid.y = b.min.y + (b.max.y - b.min.y) * SWIM_DEPTH;
    b.anchor.as_dvec3() + (mid * VPM).as_dvec3()
}

/// Still water's surface under the sea's waves over point `q` (level 0
/// voxels), and the top voxel of the water at rest there
/// ([`waves_over`]).
fn waves_at(world: &World, q: DVec3) -> Option<(SeaSurface, i32)> {
    waves_over(world, q / VPM as f64, WAVE_DEPTH)
}

/// Whether the chest point `q` with the sea's surface `waves` over it is
/// in a liquid: under the drawn surface of a column that holds water;
/// without waves, in a flowing material or in moving water the world's
/// flow sampler knows there.
fn wet_at(world: &World, q: DVec3, waves: Option<&(SeaSurface, i32)>) -> bool {
    let mut v = q.floor().as_ivec3();
    if let Some((s, top)) = waves {
        if q.y >= s.y as f64 {
            return false;
        }
        v.y = v.y.min(*top);
    }
    lithium_core::flow::liquid_at(world, v).is_some()
}

/// Whether box `b` swims: its chest point is in a liquid (`wet_at`).
pub(crate) fn in_liquid(world: &World, b: &Aabb) -> bool {
    let q = chest(b);
    wet_at(world, q, waves_at(world, q).as_ref())
}

/// The velocity of the water at chest point `q` (level 0 voxels), m/s:
/// the flow there and, under the sea's waves, their motion (the
/// surface's rise whole, its to and fro by the pack's `push`), less the
/// deeper the chest lies.
fn water_velocity(world: &World, q: DVec3, waves: Option<&(SeaSurface, i32)>) -> Vec3 {
    let mut u = world
        .flow
        .velocity(world, q / VPM as f64)
        .unwrap_or(Vec3::ZERO);
    if let Some((s, _)) = waves {
        let push = world.waves.params().push;
        let fade = world.waves.depth_fade((s.y - q.y as f32).max(0.0) / VPM);
        u += Vec3::new(s.velocity.x * push, s.velocity.y, s.velocity.z * push) * fade;
    }
    u
}

/// Put a walking body down at the feet: pushed up (at most 4 m) until it
/// overlaps neither solid voxels nor other objects.
pub(crate) fn start(c: &mut Control<'_>) -> Aabb {
    let mut b = player_box(c.config, c.transform.position);
    for _ in 0..64 {
        if aabb_free(c.world, &b, true, c.sweep) {
            break;
        }
        b = b.offset(Vec3::Y / VPM);
    }
    c.player.vertical_speed = 0.0;
    c.player.on_ground = false;
    b.reanchored()
}

/// Walking and swimming: horizontal motion from the input relative to the
/// look heading, gravity or buoyancy, jumps, the sweep with step climbing
/// and the snap down a slope, then pushes for the objects in the way.
/// Holds still while a level 0 chunk the move touches is not loaded.
fn walk(c: &mut Control<'_>) {
    let p = c.config.walker;
    let i = c.player.input;
    let body = match c.player.body {
        Some(b) => b,
        None => start(c),
    };
    c.player.body = Some(body);
    let q = chest(&body);
    let waves = waves_at(c.world, q);
    let wet = wet_at(c.world, q, waves.as_ref());
    // The water takes a swimmer along; out of it that motion fades (at
    // once on the ground).
    let carried = if wet {
        water_velocity(c.world, q, waves.as_ref()) * p.water_carry
    } else {
        Vec3::ZERO
    };
    let ease = 1.0 - (-DT / p.swim_tau_s).exp();
    c.player.water += (carried - c.player.water) * ease;
    if c.player.on_ground && !wet {
        c.player.water = Vec3::ZERO;
    }
    let water = c.player.water;
    let fwd = Vec3::new(-i.yaw.sin(), 0.0, -i.yaw.cos());
    let right = Quat::from_rotation_y(i.yaw) * Vec3::X;
    let mut wish = fwd * i.forward as f32 + right * i.right as f32;
    if wish.length_squared() > 1.0 {
        wish = wish.normalize();
    }
    let base = if wet { p.swim_mps } else { p.speed_mps };
    let velocity = wish * base * if i.sprint { p.sprint_factor } else { 1.0 }
        + c.player.glider.carry
        + Vec3::new(water.x, 0.0, water.z);
    let mut vy = c.player.vertical_speed;
    if wet {
        let target = if i.up {
            p.swim_up_mps
        } else if i.down {
            -p.swim_up_mps
        } else {
            -p.sink_mps
        };
        // Through water that itself rises and falls.
        vy += (target + water.y - vy) * ease;
    } else {
        if i.up && c.player.on_ground {
            vy = p.jump_mps;
        }
        vy = (vy - p.gravity_mps2 * DT).max(-p.max_fall_mps);
    }
    let motion = Vec3::new(velocity.x * DT, vy * DT, velocity.z * DT);
    let step = p.step_voxels();
    let climbs = c.player.on_ground || wet;
    let options = SweepOptions {
        step_height: if climbs { step as f32 / VPM } else { 0.0 },
        objects: true,
    };
    if sweep_aabb(c.world, body, motion, options, c.sweep).is_err() {
        return;
    }
    let mut on_ground = c.sweep.landed(motion);
    if c.player.on_ground && !wet && !i.up && !on_ground && snap_down(c, step) {
        on_ground = true;
    }
    c.player.vertical_speed = vy;
    c.player.on_ground = on_ground;
    if c.sweep.blocked[1] {
        c.player.vertical_speed = 0.0;
    }
    let b = c.sweep.aabb.reanchored();
    c.player.body = Some(b);
    c.player.in_liquid = in_liquid(c.world, &b);
    c.transform.position = b.feet_world();
    glider::fade_carry(c.player, c.config.glider.carry_tau_s, c.sweep.blocked);
    push(c, velocity, p.push_n);
    if on_ground && !wet {
        weigh(c, p.mass_kg);
    }
}

/// Real gravity, m/s^2: the player's weight on what it stands on (the
/// walker's own gravity is a feel setting).
const WEIGHT_G: f32 = 9.81;

/// Put the player's weight on the objects it stands on: `mass_kg` times
/// [`WEIGHT_G`] for a step, shared by the floor contacts the sweep found
/// on objects, at their points. Inside the step, so a replay weighs the
/// same.
pub(crate) fn weigh(c: &mut Control<'_>, mass_kg: f32) {
    let floors = c
        .sweep
        .contacts
        .iter()
        .filter(|ct| ct.normal.y > 0.0)
        .count();
    if floors == 0 || mass_kg <= 0.0 {
        return;
    }
    let share = mass_kg * WEIGHT_G * DT / floors as f32;
    for k in 0..c.sweep.contacts.len() {
        let ct = c.sweep.contacts[k];
        if ct.normal.y > 0.0 {
            c.pushes.push(Push::Impulse {
                serial: ct.serial,
                impulse: Vec3::NEG_Y * share,
                point: ct.point,
            });
        }
    }
}

/// A grounded player who just walked off an edge: sweep down by one step
/// from where the move ended and keep the result if a floor was within
/// reach, so the step-up stays armed on the way down a slope.
fn snap_down(c: &mut Control<'_>, step: i32) -> bool {
    let s = &mut *c.sweep;
    let after = s.aabb;
    let blocked = s.blocked;
    let contacts = std::mem::take(&mut s.contacts);
    let drop = Vec3::NEG_Y * ((step as f32 + 0.5) / VPM + SKIN);
    let options = SweepOptions {
        step_height: 0.0,
        objects: true,
    };
    let snapped = sweep_aabb(c.world, after, drop, options, s).is_ok() && s.blocked[1];
    if !snapped {
        s.aabb = after;
    }
    s.blocked = [blocked[0], blocked[1] || snapped, blocked[2]];
    s.contacts = contacts;
    snapped
}

/// Push every object that stopped a horizontal move: an impulse along the
/// move that would bring the object's surface up to the player's speed,
/// at most `push_n * dt`, at the blocking cells' centre. Inside the step,
/// so a replay pushes the same.
pub(crate) fn push(c: &mut Control<'_>, velocity: Vec3, push_n: f32) {
    for k in 0..c.sweep.contacts.len() {
        let ct = c.sweep.contacts[k];
        if ct.normal.y != 0.0 {
            continue;
        }
        let dir = -ct.normal;
        let speed = velocity.dot(dir);
        let Some(o) = c.world.object(ct.serial) else {
            continue;
        };
        if speed <= 0.0 {
            continue;
        }
        let r = (ct.point - o.state.position).as_vec3();
        let surface = (o.state.velocity + o.state.angular_velocity.cross(r)).dot(dir);
        let impulse = (o.mass * (speed - surface)).min(push_n * DT);
        if impulse > 0.0 {
            c.pushes.push(Push::Impulse {
                serial: ct.serial,
                impulse: dir * impulse,
                point: ct.point,
            });
        }
    }
}
