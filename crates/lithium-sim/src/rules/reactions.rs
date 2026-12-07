//! A content pack's `reactions.toml` (`docs/systems/heat.md`): the heat
//! field's `[heat]` table and its `[[heat.source]]` rows, and the
//! `[[reaction]]` rows the `reactions` rule evaluates on awake bricks.
//!
//! ```toml
//! [heat]
//! every_ticks = 5
//! conduct_per_mille = 100
//! loss_per_mille = 60
//! drive_per_mille = 200
//! spawn_c = 1.0
//! sleep_c = 0.5
//! ambient_c = 15.0
//! bricks_per_tick = 2048
//! max_bricks = 65536
//!
//! [[heat.source]]
//! material = "lava"
//! temperature_c = 1100.0
//! full_voxels = 64
//!
//! [reactions]
//! every_ticks = 4          # the rule's period
//!
//! [[reaction]]
//! name = "lava_quenched"   # unique; errors name the row
//! a = "lava"               # the material that reacts
//! b = "water"              # optional: a face neighbour of this material
//! a_becomes = "obsidian"   # or "keep"
//! b_becomes = "keep"       # optional (default "keep")
//! above_c = 0.0            # optional: the voxel's temperature above
//! below_c = 0.0            # optional: below
//! near_heat = false        # needs the voxel within a source's reach
//! open_above = false       # needs air above `a`
//! chance_per_tick = 65536  # parts per 65 536 per tick
//! priority = 0             # lower first; the first passing row acts
//! emit = "steam"           # optional presentation
//! ```
//!
//! A row without `near_heat` acts only on disturbed voxels, a `near_heat`
//! row only on voxels inside a heat source's sphere (heat-math §4: the
//! sources a write woke, `reach_voxels` around them): generated terrain is
//! a fixed point whatever the materials. The temperatures a row reads are
//! the voxel's: its sources' falloff over the ambient. A pack without the
//! file has no heat field and no reactions.

use glam::IVec3;
use lithium_core::MaterialRegistry;
use lithium_core::materials::AIR;
use serde::{Deserialize, Serialize};

use crate::heat::settings::mc;
use crate::heat::{FACES, HeatField, HeatSettings, NO_WAKE};
use crate::rng::SimRng;
use crate::rule::{
    Activity, Cause, ChangeSink, FixedPoint, MaterialSet, Rule, RuleError, RuleId, RuleMode,
};
use crate::view::SimView;

/// The `reactions` rule's stable id.
pub const REACTIONS: RuleId = RuleId(50);
/// Its stable name.
pub const REACTIONS_NAME: &str = "reactions";
/// Every material: the rule's neighbour filter passes every voxel.
const EVERY: MaterialSet = MaterialSet([u64::MAX; 4]);

/// What a reaction shows (presentation only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Emit {
    /// A puff of steam rises from the reacting voxel.
    Steam,
}

/// The `[reactions]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReactionSettings {
    /// Ticks between two evaluations of a brick's rows.
    pub every_ticks: u16,
}

impl Default for ReactionSettings {
    fn default() -> Self {
        Self { every_ticks: 4 }
    }
}

fn keep() -> String {
    "keep".into()
}

fn always() -> u32 {
    65536
}

/// One `[[reaction]]` row (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReactionConfig {
    /// Stable, unique name.
    pub name: String,
    /// The material that reacts.
    pub a: String,
    /// Contact: a face neighbour of this material.
    #[serde(default)]
    pub b: Option<String>,
    /// What `a` becomes (`"keep"`: unchanged).
    pub a_becomes: String,
    /// What the contact becomes (`"keep"`: unchanged).
    #[serde(default = "keep")]
    pub b_becomes: String,
    /// The voxel's temperature must be above this, °C.
    #[serde(default)]
    pub above_c: Option<f32>,
    /// The voxel's temperature must be below this, °C.
    #[serde(default)]
    pub below_c: Option<f32>,
    /// The voxel must be inside a heat source's sphere (its reach).
    #[serde(default)]
    pub near_heat: bool,
    /// The voxel above `a` must be air.
    #[serde(default)]
    pub open_above: bool,
    /// Chance per tick, parts per 65 536.
    #[serde(default = "always")]
    pub chance_per_tick: u32,
    /// Lower rows of the same `a` are tried first.
    #[serde(default)]
    pub priority: i32,
    /// Presentation.
    #[serde(default)]
    pub emit: Option<Emit>,
}

/// A content pack's `reactions.toml` (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReactionsFile {
    /// The heat field (`None`: none).
    #[serde(default)]
    pub heat: Option<HeatSettings>,
    /// The rule's settings.
    #[serde(default)]
    pub reactions: ReactionSettings,
    /// The rows.
    #[serde(default)]
    pub reaction: Vec<ReactionConfig>,
}

impl ReactionsFile {
    /// Parse `reactions.toml` text and check what does not need the
    /// material table.
    pub fn from_toml(text: &str) -> Result<Self, RuleError> {
        let f: Self = toml::from_str(text).map_err(|e| RuleError::File(e.to_string()))?;
        if let Some(p) = f.problem() {
            return Err(RuleError::File(p));
        }
        Ok(f)
    }

    /// What is wrong with the file, if anything (each message names the
    /// row).
    pub fn problem(&self) -> Option<String> {
        if let Some(p) = self.heat.as_ref().and_then(HeatSettings::problem) {
            return Some(p);
        }
        if self.reactions.every_ticks == 0 {
            return Some("[reactions]: every_ticks must be at least 1".into());
        }
        for (i, r) in self.reaction.iter().enumerate() {
            let row = |m: &str| Some(format!("reaction {:?}: {m}", r.name));
            if r.name.is_empty() {
                return Some(format!("reaction {i}: a name is required"));
            }
            if self.reaction[..i].iter().any(|o| o.name == r.name) {
                return row("the name is used by an earlier row");
            }
            if r.a_becomes == "keep" && r.b_becomes == "keep" {
                return row("a_becomes and b_becomes are both \"keep\": the row does nothing");
            }
            if r.b.is_none() && r.b_becomes != "keep" {
                return row("b_becomes needs a contact material b");
            }
            if !(1..=65536).contains(&r.chance_per_tick) {
                return row("chance_per_tick must be 1 to 65536");
            }
            if let (Some(a), Some(b)) = (r.above_c, r.below_c)
                && a >= b
            {
                return row("above_c must be below below_c");
            }
            let temperature = r.above_c.is_some() || r.below_c.is_some() || r.near_heat;
            if temperature && self.heat.is_none() {
                return row("a temperature condition needs the [heat] table");
            }
        }
        None
    }

    /// The heat field the file describes (`None` without `[heat]`), its
    /// materials resolved in `materials`; its wake thresholds come from
    /// the `near_heat` rows.
    pub fn heat_field(&self, materials: &MaterialRegistry) -> Result<Option<HeatField>, RuleError> {
        let Some(s) = &self.heat else {
            return Ok(None);
        };
        let mut wake = [NO_WAKE; 256];
        for r in &self.reaction {
            if !r.near_heat {
                continue;
            }
            let a = material(materials, &r.name, &r.a)?;
            let at = r.above_c.map_or(i32::MIN, mc);
            wake[a as usize] = wake[a as usize].min(at);
        }
        HeatField::new(s, materials, wake).map(Some)
    }

    /// The `reactions` rule (`None` without rows), its materials resolved
    /// in `materials`.
    pub fn rule(&self, materials: &MaterialRegistry) -> Result<Option<ReactionRule>, RuleError> {
        if self.reaction.is_empty() {
            return Ok(None);
        }
        if let Some(p) = self.problem() {
            return Err(RuleError::File(p));
        }
        ReactionRule::new(self, materials).map(Some)
    }
}

/// Material `name` of row `row` (`"keep"` is not a material).
fn material(materials: &MaterialRegistry, row: &str, name: &str) -> Result<u8, RuleError> {
    materials
        .id_of(name)
        .ok_or_else(|| RuleError::MissingMaterial {
            rule: format!("reaction {row:?}"),
            material: name.into(),
        })
}

/// A product: a material, or `None` for `"keep"`.
fn product(materials: &MaterialRegistry, row: &str, name: &str) -> Result<Option<u8>, RuleError> {
    if name == "keep" {
        Ok(None)
    } else {
        material(materials, row, name).map(Some)
    }
}

/// The pass threshold of one evaluation every `every` ticks of a row
/// with per-tick chance `c` / 65 536 (heat-math §5): `2^32 (1 - (1 -
/// p)^every)` in Q32 integers.
pub fn evaluation_threshold(c: u32, every: u16) -> u64 {
    let one = 1u64 << 32;
    let q0 = one - ((c as u64) << 16);
    let mut q = q0;
    for _ in 1..every {
        q = ((q as u128 * q0 as u128) >> 32) as u64;
    }
    one - q
}

/// One row, resolved.
#[derive(Debug, Clone)]
struct Row {
    name: String,
    a: u8,
    b: Option<u8>,
    a_becomes: Option<u8>,
    b_becomes: Option<u8>,
    above: Option<i32>,
    below: Option<i32>,
    near_heat: bool,
    open_above: bool,
    pass: u64,
    emit: Option<Emit>,
}

/// What a row may read of a voxel or a brick: whether a source's sphere
/// reaches it, the range of temperatures it feels (`None` without a
/// heat field) and whether it is disturbed.
#[derive(Debug, Clone, Copy)]
struct Heat {
    reached: bool,
    range: Option<(i32, i32)>,
    disturbed: bool,
}

impl Heat {
    /// The brick being computed, its voxels' bounds (`disturbed`: any
    /// voxel of it is).
    fn brick(view: &SimView, disturbed: bool) -> Self {
        match (view.brick_temperatures(), view.ambient_mc()) {
            (Some(Some(range)), _) => Self {
                reached: true,
                range: Some(range),
                disturbed,
            },
            (_, a) => Self {
                reached: false,
                range: a.map(|a| (a, a)),
                disturbed,
            },
        }
    }

    /// Voxel `v`.
    fn voxel(view: &SimView, v: IVec3) -> Self {
        let felt = view.temperature_at(v);
        Self {
            reached: felt.is_some_and(|f| f.1),
            range: felt.map(|f| (f.0, f.0)),
            disturbed: view.disturbed(v),
        }
    }
}

impl Row {
    /// Whether `heat` allows the row: for a brick, whether it may for
    /// some voxel; for a voxel, whether it does.
    fn allows(&self, heat: &Heat) -> bool {
        if self.near_heat && !heat.reached {
            return false;
        }
        if !self.near_heat && !heat.disturbed {
            return false;
        }
        if self.above.is_some() || self.below.is_some() {
            let Some((lo, hi)) = heat.range else {
                return false;
            };
            if self.above.is_some_and(|a| hi <= a) || self.below.is_some_and(|b| lo >= b) {
                return false;
            }
        }
        true
    }

    /// Whether the row reads the voxel's temperature.
    fn reads_heat(&self) -> bool {
        self.near_heat || self.above.is_some() || self.below.is_some()
    }
}

/// The built-in rule that evaluates the `[[reaction]]` rows
/// (`docs/systems/heat.md` §6).
#[derive(Debug, Clone)]
pub struct ReactionRule {
    rows: Vec<Row>,
    /// Per material: its rows in (priority, file order).
    by_a: Vec<Vec<u16>>,
    triggers: MaterialSet,
    every: u16,
}

impl ReactionRule {
    /// The rule of `file`'s rows in `materials`.
    pub fn new(file: &ReactionsFile, materials: &MaterialRegistry) -> Result<Self, RuleError> {
        let every = file.reactions.every_ticks.max(1);
        let mut rows = Vec::with_capacity(file.reaction.len());
        for r in &file.reaction {
            let a = material(materials, &r.name, &r.a)?;
            if a == AIR {
                return Err(RuleError::File(format!(
                    "reaction {:?}: air cannot react (a = \"air\")",
                    r.name
                )));
            }
            rows.push(Row {
                name: r.name.clone(),
                a,
                b: r.b
                    .as_deref()
                    .map(|b| material(materials, &r.name, b))
                    .transpose()?,
                a_becomes: product(materials, &r.name, &r.a_becomes)?,
                b_becomes: product(materials, &r.name, &r.b_becomes)?,
                above: r.above_c.map(mc),
                below: r.below_c.map(mc),
                near_heat: r.near_heat,
                open_above: r.open_above,
                pass: evaluation_threshold(r.chance_per_tick, every),
                emit: r.emit,
            });
        }
        let mut by_a = vec![Vec::new(); 256];
        let mut order: Vec<(i32, usize)> = file
            .reaction
            .iter()
            .enumerate()
            .map(|(i, r)| (r.priority, i))
            .collect();
        order.sort_unstable();
        let mut triggers = MaterialSet::EMPTY;
        for (_, i) in order {
            let a = rows[i].a;
            by_a[a as usize].push(i as u16);
            triggers.insert(a);
        }
        Ok(Self {
            rows,
            by_a,
            triggers,
            every,
        })
    }

    /// The contact of row `r` at `v`: the first face neighbour holding
    /// `b` (not moving water when it is to change).
    fn contact(&self, view: &SimView, v: IVec3, r: &Row) -> Option<IVec3> {
        let b = r.b?;
        FACES
            .iter()
            .map(|d| v + *d)
            .find(|&n| view.get(n) == b && !(r.b_becomes.is_some() && view.is_moving(n)))
    }
}

impl Rule for ReactionRule {
    fn id(&self) -> RuleId {
        REACTIONS
    }
    fn name(&self) -> &str {
        REACTIONS_NAME
    }
    fn triggers(&self) -> MaterialSet {
        self.triggers
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Periodic {
            every: self.every,
            near: EVERY,
            reach: 1,
            budget: 0,
        }
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::DisturbedOrHeat
    }
    fn hash_params(&self, h: &mut lithium_core::hash::StableHasher) {
        h.write_u32(self.every as u32);
        for r in &self.rows {
            h.write_bytes(r.name.as_bytes());
            h.write_u32(r.a as u32 | (r.b.unwrap_or(0) as u32) << 8);
            h.write_u32(
                r.a_becomes.map_or(0x100, u32::from) | r.b_becomes.map_or(0x100, u32::from) << 9,
            );
            h.write_u32(r.above.unwrap_or(i32::MIN) as u32);
            h.write_u32(r.below.unwrap_or(i32::MAX) as u32);
            h.write_u32(r.near_heat as u32 | (r.open_above as u32) << 1);
            h.write_u64(r.pass);
        }
    }
    fn brick_gate(&self, view: &SimView) -> bool {
        let heat = Heat::brick(view, view.any_disturbed());
        self.rows.iter().any(|r| r.allows(&heat))
    }
    fn brick_triggers(&self, view: &SimView, triggers: MaterialSet) -> MaterialSet {
        // A voxel's rows pass only where the brick's may (a row's
        // disturbed voxel is a disturbed brick's, its temperature within
        // the brick's bounds): the materials of the rows the brick
        // allows.
        let heat = Heat::brick(view, view.any_disturbed());
        let mut live = MaterialSet::EMPTY;
        for r in &self.rows {
            if r.allows(&heat) {
                live.insert(r.a);
            }
        }
        live.intersection(&triggers)
    }
    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        let m = view.get(v);
        let rows = &self.by_a[m as usize];
        if rows.is_empty() {
            return Activity::Idle;
        }
        // The voxel's temperature, read once and only for a row that
        // needs it.
        let reads = rows.iter().any(|&ri| self.rows[ri as usize].reads_heat());
        let heat = if reads {
            Heat::voxel(view, v)
        } else {
            Heat {
                reached: false,
                range: None,
                disturbed: view.disturbed(v),
            }
        };
        let mut activity = Activity::Idle;
        for &ri in rows {
            let r = &self.rows[ri as usize];
            if !r.allows(&heat) {
                continue;
            }
            if r.open_above && view.get(v + IVec3::Y) != AIR {
                continue;
            }
            let contact = match r.b {
                Some(_) => match self.contact(view, v, r) {
                    Some(n) => Some(n),
                    None => continue,
                },
                None => None,
            };
            // Moving water is the water's (asked once a row could act:
            // the question takes the flow snapshot's lock).
            if view.is_moving(v) {
                return Activity::Idle;
            }
            // A candidate keeps its brick awake while the draws miss.
            activity = Activity::Active;
            if cause != Cause::Probe && !rng.passes(1 + ri as u32, r.pass) {
                continue;
            }
            if let Some(p) = r.a_becomes {
                out.set(v, p);
            }
            if let (Some(n), Some(p)) = (contact, r.b_becomes) {
                out.set(n, p);
            }
            if let Some(e) = r.emit {
                out.emit(v, e);
            }
            break;
        }
        activity
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluation_threshold_compounds_the_per_tick_chance() {
        // At once stays at once; one tick is the chance itself.
        assert_eq!(evaluation_threshold(65536, 4), 1 << 32);
        assert_eq!(evaluation_threshold(1638, 1), 1638 << 16);
        // 1 - (1 - 1/40)^4 = 0.0963...
        let p = evaluation_threshold(1638, 4) as f64 / (1u64 << 32) as f64;
        assert!(
            (p - (1.0 - (1.0 - 1638.0 / 65536.0f64).powi(4))).abs() < 1e-6,
            "{p}"
        );
    }
}
