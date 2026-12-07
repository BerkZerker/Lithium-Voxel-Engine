//! The particle system (`docs/systems/destruction.md`, "Falling remnants"):
//! one presentation store for everything that flies and is not part of the
//! world (nothing here is saved, hashed or replayed).
//!
//! - **Remnants.** The voxels a destroy event or a burn-out settle
//!   removed because nothing held them ([`lithium_core::observe::RemnantBatch`], read from the
//!   world's observer) fall as spinning cubes, thrown out of a blast's
//!   crater, bounce, and on landing either lie for a while and vanish or,
//!   for materials the pack's deposit table names, ask the world to stamp
//!   a voxel ([`Particles::take_deposit`], a `CommandKind::Deposit` the
//!   client issues).
//! - **Chips.** The voxels a digging tool broke (`tools.toml` `broken =
//!   "particles"`, [`lithium_core::observe::ChipBatch`]) are gone from
//!   the world; a sample of them is knocked out of the face as small
//!   tumbling cubes of their materials, thrown back toward the tool,
//!   with a puff of dust. They bounce, lie a moment and vanish: nothing
//!   lands as voxels.
//! - **Leaves.** In wind, voxels around the camera are probed for leaves
//!   with air below them; each found sheds a leaf plate that rides the wind
//!   down, turning. Foliage no wood holds any more (`lithium_core::foliage`)
//!   falls the same way: a share of the voxels the world removed
//!   ([`ParticleSources::leaves`]) become plates where they hung. A landed
//!   leaf lies a few seconds and goes (no litter).
//! - **Dust.** Hard impacts of debris objects and blasts raise short-lived
//!   tumbling cubes of the struck material's colour; reactions puff steam
//!   the same way.
//!
//! Water spray is handled on the GPU (`passes/spray/water.rs` in the
//! renderer).
//! [`Particles::points`] hands the renderer one list ([`ParticlePoint`]);
//! the spray pass draws it.
//!
//! Each source has its file (`remnants.rs`, `chips.rs`, `leaves.rs`,
//! `dust.rs`: what it spawns); the flight, landing and the renderer's
//! list are here.

mod chips;
mod dust;
mod leaves;
mod remnants;
mod settings;

use glam::{DVec3, IVec3, Quat, Vec3};
use lithium_core::World;
use lithium_core::command::DepositCommand;
use lithium_core::materials::{FLAG_TREE, MaterialRegistry};
use lithium_core::observe::ParticleSources;
use lithium_core::particle::{ParticlePoint, ParticleShape};
use lithium_core::wind::WindSampler;

pub use settings::{
    ChipSettings, DustSettings, LeafSettings, MAX_PARTICLES, ParticleFileError, ParticleSettings,
    RemnantSettings, SteamSettings,
};

use crate::water::config::GRAVITY;

/// Level 0 voxels per metre.
const VPM: f32 = lithium_core::consts::VOXELS_PER_METER as f32;
/// Speed below which a particle touching the ground comes to rest,
/// voxels per second.
const REST_SPEED: f32 = 2.0;
/// Most voxels a particle crosses per substep of its motion.
const MAX_SUBSTEPS: f32 = 16.0;
/// Most leaf probes per frame.
const MAX_PROBES: u32 = 8192;
/// A plate's thickness over its edge.
const PLATE_THICKNESS: f32 = 0.25;

/// What a particle is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Remnant,
    Chip,
    Leaf,
    Dust,
    Steam,
}

/// One voxel particle.
#[derive(Debug, Clone, Copy)]
struct Bit {
    /// Centre, global level 0 voxels.
    pos: Vec3,
    /// Voxels per second.
    vel: Vec3,
    rot: Quat,
    /// Axis times rate, radians per second.
    spin: Vec3,
    /// Edge, voxels.
    size: f32,
    /// Seconds left (flying: its life; resting: the rest).
    life: f32,
    resting: bool,
    color: [f32; 3],
    kind: Kind,
    /// What it stamps on landing (0: nothing).
    deposit: u8,
    /// Falls through tree foliage: a detached leaf, which would otherwise
    /// land on the part of its crown still hanging and lie there instead of
    /// reaching the ground.
    sift: bool,
}

/// Per-material lookups, built once from the registry.
#[derive(Debug, Clone)]
struct Tables {
    color: Vec<[f32; 3]>,
    deposit: [u8; 256],
    /// Sheds leaves: tree foliage.
    leafy: [bool; 256],
    /// Tree wood: a tool striking it shakes leaves loose.
    wood: [bool; 256],
    /// Liquid: a particle that enters it is gone.
    liquid: [bool; 256],
}

impl Tables {
    fn new(materials: &MaterialRegistry, s: &ParticleSettings) -> Result<Self, ParticleFileError> {
        let mut deposit = [0u8; 256];
        let id = |name: &str| {
            materials.id_of(name).ok_or_else(|| {
                ParticleFileError::Invalid(format!("deposit: no material named {name:?}"))
            })
        };
        for (from, to) in &s.remnants.deposit {
            deposit[id(from)? as usize] = id(to)?;
        }
        let mut leafy = [false; 256];
        let mut wood = [false; 256];
        let mut liquid = [false; 256];
        let mut color = vec![[0.5; 3]; 256];
        for m in 1..=255u8 {
            let i = m as usize;
            let g = materials.get(m);
            color[i] = g.albedo;
            leafy[i] = g.flags & FLAG_TREE != 0 && !materials.physics(m).supports;
            wood[i] = g.flags & FLAG_TREE != 0 && materials.physics(m).supports;
            liquid[i] = materials.flows(m);
        }
        Ok(Self {
            color,
            deposit,
            leafy,
            wood,
            liquid,
        })
    }
}

/// Per-frame counts (bench and the HUD).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ParticleStats {
    /// Remnants alive.
    pub remnants: u32,
    /// Digging chips alive.
    pub chips: u32,
    /// Leaves alive.
    pub leaves: u32,
    /// Dust puffs alive.
    pub dust: u32,

    /// Voxels asked to be stamped since the start.
    pub deposited: u64,
    /// Wall milliseconds of the last step.
    pub ms: f32,
}

/// The particle store (see the module docs).
#[derive(Debug)]
pub struct Particles {
    settings: ParticleSettings,
    tables: Tables,
    bits: Vec<Bit>,
    fresh: Vec<Bit>,
    sources: ParticleSources,
    landed: Vec<(IVec3, u8)>,
    frame: u64,
    carry: f32,
    stats: ParticleStats,
    /// The level 0 voxel every position is measured from
    /// ([`lithium_core::particle::presentation_anchor`] of the camera).
    anchor: IVec3,
}

/// A uniform draw in `[0, 1)` from bits `b..b + 16` of `h`.
#[inline]
fn unit(h: u64, b: u32) -> f32 {
    ((h >> b) & 0xFFFF) as f32 / 65536.0
}

/// A random unit vector from `h`.
fn direction(h: u64) -> Vec3 {
    let z = unit(h, 0) * 2.0 - 1.0;
    let a = unit(h, 16) * std::f32::consts::TAU;
    let r = (1.0 - z * z).max(0.0).sqrt();
    Vec3::new(r * a.cos(), z, r * a.sin())
}

/// A random orientation from `h`.
fn orientation(h: u64) -> Quat {
    Quat::from_axis_angle(direction(h), unit(h, 32) * std::f32::consts::TAU)
}

fn tint(c: [f32; 3], h: u64) -> [f32; 3] {
    let k = 0.88 + 0.24 * unit(h, 48);
    [c[0] * k, c[1] * k, c[2] * k]
}

impl Particles {
    /// A store with `settings`, resolving the deposit table's names in
    /// `materials`.
    pub fn new(
        settings: ParticleSettings,
        materials: &MaterialRegistry,
    ) -> Result<Self, ParticleFileError> {
        if let Some(p) = settings.problem() {
            return Err(ParticleFileError::Invalid(p));
        }
        Ok(Self {
            tables: Tables::new(materials, &settings)?,
            settings,
            bits: Vec::new(),
            fresh: Vec::new(),

            sources: ParticleSources::default(),
            landed: Vec::new(),
            frame: 0,
            carry: 0.0,
            stats: ParticleStats::default(),
            anchor: IVec3::ZERO,
        })
    }

    /// The settings.
    pub fn settings(&self) -> &ParticleSettings {
        &self.settings
    }

    /// Start reading `world`'s remnants and impacts (its observer records
    /// them from now on).
    pub fn attach(&self, world: &mut World) {
        world.observe.enable_particles();
    }

    /// Forget every particle and pending deposit (a new world).
    pub fn clear(&mut self) {
        self.bits.clear();

        self.sources.clear();
        self.landed.clear();
    }

    /// The level 0 voxel the positions and [`Particles::points`] are
    /// measured from (the camera's presentation anchor at the last step).
    pub fn anchor(&self) -> IVec3 {
        self.anchor
    }

    /// The counts of the last step.
    pub fn stats(&self) -> ParticleStats {
        self.stats
    }

    /// Move what the world's observer recorded since the last call into
    /// the store (call once per frame, before [`Particles::step`]).
    pub fn take_sources(&mut self, world: &mut World) {
        world.observe.take_particle_sources(&mut self.sources);
    }

    /// One frame: spawn from the sources taken and from the canopies
    /// around `camera` (metres) in the wind at presentation time
    /// `time_s`; fly everything `dt` world seconds against `world`.
    pub fn step(&mut self, world: &World, camera: DVec3, time_s: f64, dt: f32) {
        let start = std::time::Instant::now();
        self.frame = self.frame.wrapping_add(1);
        // Follow the camera's anchor: a whole-lattice shift, exact.
        let anchor = lithium_core::particle::presentation_anchor(camera);
        if anchor != self.anchor {
            let d = (anchor - self.anchor).as_vec3();
            for b in &mut self.bits {
                b.pos -= d;
            }

            self.anchor = anchor;
        }
        let wind = world.wind.at(time_s);
        self.fresh.clear();
        let sources = std::mem::take(&mut self.sources);
        for (i, b) in sources.remnants.iter().enumerate() {
            self.spawn_remnants(b, i as u64);
        }
        for (i, b) in sources.chips.iter().enumerate() {
            self.spawn_chips(b, i as u64);
            self.shake_loose(world, b, i as u64);
        }
        for (i, im) in sources.impacts.iter().enumerate() {
            self.spawn_impact(im, i as u64);
        }
        for (i, p) in sources.puffs.iter().enumerate() {
            self.spawn_puff(p, i as u64);
        }
        self.spawn_fallen(&sources.leaves);
        self.sources = sources;
        self.sources.clear();
        self.shed_leaves(world, &wind, camera, dt);
        // Room: what lies on the ground goes first, oldest first (a falling
        // crown keeps every leaf in the air), then the oldest.
        let cap = self.settings.cap as usize;
        if self.fresh.len() > cap {
            self.fresh.drain(..self.fresh.len() - cap);
        }
        let mut over = (self.bits.len() + self.fresh.len()).saturating_sub(cap);
        if over > 0 {
            self.bits.retain(|b| {
                let go = over > 0 && b.resting;
                over -= go as usize;
                !go
            });
        }
        self.bits.drain(..over.min(self.bits.len()));
        self.bits.append(&mut self.fresh);
        // Fly.
        let mut bits = std::mem::take(&mut self.bits);
        bits.retain_mut(|b| self.fly(b, world, &wind, dt));
        self.bits = bits;
        let mut st = ParticleStats {
            deposited: self.stats.deposited,
            ..ParticleStats::default()
        };
        for b in &self.bits {
            match b.kind {
                Kind::Remnant => st.remnants += 1,
                Kind::Chip => st.chips += 1,
                Kind::Leaf => st.leaves += 1,
                Kind::Dust | Kind::Steam => st.dust += 1,
            }
        }
        st.ms = start.elapsed().as_secs_f32() * 1000.0;
        self.stats = st;
    }

    /// The voxels landed remnants stamp, as one command (`None` when
    /// none landed since the last call): the client issues it.
    pub fn take_deposit(&mut self) -> Option<DepositCommand> {
        if self.landed.is_empty() {
            return None;
        }
        self.stats.deposited += self.landed.len() as u64;
        Some(DepositCommand::new(self.landed.drain(..)))
    }

    /// Write every live particle into `out` (cleared first).
    pub fn points(&self, out: &mut Vec<ParticlePoint>) {
        out.clear();
        out.extend(self.bits.iter().map(|b| ParticlePoint {
            pos: b.pos,
            size: b.size,
            shape: match b.kind {
                Kind::Leaf => ParticleShape::Plate,
                Kind::Remnant | Kind::Chip | Kind::Dust | Kind::Steam => ParticleShape::Cube,
            },
            color: b.color,
            rotation: b.rot,
        }));
    }

    /// Fly `b` for `dt` seconds; false when it is gone.
    fn fly(&mut self, b: &mut Bit, world: &World, wind: &WindSampler<'_>, dt: f32) -> bool {
        b.life -= dt;
        if b.life <= 0.0 {
            return false;
        }
        let half = match b.kind {
            Kind::Leaf => b.size * PLATE_THICKNESS * 0.5,
            _ => b.size * 0.5,
        };
        if b.resting {
            // Lying until its time is up, or until the ground under it
            // goes.
            let below = (b.pos - Vec3::Y * (half + 0.01)).floor().as_ivec3() + self.anchor;
            if world.get_voxel(0, below) != 0 {
                return true;
            }
            // Falling again, with a flight's life.
            b.resting = false;
            b.life = match b.kind {
                Kind::Leaf => self.settings.leaves.life_s,
                Kind::Chip => self.settings.chips.life_s,
                _ => self.settings.remnants.life_s,
            };
        }
        let g = GRAVITY * VPM * dt;
        match b.kind {
            Kind::Remnant | Kind::Chip => b.vel.y -= g,
            Kind::Leaf => {
                let l = &self.settings.leaves;
                let w = wind.sample((b.pos.as_dvec3() + self.anchor.as_dvec3()) / VPM as f64);
                let target = Vec3::new(w.x * l.drift, -l.fall_m_s, w.z * l.drift) * VPM;
                b.vel += (target - b.vel) * (1.0 - (-3.0 * dt).exp());
            }
            Kind::Dust => {
                b.vel *= (-2.0 * dt).exp();
                b.vel.y -= 0.1 * g;
            }
            Kind::Steam => {
                // Rises at its own pace, slowing as it spreads.
                b.vel *= (-dt).exp();
                b.vel.y += 0.05 * g;
            }
        }
        b.rot = (Quat::from_scaled_axis(b.spin * dt) * b.rot).normalize();
        let d = b.vel * dt;
        let n = d.abs().max_element().ceil().clamp(1.0, MAX_SUBSTEPS);
        let mut step = d / n;
        let mut floor = false;
        for _ in 0..n as u32 {
            for axis in 0..3 {
                if step[axis] == 0.0 {
                    continue;
                }
                let mut p = b.pos;
                p[axis] += step[axis];
                let m = world.get_voxel(0, p.floor().as_ivec3() + self.anchor);
                if m == 0 || (b.sift && self.tables.leafy[m as usize]) {
                    b.pos = p;
                    continue;
                }
                if matches!(b.kind, Kind::Dust | Kind::Steam) || self.tables.liquid[m as usize] {
                    return false;
                }
                if axis == 1 && b.vel.y < 0.0 {
                    floor = true;
                }
                let bounce = match b.kind {
                    Kind::Remnant => self.settings.remnants.bounce,
                    Kind::Chip => self.settings.chips.bounce,
                    _ => 0.0,
                };
                b.vel[axis] = -b.vel[axis] * bounce;
                step[axis] = 0.0;
            }
        }
        if floor {
            b.vel.x *= 0.6;
            b.vel.z *= 0.6;
            if b.vel.length() < REST_SPEED {
                return self.land(b, half);
            }
        }
        true
    }

    /// `b` came to rest on the ground: stamp it or let it lie.
    fn land(&mut self, b: &mut Bit, half: f32) -> bool {
        if b.deposit != 0 {
            self.landed
                .push((b.pos.floor().as_ivec3() + self.anchor, b.deposit));
            return false;
        }
        b.resting = true;
        b.vel = Vec3::ZERO;
        b.spin = Vec3::ZERO;
        b.pos.y = b.pos.y.floor() + half;
        // Flat on the ground, keeping its heading.
        let (yaw, _, _) = b.rot.to_euler(glam::EulerRot::YXZ);
        b.rot = Quat::from_rotation_y(yaw);
        b.life = match b.kind {
            Kind::Leaf => self.settings.leaves.rest_s,
            Kind::Chip => self.settings.chips.rest_s,
            _ => self.settings.remnants.rest_s,
        };
        true
    }
}
