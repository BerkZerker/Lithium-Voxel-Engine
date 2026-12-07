//! Lava (fluids.md; fluids-math §2-§5): a slow, viscous liquid as two
//! rules on its own voxels, not a solver. `lava_flow` moves lava one
//! voxel at a time, conserving it exactly, sets fire to fuel it touches,
//! and `lava_cool` turns lava that has stood for `cool_ticks` into its
//! cooled rock.
//!
//! **Moves without conflicts.** Each flow step uses one direction for the
//! whole world, a pure function of the tick ([`Phase`]): down, or one of
//! the four sides. A lava voxel `S` moves into one air voxel `T` along
//! that direction (writing `S` air and `T` lava), so a target has at most
//! one source in any tick: for a fall the voxel above, for a side move
//! the nearest lava behind it along the row (any closer voxel of the
//! row is the move's air path). No two writes meet, nothing is created
//! or lost, and no voxel needs to know what another decided.
//!
//! **Viscosity and yield.** A side move must lower the lava: `T` has air
//! below it, so the lava falls on the next (down) step; a move into a
//! voxel already resting on something would only shuffle lava sideways
//! and could cycle for ever. A voxel sitting on a lava surface slides along it
//! up to `level_reach` voxels to the first drop, so a pool's surface
//! levels to a slope of one voxel per `level_reach`. At the edge, onto
//! ground, lava moves only where its surface stands more than
//! `rest_depth` voxels above the ground it would land on: a sheet stops
//! that thick on the flat and creeps on down a slope while it is thick
//! enough for the slope. Every move lowers the lava's total height, so
//! any pour comes to rest and its bricks sleep.
//!
//! **Cooling** is a scheduled entry per voxel lava was written to (a
//! command's or a move's), due `cool_ticks` later on the cycle's rest
//! step, when no lava moves: lava with a face that is not lava cools then,
//! lava inside a flow one `cool_ticks` later. Generated lava is never
//! scheduled and never cools.

use glam::IVec3;
use lithium_core::MaterialRegistry;
use lithium_core::materials::AIR;
use serde::{Deserialize, Serialize};

use super::fire::{Flammability, ONE, mul_q16, schedule_burn, wake_around};
use super::{LAVA_COOL, LAVA_FLOW, Palette, name_of};
use crate::rng::SimRng;
use crate::rule::{Activity, Cause, ChangeSink, FixedPoint, MaterialSet, Rule, RuleId, RuleMode};
use crate::view::SimView;

/// The lava's settings: `rules.toml`'s `[lava]` table (hashed into the
/// registry's version, which saves record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LavaConfig {
    /// Ticks per flow step (one direction of the cycle per step; 20
    /// ticks a second).
    pub flow_every_ticks: u16,
    /// How thick a lava sheet stands on flat ground, voxels (1..=8).
    pub rest_depth: u8,
    /// How far lava slides along a lava surface to a drop in one move,
    /// voxels (1..=8): surfaces level to one voxel per this many.
    pub level_reach: u8,
    /// How long written lava stands before its open faces cool to rock,
    /// ticks (its inside twice as long; 0: lava never cools).
    pub cool_ticks: u32,
    /// Per flow step and lava face neighbour, a fuel's ignition chance
    /// (`[[fuel]]` `ignite_ppm`) times this per mille.
    pub ignite_per_mille: u32,
    /// Lava voxels one flow step evaluates per brick (0: every one); a
    /// brick with more takes a different share each step.
    pub budget: u16,
}

impl Default for LavaConfig {
    fn default() -> Self {
        Self {
            flow_every_ticks: 1,
            rest_depth: 2,
            level_reach: 4,
            cool_ticks: 1200,
            ignite_per_mille: 1000,
            budget: 128,
        }
    }
}

impl LavaConfig {
    /// Why these settings cannot run, if they cannot.
    pub fn problem(&self) -> Option<String> {
        if self.flow_every_ticks == 0 {
            return Some("[lava] flow_every_ticks must be at least 1".into());
        }
        if !(1..=8).contains(&self.rest_depth) {
            return Some("[lava] rest_depth must be 1 to 8".into());
        }
        if !(1..=8).contains(&self.level_reach) {
            return Some("[lava] level_reach must be 1 to 8".into());
        }
        None
    }

    /// The flow step's direction at tick `t`.
    pub fn phase(&self, t: u64) -> Phase {
        CYCLE[((t / self.flow_every_ticks.max(1) as u64) % CYCLE.len() as u64) as usize]
    }

    /// The first rest-step tick at least `delay` after `now`: when a
    /// cooling entry falls due (no lava moves then, so a cooling never
    /// meets a move of the same voxel).
    pub fn due_after(&self, now: u64, delay: u64) -> u64 {
        let every = self.flow_every_ticks.max(1) as u64;
        let len = CYCLE.len() as u64;
        let t = now + delay.max(1);
        let step = t / every;
        let rest = step - step % len + (len - 1);
        if rest == step { t } else { rest * every }
    }

    fn hash(&self, h: &mut lithium_core::hash::StableHasher) {
        h.write_u32(self.flow_every_ticks as u32);
        h.write_u32(self.rest_depth as u32);
        h.write_u32(self.level_reach as u32);
        h.write_u32(self.cool_ticks);
        h.write_u32(self.ignite_per_mille);
        h.write_u32(self.budget as u32);
    }
}

/// One flow step's direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Lava with air below falls one voxel.
    Down,
    /// Lava moves along this horizontal axis direction.
    Side(IVec3),
    /// Nothing moves; cooling entries fall due.
    Rest,
}

/// The cycle of flow steps: a fall between every two side steps, the
/// sides alternating axes, then a rest.
const CYCLE: [Phase; 9] = [
    Phase::Down,
    Phase::Side(IVec3::X),
    Phase::Down,
    Phase::Side(IVec3::Z),
    Phase::Down,
    Phase::Side(IVec3::NEG_X),
    Phase::Down,
    Phase::Side(IVec3::NEG_Z),
    Phase::Rest,
];

const FACES: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// Payload of a cooling entry for lava inside a flow (its second wait).
const INSIDE: u16 = 1;

/// Schedule the cooling of lava written at `v` this tick.
fn schedule_cool(out: &mut ChangeSink, config: &LavaConfig, v: IVec3, payload: u16) {
    if config.cool_ticks == 0 {
        return;
    }
    let due = config.due_after(out.tick(), config.cool_ticks as u64);
    out.schedule_at(v, LAVA_COOL, due, 0, payload);
}

/// `lava_flow`: periodic every flow step on lava next to air or fuel.
#[derive(Debug)]
pub struct LavaFlowRule {
    lava: u8,
    ember: u8,
    config: LavaConfig,
    fuel: Flammability,
    /// What the rule is evaluated near: air, and fuel.
    near: MaterialSet,
    /// Materials that quench lava (whatever flows: water); lava touching
    /// one waits for the reactions instead of moving.
    quench: MaterialSet,
}

impl LavaFlowRule {
    /// The rule for `pal`'s lava, igniting `fuel` with `pal`'s ember.
    pub fn new(
        pal: Palette,
        fuel: Flammability,
        config: LavaConfig,
        materials: &MaterialRegistry,
    ) -> Self {
        let mut near = fuel.fuels();
        near.insert(AIR);
        let mut quench = MaterialSet::EMPTY;
        for m in 1..=255u8 {
            if materials.flows(m) && m != pal.lava {
                quench.insert(m);
            }
        }
        Self {
            lava: pal.lava,
            ember: pal.ember,
            config,
            fuel,
            near,
            quench,
        }
    }

    /// Where lava at `s` moves in this side step along `d`, if it does
    /// (see the module docs).
    fn side_target(&self, view: &SimView, s: IVec3, d: IVec3) -> Option<IVec3> {
        let lava = self.lava;
        if view.get(s - IVec3::Y) == AIR {
            return None;
        }
        let cap = self.config.rest_depth as i32 + 1;
        // Lava at and above `s`, up to the cap: `s`'s surface is this far
        // above `s`'s floor level.
        let mut up = 1;
        while up < cap && view.get(s + IVec3::Y * up) == lava {
            up += 1;
        }
        for j in 1..=self.config.level_reach as i32 {
            let t = s + d * j;
            if view.get(t) != AIR {
                return None;
            }
            let mut drop = 0;
            while drop < cap && view.get(t - IVec3::Y * (drop + 1)) == AIR {
                drop += 1;
            }
            if drop == 0 {
                // Over a lava surface level with `s`: slide on to a drop.
                if view.get(t - IVec3::Y) != lava {
                    return None;
                }
                continue;
            }
            let floor = view.get(t - IVec3::Y * (drop + 1));
            let lands = drop == cap || floor == lava || up + drop > self.config.rest_depth as i32;
            return lands.then_some(t);
        }
        None
    }

    /// The move of lava at `s` in `phase`, if it moves.
    fn target(&self, view: &SimView, s: IVec3, phase: Phase) -> Option<IVec3> {
        match phase {
            Phase::Down => (view.get(s - IVec3::Y) == AIR).then_some(s - IVec3::Y),
            Phase::Side(d) => self.side_target(view, s, d),
            Phase::Rest => None,
        }
    }

    /// Whether lava at `s` touches a quenching liquid.
    fn quenched(&self, view: &SimView, s: IVec3) -> bool {
        FACES.iter().any(|&f| self.quench.contains(view.get(s + f)))
    }

    /// Set fire to fuel on `s`'s faces (lava a write touched only, so
    /// generated lava leaves the generated world alone). Whether fuel
    /// touches it.
    fn ignite(
        &self,
        view: &SimView,
        s: IVec3,
        cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> bool {
        if self.ember == AIR || !view.disturbed(s) {
            return false;
        }
        let weight = match cause {
            Cause::Periodic { weight_q16 } => weight_q16,
            _ => ONE,
        };
        let mut fuel = false;
        for (i, &f) in FACES.iter().enumerate() {
            let n = s + f;
            let m = view.get(n);
            let row = self.fuel.fuel[m as usize];
            if row.ignite_q16 == 0 {
                continue;
            }
            fuel = true;
            let p = (row.ignite_q16 as u64 * self.config.ignite_per_mille as u64 / 1000) as u32;
            let odds = mul_q16(p.min(ONE), weight).min(ONE);
            if matches!(cause, Cause::Probe) || (rng.draw(1 + i as u32) >> 16) < odds {
                out.set(n, self.ember);
                schedule_burn(out, n, m, row.burn_ticks, rng.draw(8 + i as u32));
                wake_around(out, n);
            }
        }
        fuel
    }
}

impl Rule for LavaFlowRule {
    fn id(&self) -> RuleId {
        LAVA_FLOW
    }
    fn name(&self) -> &str {
        name_of(LAVA_FLOW)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.lava])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Periodic {
            every: self.config.flow_every_ticks,
            near: self.near,
            reach: 1,
            budget: self.config.budget,
        }
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::AtRest
    }
    fn hash_params(&self, h: &mut lithium_core::hash::StableHasher) {
        self.config.hash(h);
    }

    fn tick(
        &self,
        view: &SimView,
        s: IVec3,
        cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if view.get(s) != self.lava {
            return Activity::Idle;
        }
        let burns = self.ignite(view, s, cause, rng, out);
        if self.quenched(view, s) {
            return Activity::Active;
        }
        let probe = matches!(cause, Cause::Probe);
        let moved = if probe {
            // Would it move in any step of the cycle?
            CYCLE.iter().find_map(|&p| self.target(view, s, p))
        } else {
            self.target(view, s, self.config.phase(view.tick()))
        };
        if let Some(t) = moved {
            out.set(s, AIR);
            out.set(t, self.lava);
            schedule_cool(out, &self.config, t, 0);
        }
        if burns || moved.is_some() {
            Activity::Active
        } else {
            Activity::Idle
        }
    }
}

/// `lava_cool`: lava a command wrote gets its cooling; a cooling entry
/// turns lava into the cooled rock (see the module docs).
#[derive(Debug)]
pub struct LavaCoolRule {
    lava: u8,
    basalt: u8,
    config: LavaConfig,
}

impl LavaCoolRule {
    /// The rule for `pal`'s lava and cooled rock.
    pub fn new(pal: Palette, config: LavaConfig) -> Self {
        Self {
            lava: pal.lava,
            basalt: pal.basalt,
            config,
        }
    }
}

impl Rule for LavaCoolRule {
    fn id(&self) -> RuleId {
        LAVA_COOL
    }
    fn name(&self) -> &str {
        name_of(LAVA_COOL)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.lava])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::OnPlace
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::Triggered
    }
    fn hash_params(&self, h: &mut lithium_core::hash::StableHasher) {
        self.config.hash(h);
    }

    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        cause: Cause,
        _rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if view.get(v) != self.lava {
            return Activity::Idle;
        }
        match cause {
            Cause::Placed { .. } => schedule_cool(out, &self.config, v, 0),
            Cause::Scheduled { payload } => {
                let open = FACES.iter().any(|&f| view.get(v + f) != self.lava);
                if open || payload == INSIDE {
                    out.set(v, self.basalt);
                } else {
                    schedule_cool(out, &self.config, v, INSIDE);
                }
            }
            _ => return Activity::Idle,
        }
        Activity::Active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooling_falls_due_on_rest_steps() {
        for every in [1u16, 2, 3, 5] {
            let c = LavaConfig {
                flow_every_ticks: every,
                ..Default::default()
            };
            for now in 0..200u64 {
                for delay in [1u64, 7, 1200] {
                    let due = c.due_after(now, delay);
                    assert!(due >= now + delay, "{every} {now} {delay}");
                    assert_eq!(c.phase(due), Phase::Rest, "{every} {now} {delay}");
                    assert!(due < now + delay + 9 * every as u64);
                }
            }
        }
    }

    #[test]
    fn every_direction_comes_round() {
        let c = LavaConfig::default();
        let phases: Vec<Phase> = (0..9).map(|t| c.phase(t)).collect();
        for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
            assert!(phases.contains(&Phase::Side(d)));
        }
        assert_eq!(phases.iter().filter(|p| **p == Phase::Down).count(), 4);
    }
}
