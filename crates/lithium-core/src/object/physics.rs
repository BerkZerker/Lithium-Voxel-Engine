//! Rigid-body motion of objects against the world and each other
//! (ARCHITECTURE §4.8): deterministic, CPU, fixed 1/120 s steps driven by
//! the world clock ([`crate::session::Session`] decides how many steps a
//! frame runs).
//!
//! Each step works on a copy of every object (`body`) in **serial
//! order**, so nothing depends on slot reuse:
//!
//! 1. Sleeping objects count rest steps and, every
//!    `SUPPORT_CHECK_STEPS`, check that something (ground or another
//!    object) is still under them; awake objects move only while every
//!    chunk of their box is loaded (`distance.rs`).
//! 2. Gravity and the environment's forces ([`forces`]: the
//!    [`ExternalForces`] hook, wind drag and the water forces) on every
//!    awake object. Contacts (`contacts`): up to
//!    [`MAX_SURFACE_SAMPLES`](super::MAX_SURFACE_SAMPLES) surface voxels of
//!    each moving object against the level 0 voxels (foliage such as
//!    grass blades, flowers and leaves does not collide), and, for every
//!    pair whose world boxes overlap, each object's samples against the
//!    other's grid. A sample inside a solid voxel is a contact whose
//!    normal is the axis (of the world or of the other grid) with the
//!    shortest way out and whose depth is that distance.
//! 3. Sequential impulses over all contacts at once (`solver`),
//!    warm-started from last step's impulses matched by (object serial,
//!    other serial, sample index); restitution, Coulomb friction (both
//!    from the two materials touching, `Surfaces`), a box inertia tensor. Sleeping and frozen objects are immovable.
//!    A sleeping object struck by a moving one wakes and joins the solve.
//! 4. Push-out along the mean penetration, semi-implicit Euler, sleep.
//!
//! A slow object in contact falls asleep and is only checked for lost
//! support; one asleep long enough is proposed for stamping back into the
//! world ([`ObjectPhysics::proposals`]). Timers count whole steps, never
//! seconds of wall time. Physics runs in the loaded level 0 window, never
//! by the coarse levels (`physics/distance.rs`): outside it an object,
//! asleep or awake, is frozen with its counters and velocity held until
//! the window loads its chunks again. Only awake objects below the
//! world-absolute [`PhysicsSettings::fall_limit_y`] are deleted; sleeping
//! and frozen objects never are.

use glam::{Mat3, Quat, Vec3};

use super::{ObjectId, VoxelObject};
use crate::clock::{STEP_SECONDS, steps_from_seconds};
use crate::world::World;

mod body;
mod box_box;
#[cfg(test)]
mod box_box_tests;
mod broad;
mod contacts;
pub(crate) mod distance;
#[cfg(test)]
mod edit_tests;
pub mod forces;
mod islands;
#[cfg(test)]
mod material_tests;
mod narrow;
mod profile;
mod reduce;
mod solver;
#[cfg(test)]
mod tests;
mod voxels;

use body::{Body, Role};
use broad::BroadPhase;
pub(crate) use contacts::ContactKey;
use contacts::{Colliders, Contact, Surfaces, supported_by_body, supported_by_world};
use islands::Islands;
use narrow::{Narrow, Scene};
pub(crate) use solver::{WarmCache, WarmStart};

pub use forces::{ExternalForces, Forces, WindDrag, Wrench};
use profile::{Lap, phase};
pub use profile::{PHASES, StepProfile};

/// Fixed physics time step (seconds): one world clock step.
pub const PHYSICS_DT: f32 = STEP_SECONDS;
/// Impulse iterations per step.
const SOLVER_ITERATIONS: usize = 8;
/// Below these speeds (m/s, rad/s) an object in contact counts as still.
const SLEEP_LINEAR: f32 = 0.12;
const SLEEP_ANGULAR: f32 = 0.25;
/// Default [`PhysicsSettings::sleep_after`]: steps still before falling
/// asleep (0.4 s).
pub const DEFAULT_SLEEP_STEPS: u32 = 48;
/// Sleeping objects re-check their support this often (steps).
const SUPPORT_CHECK_STEPS: u32 = 30;
/// A sleeping object wakes at a support check when the liquid at its
/// centre flows faster than this, m/s ([`crate::flow`]).
pub const FLOW_WAKE_M_S: f32 = 0.25;
/// Angular speed cap (rad/s).
const MAX_ANGULAR: f32 = 40.0;
/// Velocity damping per second (linear always, angular while touching).
const LINEAR_DAMPING: f32 = 0.05;
const CONTACT_ANGULAR_DAMPING: f32 = 2.0;
/// Default [`PhysicsSettings::fall_limit_y`] (metres): far below any
/// generated terrain (caves stop at -60 m).
pub const DEFAULT_FALL_LIMIT_Y: f64 = -4096.0;
/// Default [`PhysicsSettings::stamps_per_step`]: about 2 ms of stamps
/// (a masonry brick stamps in about 0.03 ms).
pub const DEFAULT_STAMPS_PER_STEP: u32 = 64;
/// Default [`PhysicsSettings::warm_start`].
pub const DEFAULT_WARM_START: f32 = 1.0;

/// Physics tunables.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsSettings {
    /// Gravity, m/s^2.
    pub gravity: Vec3,
    /// Coefficient of restitution of contacts on materials that set none
    /// ([`crate::destruct::MaterialPhysics::restitution`]; a material's
    /// own value wins).
    pub restitution: f32,
    /// Coulomb friction coefficient of contacts on materials that set
    /// none ([`crate::destruct::MaterialPhysics::friction`]; a material's
    /// own value wins).
    pub friction: f32,
    /// Propose stamping an object back into the world after it slept
    /// this many steps (`None`: never), so the set of moving objects
    /// stays small. Default 600 (5 s).
    pub stamp_after: Option<u32>,
    /// World height (metres) below which awake objects count as fallen
    /// out of the world and are deleted. World-absolute, so moving the
    /// camera never deletes anything; a game with a void under its world
    /// raises it.
    pub fall_limit_y: f64,
    /// Fraction of last step's contact impulses each recurring contact
    /// starts from (warm starting, 0 turns it off). Resting contacts and
    /// stacks settle in fewer iterations with less jitter. Default 1 (all of it).
    pub warm_start: f32,
    /// Steps an object must be still while touching something before it
    /// falls asleep (`None`: never sleeps). Default 48 (0.4 s).
    pub sleep_after: Option<u32>,
    /// Most stamps the session issues in one step: when more are due, the
    /// lowest serials go first and the rest wait a step, so a rubble
    /// field of thousands of pieces falling asleep together stamps over a
    /// few steps instead of one long one. Stamps refused (over ground
    /// that is not loaded) do not count. Default
    /// [`DEFAULT_STAMPS_PER_STEP`].
    pub stamps_per_step: u32,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self {
            gravity: Vec3::new(0.0, -9.81, 0.0),
            restitution: 0.2,
            friction: 0.6,
            stamp_after: Some(steps_from_seconds(5.0)),
            fall_limit_y: DEFAULT_FALL_LIMIT_Y,
            warm_start: DEFAULT_WARM_START,
            sleep_after: Some(DEFAULT_SLEEP_STEPS),
            stamps_per_step: DEFAULT_STAMPS_PER_STEP,
        }
    }
}

/// What one [`crate::session::Session`] update did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PhysicsReport {
    /// Fixed steps taken.
    pub steps: u32,
    /// Objects stamped back into the world.
    pub stamped: u32,
    /// Objects deleted after falling out of the world.
    pub removed: u32,
    /// Objects that shed their generated foliage where they struck
    /// something.
    pub shed: u32,
    /// Objects awake after the update.
    pub awake: u32,
    /// CPU time of the update (ms): the object physics, the tick
    /// system's ticks and substeps, the commands.
    pub ms: f32,
    /// CPU time of the object physics steps alone (ms), part of `ms`.
    pub objects_ms: f32,
}

/// Something physics asks the authority to do to an object; the
/// authority turns it into a command (`crate::session::Session`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Proposal {
    /// Asleep long enough: stamp it back into the world at its pose.
    Stamp(ObjectId),
    /// Awake below [`PhysicsSettings::fall_limit_y`]: delete it.
    Despawn(ObjectId),
    /// Holding generated foliage, it struck something faster than
    /// [`IMPACT_SPEED`]: shed it.
    Shed(ObjectId),
}

/// Moves every object of a world by fixed steps. Holds the solver's
/// scratch buffers; the warm-start cache is world state
/// (`World::contact_warm`), so a fresh `ObjectPhysics` on a world goes on
/// from its last step's contact impulses.
#[derive(Debug, Clone, Default)]
pub struct ObjectPhysics {
    /// Tunables.
    pub settings: PhysicsSettings,
    /// Forces from the environment on awake objects (wind drag by
    /// default; [`forces`]).
    pub forces: Forces,
    bodies: Vec<Body>,
    broad: BroadPhase,
    near: Vec<u32>,
    contacts: Vec<Contact>,
    narrow: Narrow,
    islands: Islands,
    park: Vec<ObjectId>,
    /// This step's hardest contact per body (presentation: the world's
    /// observer, [`crate::observe::Impact`]).
    impacts: Vec<crate::observe::Impact>,
    /// This step's objects holding generated foliage that struck
    /// something ([`Proposal::Shed`]; authority state, unlike `impacts`).
    struck: Vec<ObjectId>,
    /// Time per step phase (recorded with the `bench-objects` feature).
    profile: StepProfile,
}

/// Approach speed (m/s along the contact normal) above which a contact is
/// reported as an impact to the world's observer (sound).
pub const IMPACT_SPEED: f32 = 1.0;

impl ObjectPhysics {
    /// Physics with `settings`.
    pub fn new(settings: PhysicsSettings) -> Self {
        Self {
            settings,
            ..Default::default()
        }
    }

    /// One fixed step of every object at the world's current clock step
    /// (the caller advances the clock). See the module docs for the
    /// order.
    pub fn step(&mut self, world: &mut World) {
        let mut lap = Lap::start();
        self.struck.clear();
        self.park_and_restore(world);
        lap.lap(&mut self.profile, phase::PARK);
        if world.objects.is_empty() {
            world.contact_warm.clear();
            return;
        }
        let colliders = Colliders::of(world);
        let s = self.settings;
        let dt = PHYSICS_DT;
        self.gather(world);
        lap.lap(&mut self.profile, phase::GATHER);
        self.broad.reset();
        if self.bodies.iter().any(|b| b.role == Role::Dynamic) {
            self.broad.ensure(&self.bodies);
        }
        lap.lap(&mut self.profile, phase::BROAD);
        self.rest_and_support(world, &colliders);
        lap.lap(&mut self.profile, phase::SUPPORT);
        for b in self.bodies.iter_mut() {
            if b.role == Role::Dynamic {
                b.v += s.gravity * dt;
            }
        }
        self.apply_forces(world, dt);
        let surfaces = Surfaces::of(world, s.friction, s.restitution);
        lap.lap(&mut self.profile, phase::FORCES);
        self.wake_struck(world, &colliders, &surfaces);
        lap.lap(&mut self.profile, phase::WAKE);
        let mut narrow = std::mem::take(&mut self.narrow);
        let mut contacts = std::mem::take(&mut self.contacts);
        narrow.find_contacts(&self.scene(world, &colliders, &surfaces), &mut contacts);
        (self.narrow, self.contacts) = (narrow, contacts);
        lap.lap(&mut self.profile, phase::CONTACTS);
        if world.observe.wants_impacts() {
            self.note_impacts(world);
        }
        self.note_struck(world);
        Lap::count(
            &mut self.profile,
            self.contacts.len(),
            self.bodies
                .iter()
                .filter(|b| b.role == Role::Dynamic)
                .count(),
        );
        self.islands.solve(
            &mut self.bodies,
            &mut self.contacts,
            &world.contact_warm,
            s.warm_start,
            SOLVER_ITERATIONS,
        );
        solver::push_out(&mut self.bodies, &self.contacts);
        lap.lap(&mut self.profile, phase::SOLVE);
        for b in self.bodies.iter_mut().filter(|b| b.role == Role::Dynamic) {
            if b.touching > 0 {
                b.position += b.push.as_dvec3();
                b.w *= 1.0 / (1.0 + CONTACT_ANGULAR_DAMPING * dt);
            }
            integrate(b, dt);
            let still = !b.moving(SLEEP_LINEAR, SLEEP_ANGULAR);
            if still && b.touching > 0 {
                b.still_steps += 1;
                if s.sleep_after.is_some_and(|n| b.still_steps >= n) {
                    b.sleeping = true;
                    b.rest_steps = 0;
                    b.v = Vec3::ZERO;
                    b.w = Vec3::ZERO;
                }
            } else {
                b.still_steps = 0;
            }
        }
        world.contact_warm.store(&self.contacts);
        self.write_back(world);
        for i in self.impacts.drain(..) {
            world.observe.record_impact(i);
        }
        lap.lap(&mut self.profile, phase::FINISH);
    }

    /// Time per step phase, summed over steps (all zero unless built with
    /// the bench-only `bench-objects` feature).
    pub fn profile(&self) -> &StepProfile {
        &self.profile
    }

    /// The objects holding generated foliage
    /// ([`crate::object::VoxelObject::leaves`]) on either side of a
    /// contact approaching faster than [`IMPACT_SPEED`] this step, in id
    /// order.
    fn note_struck(&mut self, world: &World) {
        if !world.objects.iter().any(|(_, o)| o.leaves) {
            return;
        }
        let point = |i: u32, r: Vec3| {
            let b = &self.bodies[i as usize];
            b.v + b.w.cross(r)
        };
        for c in &self.contacts {
            let vb = if c.b == body::WORLD {
                Vec3::ZERO
            } else {
                point(c.b, c.rb)
            };
            if -(point(c.a, c.ra) - vb).dot(c.n) < IMPACT_SPEED {
                continue;
            }
            for i in [c.a, c.b] {
                if i == body::WORLD {
                    continue;
                }
                let id = ObjectId(self.bodies[i as usize].slot);
                if world.objects.get(id).is_some_and(|o| o.leaves) {
                    self.struck.push(id);
                }
            }
        }
        self.struck.sort_unstable();
        self.struck.dedup();
    }

    /// The hardest contact of each body this step, if it approaches
    /// faster than [`IMPACT_SPEED`] (presentation only: never read by
    /// the solver).
    fn note_impacts(&mut self, world: &World) {
        self.impacts.clear();
        let mut best: Option<(u32, f32, usize)> = None;
        let flush = |best: Option<(u32, f32, usize)>, out: &mut Vec<crate::observe::Impact>| {
            let Some((a, speed, ci)) = best else {
                return;
            };
            let c = &self.contacts[ci];
            let b = &self.bodies[a as usize];
            let p = b.position + c.ra.as_dvec3();
            let material = if c.b == body::WORLD {
                // The voxel just behind the contact, probed in the frame
                // of the nearest anchor lattice point (in absolute f32
                // the 3 cm step fell below the spacing).
                let a = crate::coords::lattice_anchor(p);
                let rel = crate::coords::offset_from(p, a);
                let v = ((rel - c.n * 0.03) * crate::consts::VOXELS_PER_METER as f32)
                    .floor()
                    .as_ivec3()
                    + a;
                world.get_voxel(0, v)
            } else {
                0
            };
            out.push(crate::observe::Impact {
                serial: b.serial,
                position: p,
                speed,
                material,
                step: world.clock.step,
            });
        };
        let mut out = std::mem::take(&mut self.impacts);
        for (ci, c) in self.contacts.iter().enumerate() {
            let va = {
                let b = &self.bodies[c.a as usize];
                b.v + b.w.cross(c.ra)
            };
            let vb = if c.b == body::WORLD {
                Vec3::ZERO
            } else {
                let b = &self.bodies[c.b as usize];
                b.v + b.w.cross(c.rb)
            };
            let approach = -(va - vb).dot(c.n);
            if approach < IMPACT_SPEED {
                continue;
            }
            match best {
                Some((a, s, _)) if a == c.a => {
                    if approach > s {
                        best = Some((a, approach, ci));
                    }
                }
                _ => {
                    flush(best, &mut out);
                    best = Some((c.a, approach, ci));
                }
            }
        }
        flush(best, &mut out);
        self.impacts = out;
    }

    /// Bring back parked objects the level 0 window holds again or whose
    /// chunks are loaded, then park objects whose centre is outside the
    /// window, whose chunks are not all loaded and that are asleep or
    /// frozen, so they stop holding slots ([`super::far`]).
    fn park_and_restore(&mut self, world: &mut World) {
        world.restore_far_objects();
        if world.objects.is_empty() {
            return;
        }
        self.park.clear();
        for (id, o) in world.objects.iter() {
            let far = !world.in_level0_window(o.state.position);
            if far
                && (o.sleeping || !moves(world, o))
                && !distance::inside(world, distance::object_chunks(o))
            {
                self.park.push(id);
            }
        }
        for &id in &self.park {
            world.park_object(id);
        }
    }

    /// The [`Forces`] on every awake dynamic body: their
    /// wrench, evaluated against the world at the step's start, changes
    /// the body's velocities by `F/m dt` and `I^-1 tau dt`.
    fn apply_forces(&mut self, world: &World, dt: f32) {
        if self.forces.is_empty() {
            return;
        }
        for b in self.bodies.iter_mut() {
            if b.role == Role::Static {
                continue;
            }
            let Some(o) = world.objects.get(ObjectId(b.slot)) else {
                continue;
            };
            let w = self.forces.wrench(world, o);
            if w == Wrench::ZERO {
                continue;
            }
            b.v += w.force * (dt / o.mass);
            let inv_i = b.rot * Mat3::from_diagonal(o.inv_inertia) * b.inv_rot;
            b.w += inv_i * w.torque * dt;
        }
    }

    /// Copy every object into `bodies`, in serial order, with its role.
    fn gather(&mut self, world: &World) {
        self.bodies.clear();
        for (id, o) in world.objects.iter() {
            let role = if o.sleeping || !moves(world, o) {
                Role::Static
            } else {
                Role::Dynamic
            };
            self.bodies.push(Body::of(id.0, o, role));
        }
        self.bodies.sort_unstable_by_key(|b| b.serial);
    }

    /// Sleeping objects inside the loaded window count a rest step and,
    /// every [`SUPPORT_CHECK_STEPS`], wake if nothing is under them any
    /// more. The checks are staggered by serial (an object checks when
    /// the step plus its serial is a multiple), so a field of sleepers
    /// costs the same every step instead of all at once. Asleep outside
    /// the loaded window (some chunk of its box not loaded): frozen, its
    /// counters held, never deleted.
    fn rest_and_support(&mut self, world: &World, colliders: &Colliders) {
        for i in 0..self.bodies.len() {
            let b = &self.bodies[i];
            if !b.sleeping || !distance::inside(world, distance::body_chunks(b)) {
                continue;
            }
            let check = world
                .clock
                .step
                .wrapping_add(b.serial)
                .is_multiple_of(SUPPORT_CHECK_STEPS as u64);
            let lost = check && {
                let samples = samples_of(world, b);
                !supported_by_world(world, colliders, b, samples) && {
                    self.broad.ensure(&self.bodies);
                    let (bodies, broad) = (&self.bodies, &self.broad);
                    !supported_by_body(world, colliders, bodies, broad, i, samples, &mut self.near)
                }
            };
            // Water flowing past wakes it (the flow drags it).
            let swept = check
                && world
                    .flow
                    .velocity(world, b.position)
                    .is_some_and(|v| v.length_squared() > FLOW_WAKE_M_S * FLOW_WAKE_M_S);
            let b = &mut self.bodies[i];
            b.rest_steps = b.rest_steps.saturating_add(1);
            if lost || swept {
                b.wake = true;
            }
        }
    }

    /// The step's read-only inputs for the contact search.
    fn scene<'a>(
        &'a self,
        world: &'a World,
        colliders: &'a Colliders,
        surfaces: &'a Surfaces,
    ) -> Scene<'a> {
        Scene {
            world,
            colliders,
            surfaces,
            bodies: &self.bodies,
            broad: &self.broad,
        }
    }

    /// A sleeping body that a moving body strikes this step (their boxes
    /// overlap and they touch, [`Narrow::find_struck`]) wakes at once and
    /// takes part in this step's solve, so the blow moves it. A body
    /// settling slower than the sleep thresholds does not disturb what it
    /// lands on. A sleeping body outside the loaded window stays put
    /// (frozen).
    fn wake_struck(&mut self, world: &World, colliders: &Colliders, surfaces: &Surfaces) {
        let mut narrow = std::mem::take(&mut self.narrow);
        narrow.find_struck(&self.scene(world, colliders, surfaces));
        let gravity = self.settings.gravity * PHYSICS_DT;
        for &j in &narrow.struck {
            let o = &self.bodies[j as usize];
            let Some(obj) = world.objects.get(ObjectId(o.slot)) else {
                continue;
            };
            if distance::inside(world, distance::object_chunks(obj)) {
                let mut woken = Body::of(o.slot, obj, Role::Dynamic);
                woken.sleeping = false;
                woken.still_steps = 0;
                woken.rest_steps = 0;
                woken.v += gravity;
                self.bodies[j as usize] = woken;
            }
        }
        self.narrow = narrow;
    }

    /// Write the bodies back into their objects.
    fn write_back(&self, world: &mut World) {
        for b in &self.bodies {
            let Some(o) = world.objects.get_mut(ObjectId(b.slot)) else {
                continue;
            };
            if b.role != Role::Static {
                o.state.position = b.position;
                o.state.rotation = b.rotation;
                o.state.velocity = b.v;
                o.state.angular_velocity = b.w;
            }
            o.sleeping = b.sleeping && !b.wake;
            o.still_steps = if b.wake { 0 } else { b.still_steps };
            o.rest_steps = if b.wake { 0 } else { b.rest_steps };
        }
    }

    /// What should happen to objects now: fallen objects (awake and
    /// below [`PhysicsSettings::fall_limit_y`]) to delete, in id order,
    /// then the last step's struck objects holding generated foliage to
    /// shed, in id order, then rested ones (asleep for [`PhysicsSettings::stamp_after`]
    /// steps) to stamp, in id order, or in serial order when more than
    /// [`PhysicsSettings::stamps_per_step`] are due (the session issues
    /// that many). `out` is cleared first.
    pub fn proposals(&self, world: &World, out: &mut Vec<Proposal>) {
        out.clear();
        let floor = self.settings.fall_limit_y;
        let after = self.settings.stamp_after;
        for (id, o) in world.objects.iter() {
            if !o.sleeping && o.state.position.y < floor {
                out.push(Proposal::Despawn(id));
            }
        }
        out.extend(self.struck.iter().map(|&id| Proposal::Shed(id)));
        let first = out.len();
        for (id, o) in world.objects.iter() {
            if o.sleeping && after.is_some_and(|a| o.rest_steps >= a) {
                out.push(Proposal::Stamp(id));
            }
        }
        let cap = self.settings.stamps_per_step as usize;
        if out.len() - first > cap {
            let serial = |p: &Proposal| match p {
                Proposal::Stamp(id) | Proposal::Despawn(id) | Proposal::Shed(id) => {
                    world.objects.get(*id).map_or(u64::MAX, |o| o.serial)
                }
            };
            out[first..].sort_unstable_by_key(serial);
        }
    }
}

/// The surface samples of body `b`'s object.
fn samples_of<'w>(world: &'w World, b: &Body) -> &'w [Vec3] {
    world
        .objects
        .get(ObjectId(b.slot))
        .map_or(&[], |o| o.shape.samples.as_slice())
}

/// Whether awake object `o` moves this step: every chunk of its box is
/// loaded ([`distance`]). Otherwise it is frozen until they load.
fn moves(world: &World, o: &VoxelObject) -> bool {
    distance::inside(world, distance::object_chunks(o))
}

/// Damping, the angular speed cap and semi-implicit Euler for one step.
fn integrate(b: &mut Body, dt: f32) {
    b.v *= 1.0 / (1.0 + LINEAR_DAMPING * dt);
    b.w = b.w.clamp_length_max(MAX_ANGULAR);
    b.position += (b.v * dt).as_dvec3();
    let w = b.w;
    let dq = Quat::from_xyzw(w.x, w.y, w.z, 0.0) * b.rotation * (0.5 * dt);
    b.rotation = (b.rotation + dq).normalize();
}
