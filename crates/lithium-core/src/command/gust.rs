//! [`CommandKind::Gust`](super::CommandKind::Gust): a local wind emitter
//! issued through the command path. Emitters push objects through wind
//! drag (the physics' `ExternalForces` hook), so a gust is physics input
//! and must reach replays and peers like any other command.
//! Integer-quantised: centre and sizes in 1/4096 m, speed in 1/4096 m/s,
//! the envelope in clock steps.

use glam::IVec3;

use super::fixed::FIXED_PER_METRE;
use crate::wind::{EmitterKind, MAX_EMITTERS, WindEmitter};
use crate::world::World;

/// Direction field of a gust (the integer form of [`EmitterKind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GustKind {
    /// Outward from the centre (an explosion's breath, the gust item).
    Blast,
    /// Around the vertical axis (a whirlwind).
    Vortex,
    /// Straight up (a fire plume).
    Updraft,
    /// One direction, 1/4096 units (normalised when applied).
    Directional(IVec3),
}

/// A gust: where, how strong and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GustCommand {
    /// Direction field.
    pub kind: GustKind,
    /// Centre, 1/4096 m.
    pub centre: glam::I64Vec3,
    /// Radius of influence, 1/4096 m (above 0).
    pub radius: u32,
    /// Peak speed at the centre, 1/4096 m/s.
    pub strength: u32,
    /// Steps to full strength.
    pub attack: u32,
    /// Steps at full strength.
    pub hold: u32,
    /// Steps fading out.
    pub release: u32,
}

impl GustCommand {
    /// The emitter this gust adds when applied at clock step `step`.
    pub fn emitter(&self, id: u64, step: u64) -> WindEmitter {
        let f = FIXED_PER_METRE as f64;
        WindEmitter {
            id,
            kind: match self.kind {
                GustKind::Blast => EmitterKind::Blast,
                GustKind::Vortex => EmitterKind::Vortex,
                GustKind::Updraft => EmitterKind::Updraft,
                GustKind::Directional(d) => EmitterKind::Directional(d.as_vec3()),
            },
            centre: self.centre.as_dvec3() / f,
            radius: (self.radius as f64 / f) as f32,
            strength: (self.strength as f64 / f) as f32,
            start_step: step,
            attack: self.attack,
            hold: self.hold,
            release: self.release,
        }
    }

    /// Whether the fields make an emitter (a radius, a direction).
    pub fn is_valid(&self) -> bool {
        self.radius > 0 && !matches!(self.kind, GustKind::Directional(d) if d == IVec3::ZERO)
    }
}

/// A named gust a player or a game issues (a gust item's, such as `blast`): the
/// wind emitter registry of a content pack's `tools.toml` (`[[gust]]`).
/// In metres, metres per second and clock steps; [`GustPreset::command`]
/// quantises it into the integer command.
#[derive(Debug, Clone, PartialEq)]
pub struct GustPreset {
    /// Display and lookup name.
    pub name: String,
    /// Direction field (a directional gust's direction is normalised
    /// when applied).
    pub kind: GustKind,
    /// Radius of influence, metres.
    pub radius_m: f32,
    /// Peak speed at the centre, metres per second.
    pub speed: f32,
    /// Steps to full strength.
    pub attack: u32,
    /// Steps at full strength.
    pub hold: u32,
    /// Steps fading out.
    pub release: u32,
}

impl GustPreset {
    /// The default gust item's blast: 6 m reach, 12 m/s, a quarter-second build, half
    /// a second strong, a second to fade.
    pub fn blast() -> Self {
        Self {
            name: "blast".into(),
            kind: GustKind::Blast,
            radius_m: 6.0,
            speed: 12.0,
            attack: 30,
            hold: 60,
            release: 120,
        }
    }

    /// The command for this gust centred at `centre` (metres).
    pub fn command(&self, centre: glam::DVec3) -> GustCommand {
        let f = FIXED_PER_METRE as f64;
        GustCommand {
            kind: self.kind,
            centre: (centre * f).round().as_i64vec3(),
            radius: (self.radius_m as f64 * f) as u32,
            strength: (self.speed as f64 * f) as u32,
            attack: self.attack,
            hold: self.hold,
            release: self.release,
        }
    }
}

/// The gusts a game offers, in display order (see [`GustPreset`]; none by
/// default: a pack's `tools.toml` names them).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GustRegistry {
    presets: Vec<GustPreset>,
}

impl GustRegistry {
    /// No presets (a pack's `tools.toml` fills them).
    pub fn empty() -> Self {
        Self {
            presets: Vec::new(),
        }
    }

    /// Add a preset (replacing one of the same name in place).
    pub fn register(&mut self, preset: GustPreset) {
        match self.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(p) => *p = preset,
            None => self.presets.push(preset),
        }
    }

    /// The preset called `name`.
    pub fn get(&self, name: &str) -> Option<&GustPreset> {
        self.presets.iter().find(|p| p.name == name)
    }

    /// Every preset in display order.
    pub fn iter(&self) -> impl Iterator<Item = &GustPreset> {
        self.presets.iter()
    }

    /// Number of presets.
    pub fn len(&self) -> usize {
        self.presets.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }
}

/// Emitter ids given by gust commands: the top bit set, so they never
/// meet the ids `lithium_sim::wind::Emitters` hands out from 1.
pub const GUST_ID_BASE: u64 = 1 << 63;

impl World {
    /// Apply a gust at the current step: drop the world's expired
    /// emitters (a pure function of the step), then add the gust's under
    /// id `GUST_ID_BASE + step * 64 + n`, `n` the gusts already added
    /// this step. `None` when the field holds [`MAX_EMITTERS`] live
    /// emitters or the command is malformed.
    pub(crate) fn apply_gust(&mut self, g: &GustCommand) -> Option<u64> {
        if !g.is_valid() {
            return None;
        }
        let step = self.clock.step;
        self.wind.emitters.retain(|e| e.end_step() > step);
        if self.wind.emitters.len() >= MAX_EMITTERS {
            return None;
        }
        let first = GUST_ID_BASE + step * 64;
        let n = self
            .wind
            .emitters
            .iter()
            .filter(|e| (first..first + 64).contains(&e.id))
            .count() as u64;
        let id = first + n.min(63);
        self.wind.emitters.push(g.emitter(id, step));
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{Command, CommandKind, CommandOutcome};
    use crate::config::{LevelConfig, WorldConfig};

    fn world() -> World {
        crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]))
    }

    fn gust() -> GustCommand {
        GustCommand {
            kind: GustKind::Blast,
            centre: glam::I64Vec3::new(4096, 0, -8192),
            radius: 6 * 4096,
            strength: 12 * 4096,
            attack: 30,
            hold: 60,
            release: 120,
        }
    }

    /// A gust command adds the same emitter in a run and its replay, ids
    /// stay unique within a step, expired emitters make room, and a
    /// malformed gust is refused.
    #[test]
    fn gusts_go_through_the_command_path() {
        let mut a = world();
        a.log.start();
        a.clock.step = 600;
        let out = a.issue(CommandKind::Gust(gust())).unwrap();
        let out2 = a.issue(CommandKind::Gust(gust())).unwrap();
        assert_ne!(out, out2);
        assert!(matches!(out, CommandOutcome::Gust(id) if id == GUST_ID_BASE + 600 * 64));
        let e = a.wind.emitters[0];
        assert_eq!(e.start_step, 600);
        assert_eq!(e.centre, glam::DVec3::new(1.0, 0.0, -2.0));
        assert_eq!((e.radius, e.strength), (6.0, 12.0));
        // The replay applies the logged commands at their steps.
        let mut b = world();
        b.clock.step = 600;
        for (step, c) in a.log.take() {
            b.apply_command(&c, step).unwrap();
        }
        assert_eq!(a.wind.emitters, b.wind.emitters);
        // Past the envelope the emitters expire on the next gust.
        b.clock.step = 600 + 210;
        b.apply_command(&Command::local(CommandKind::Gust(gust())), 810)
            .unwrap();
        assert_eq!(b.wind.emitters.len(), 1);
        let bad = GustCommand {
            radius: 0,
            ..gust()
        };
        assert!(b.issue(CommandKind::Gust(bad)).is_err());
    }
}
