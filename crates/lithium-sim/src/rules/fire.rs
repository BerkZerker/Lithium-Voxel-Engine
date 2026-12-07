//! Fire: ignition, a pull rule on fuel evaluated every 2 ticks near
//! embers with a hazard summed over the burning voxels within 2
//! (weighted up below and downwind, Rothermel's shape), and burn-out,
//! scheduled at ignition with the fuel as payload so the ember knows what
//! to leave. No spontaneous ignition: fire starts only where a command
//! placed an ember.
//!
//! Ignition runs on a random-tick budget ([`FireConfig::budget`]): each
//! run evaluates at most that many of a brick's fuel voxels near embers,
//! a share drawn from (brick, tick), and multiplies its odds by how many
//! candidates each one stands for, so the fire spreads at the same
//! average speed while the work per brick stays bounded however much of
//! it burns.

use glam::IVec3;
use lithium_core::destruct::SettleCommand;
use lithium_core::{CommandKind, MaterialRegistry};
use serde::{Deserialize, Serialize};

use super::{EMBER_PLACE, FIRE_BURN, FIRE_IGNITE, Palette, name_of};
use crate::rng::SimRng;
use crate::rule::{Activity, Cause, ChangeSink, FixedPoint, MaterialSet, Rule, RuleId, RuleMode};
use crate::view::SimView;
use lithium_core::wind::PrevailingWind;

/// One in Q16.
pub(crate) const ONE: u32 = 65536;
/// Payload bit of the dimming entry (the low byte is the fuel).
const DIM: u16 = 0x100;
/// Burn time of an ember a command placed (no fuel known), ticks.
const PLACED_BURN: u32 = 60;
/// Wind speed of full downwind weight, quarter m/s (6 m/s).
const WIND_REF_Q: u32 = 24;

/// The fire's settings: `rules.toml`'s `[fire]` table (hashed into the
/// registry's version, which saves record).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FireConfig {
    /// Fuel voxels near embers one ignition run evaluates per brick (0:
    /// every one). Each run is every 2 ticks; a brick with more
    /// candidates evaluates this many, picked pseudo-randomly, with
    /// their odds scaled up to keep the spread's average speed.
    pub budget: u16,
}

impl Default for FireConfig {
    fn default() -> Self {
        Self {
            budget: DEFAULT_BUDGET,
        }
    }
}

/// [`FireConfig::budget`]'s default: measured on the
/// burning copse (`tests/bench.rs`, `forest_fire_cost`) to cut the
/// ignition work about fourfold with the spread's pace unchanged (the
/// `fire.rs` tests' fronts).
pub const DEFAULT_BUDGET: u16 = 32;

/// How one material burns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fuel {
    /// Per-evaluation base ignition chance `pi_m` in Q16 (0: not fuel).
    pub ignite_q16: u32,
    /// Burn time `T_m` in ticks.
    pub burn_ticks: u32,
    /// What the voxel becomes.
    pub product: u8,
    /// Whether its burn-out may leave something hanging (it holds things
    /// up, or it is a tree's wood): the burn-out then asks the world to
    /// settle around it ([`lithium_core::CommandKind::Settle`]).
    pub settles: bool,
    /// A tree's foliage: its burn-out settles only when it touches
    /// something it may hold (not air, foliage or flame); the foliage
    /// checks see to the leaves around it.
    pub foliage: bool,
}

/// One row of the fire's fuel table: `rules.toml` `[[fuel]]`
/// (simulation-math §16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FuelRow {
    /// The material that burns.
    pub material: String,
    /// Its base ignition chance per evaluation, per million (`pi_m`).
    pub ignite_ppm: u32,
    /// How long it burns, ticks (`T_m`).
    pub burn_ticks: u32,
    /// What it leaves (empty: air).
    #[serde(default)]
    pub product: String,
}

impl FuelRow {
    /// The first material this row names that `materials` lacks.
    pub fn unknown<'a>(&'a self, materials: &MaterialRegistry) -> Option<&'a str> {
        [&self.material, &self.product]
            .into_iter()
            .find(|m| !m.is_empty() && materials.id_of(m).is_none())
            .map(String::as_str)
    }
}

/// What sets fires outside the fire rules needs of them (lightning): the
/// ember and the fuel table, resolved against the pack
/// ([`crate::RuleRegistry::ignition`]).
#[derive(Debug, Clone)]
pub struct Ignition {
    /// The ember material (0: the pack has none, nothing ignites).
    pub ember: u8,
    /// The fuel table.
    pub fuel: Flammability,
}

/// The fire table: per material, how it burns (simulation-math §16).
#[derive(Debug, Clone)]
pub struct Flammability {
    /// Indexed by material id.
    pub fuel: Vec<Fuel>,
}

impl Flammability {
    /// The table of `rows` resolved in `materials` (a row naming a
    /// material the pack lacks is skipped, a missing product leaves air;
    /// `RulesFile::check` refuses both in a pack's file).
    pub fn from_rows(rows: &[FuelRow], materials: &MaterialRegistry) -> Self {
        let q = |ppm: u32| (ppm as f64 / 1e6 * ONE as f64).round() as u32;
        let mut fuel = vec![Fuel::default(); 256];
        for row in rows {
            if let Some(id) = materials.id_of(&row.material) {
                let flags = materials.get(id).flags;
                let tree = flags & lithium_core::materials::FLAG_TREE != 0;
                let foliage = tree && flags & lithium_core::materials::FLAG_FOLIAGE != 0;
                fuel[id as usize] = Fuel {
                    ignite_q16: q(row.ignite_ppm),
                    burn_ticks: row.burn_ticks,
                    product: materials.id_of(&row.product).unwrap_or(0),
                    settles: materials.physics(id).supports || tree && !foliage,
                    foliage,
                };
            }
        }
        Self { fuel }
    }

    /// The fuel materials.
    pub fn fuels(&self) -> MaterialSet {
        let mut s = MaterialSet::EMPTY;
        for (m, f) in self.fuel.iter().enumerate() {
            if f.ignite_q16 > 0 {
                s.insert(m as u8);
            }
        }
        s
    }
}

/// `round(a * b / 65536)` for Q16 values.
#[inline]
pub(crate) fn mul_q16(a: u32, b: u32) -> u32 {
    ((a as u64 * b as u64 + 0x8000) >> 16) as u32
}

/// Integer square root (floor).
fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = (n as f64).sqrt() as u64;
    while x * x > n {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= n {
        x += 1;
    }
    x
}

/// One offset of the fire's neighbourhood: from a fuel voxel to a
/// burning one within Chebyshev distance 2, its slope term (Q16, signed),
/// the cosine (Q16, clamped at 0) between the spread direction and each of
/// the 16 wind sectors, and whether it is a near (distance 1) offset
/// (simulation-math §7.1).
#[derive(Debug, Clone, Copy)]
struct Offset {
    off: IVec3,
    delta: isize,
    slope: i64,
    cos: [i64; 16],
    near: bool,
}

/// The 124 offsets with everything but the wind's speed worked out.
fn offsets() -> Vec<Offset> {
    let mut out = Vec::with_capacity(124);
    for dz in -2..=2i32 {
        for dy in -2..=2i32 {
            for dx in -2..=2i32 {
                let off = IVec3::new(dx, dy, dz);
                if off == IVec3::ZERO {
                    continue;
                }
                // Delta = target - source = -off.
                let d = -off;
                let slope: i64 = match d.y.signum() {
                    1 => 2 * ONE as i64,
                    0 => 0,
                    _ => -39322,
                };
                let len2 = (d.x * d.x + d.z * d.z) as u64;
                let cos = std::array::from_fn(|sector| {
                    if len2 == 0 {
                        return 0;
                    }
                    let (wx, wz) = PrevailingWind {
                        sector: sector as u8,
                        speed_q: 0,
                    }
                    .dir_q16();
                    let len_q16 = isqrt(len2 << 32) as i64;
                    let dot = wx * d.x as i64 + wz * d.z as i64;
                    (dot * ONE as i64 / len_q16).max(0)
                });
                out.push(Offset {
                    off,
                    delta: crate::view::Window::delta(off),
                    slope,
                    cos,
                    near: off.abs().max_element() == 1,
                });
            }
        }
    }
    out
}

/// The weight `omega * w(Delta)` (Q16) of offset `o` under the prevailing
/// wind's sector and speed factor `speed` (Q16 of the reference speed).
#[inline]
fn weight(o: &Offset, sector: usize, speed: i64) -> u32 {
    let wind_w = 2 * o.cos[sector] * speed / ONE as i64;
    let w = (ONE as i64 + o.slope + wind_w).max(0) as u32;
    if o.near { w } else { w / 4 }
}

/// The direction weights of every offset for prevailing wind `wind`.
#[cfg(test)]
fn hazard_table(wind: PrevailingWind) -> Vec<(IVec3, u32)> {
    let (sector, speed) = wind_terms(wind);
    offsets()
        .iter()
        .map(|o| (o.off, weight(o, sector, speed)))
        .collect()
}

/// The sector and the speed factor (Q16, at most one) of `wind`.
fn wind_terms(wind: PrevailingWind) -> (usize, i64) {
    let speed = (wind.speed_q as u32 * ONE / WIND_REF_Q).min(ONE) as i64;
    ((wind.sector % 16) as usize, speed)
}

/// Schedule the dimming and the burn-out of an ember lit at the sink's
/// tick from `fuel` (material), burn time `ticks`, jitter draw `r`.
pub(crate) fn schedule_burn(out: &mut ChangeSink, v: IVec3, fuel: u8, ticks: u32, r: u32) {
    let t = out.tick();
    // floor(T (3/4 + u/2)), u = (r >> 16) / 2^16.
    let factor = 49152 + (r >> 17);
    let dur = ((ticks as u64 * factor as u64) >> 16).max(2);
    let dim = (dur * 3 / 4).max(1);
    out.schedule_at(v, FIRE_BURN, t + dim, 0, DIM | fuel as u16);
    out.schedule_at(v, FIRE_BURN, t + dur, 1, fuel as u16);
}

/// Wake the bricks within 3 voxels of `v` (ignition reaches 2 voxels;
/// radius 3 keeps the brick wake margin consistent), so a sleeping
/// neighbour brick notices the fire.
pub(crate) fn wake_around(out: &mut ChangeSink, v: IVec3) {
    for dz in [-3, 3] {
        for dy in [-3, 3] {
            for dx in [-3, 3] {
                out.wake(v + IVec3::new(dx, dy, dz));
            }
        }
    }
}

/// `fire_ignite`: periodic every 2 ticks on fuel within 2 voxels of an
/// ember. The wind's sector and speed are the world's quantised
/// prevailing wind at the tick.
#[derive(Debug)]
pub struct FireRule {
    pal: Palette,
    table: Flammability,
    config: FireConfig,
    fuels: MaterialSet,
    burning: MaterialSet,
    offsets: Vec<Offset>,
    /// Burning materials as a byte table.
    burning_lut: [bool; 256],
}

impl FireRule {
    /// The rule for `pal`'s embers and `table`'s fuels, under `config`.
    pub fn new(pal: Palette, table: Flammability, config: FireConfig) -> Self {
        let burning = pal.burning();
        Self {
            config,
            fuels: table.fuels(),
            offsets: offsets(),
            burning_lut: std::array::from_fn(|m| burning.contains(m as u8)),
            burning,
            pal,
            table,
        }
    }
}

impl Rule for FireRule {
    fn id(&self) -> RuleId {
        FIRE_IGNITE
    }
    fn name(&self) -> &str {
        name_of(FIRE_IGNITE)
    }
    fn triggers(&self) -> MaterialSet {
        self.fuels
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Periodic {
            every: 2,
            near: self.burning,
            reach: 2,
            budget: self.config.budget,
        }
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::NeedsForeign(self.burning)
    }
    fn hash_params(&self, h: &mut lithium_core::hash::StableHasher) {
        h.write_u32(self.config.budget as u32);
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
        let f = self.table.fuel[m as usize];
        if f.ignite_q16 == 0 {
            return Activity::Idle;
        }
        let (sector, speed) = wind_terms(view.world().wind.prevailing());
        let mut survive = ONE;
        let mut burn = |w: u32| {
            let p = mul_q16(f.ignite_q16, w).min(ONE);
            survive = mul_q16(survive, ONE - p);
        };
        match view.window(v) {
            Some(win) => {
                for o in &self.offsets {
                    if self.burning_lut[win.at(o.delta) as usize] {
                        burn(weight(o, sector, speed));
                    }
                }
            }
            None => {
                for o in &self.offsets {
                    if self.burning.contains(view.get(v + o.off)) {
                        burn(weight(o, sector, speed));
                    }
                }
            }
        }
        if survive == ONE {
            return Activity::Idle;
        }
        // A budgeted run's voxel stands for `weight` candidates: its odds
        // scale up so the expected ignitions are those of a full run.
        let odds = match cause {
            Cause::Periodic { weight_q16 } => {
                (((ONE - survive) as u64 * weight_q16 as u64) >> 16).min(ONE as u64) as u32
            }
            _ => ONE - survive,
        };
        if (rng.draw(1) >> 16) >= odds {
            // A burning neighbour: stay awake.
            return Activity::Active;
        }
        out.set(v, self.pal.ember);
        schedule_burn(out, v, m, f.burn_ticks, rng.draw(2));
        wake_around(out, v);
        Activity::Active
    }
}

/// `fire_burn`: scheduled; the dimming entry turns an ember into a dying
/// one, the burn-out entry turns a burning voxel into its fuel's product
/// and scorches grass right below it to ash; a burn-out of a fuel that
/// [settles](Fuel::settles) issues a settle of that voxel (the tick
/// merges its settles into one command).
/// A voxel that is no longer burning ignores both (lazy cancellation).
#[derive(Debug)]
pub struct BurnRule {
    pal: Palette,
    table: Flammability,
}

impl BurnRule {
    /// The rule for `pal`'s embers and `table`'s products.
    pub fn new(pal: Palette, table: Flammability) -> Self {
        Self { pal, table }
    }

    /// Whether a face neighbour of `v` is something burnt foliage may
    /// have held: not air, foliage or burning.
    fn holds_something(&self, view: &SimView, v: IVec3) -> bool {
        let burning = self.pal.burning();
        IVec3::AXES.iter().flat_map(|&a| [v + a, v - a]).any(|n| {
            let m = view.get(n);
            m != 0 && !self.table.fuel[m as usize].foliage && !burning.contains(m)
        })
    }
}

impl Rule for BurnRule {
    fn id(&self) -> RuleId {
        FIRE_BURN
    }
    fn name(&self) -> &str {
        name_of(FIRE_BURN)
    }
    fn triggers(&self) -> MaterialSet {
        self.pal.burning()
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Scheduled
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::Triggered
    }

    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        cause: Cause,
        _rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        let Cause::Scheduled { payload } = cause else {
            return Activity::Idle;
        };
        let m = view.get(v);
        if payload & DIM != 0 {
            if m == self.pal.ember {
                out.set(v, self.pal.ember_dying);
            }
        } else if m == self.pal.ember || m == self.pal.ember_dying {
            let fuel = (payload & 0xFF) as usize;
            let f = self.table.fuel[fuel];
            out.set(v, f.product);
            if f.settles || f.foliage && self.holds_something(view, v) {
                out.command(v, CommandKind::Settle(SettleCommand::new([v])));
            }
            // A flame on grass scorches it: burnt meadow is ash, which
            // grass regrows over (and blades sprout on) from the edges.
            let below = v - IVec3::Y;
            if view.get(below) == self.pal.grass {
                out.set(below, self.pal.ash);
            }
            wake_around(out, v);
        }
        Activity::Active
    }
}

/// `ember_place`: an ember a command wrote (a brush, the ignite key, an
/// undo) burns out like one lit by fire, leaving air: igniting is just
/// placing an ember.
#[derive(Debug)]
pub struct EmberPlaceRule {
    pal: Palette,
}

impl EmberPlaceRule {
    /// The rule for `pal`'s embers.
    pub fn new(pal: Palette) -> Self {
        Self { pal }
    }
}

impl Rule for EmberPlaceRule {
    fn id(&self) -> RuleId {
        EMBER_PLACE
    }
    fn name(&self) -> &str {
        name_of(EMBER_PLACE)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.pal.ember])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::OnPlace
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::Triggered
    }

    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if !matches!(cause, Cause::Placed { .. }) || view.get(v) != self.pal.ember {
            return Activity::Idle;
        }
        schedule_burn(out, v, 0, PLACED_BURN, rng.draw(1));
        wake_around(out, v);
        Activity::Active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hazard_weights_follow_slope_and_wind() {
        let calm = hazard_table(PrevailingWind {
            sector: 0,
            speed_q: 0,
        });
        let w = |t: &[(IVec3, u32)], off: IVec3| t.iter().find(|e| e.0 == off).unwrap().1;
        // A burning voxel below (offset -Y): the fuel is above the flame.
        assert_eq!(w(&calm, IVec3::NEG_Y), 3 * ONE);
        assert_eq!(w(&calm, IVec3::X), ONE);
        assert_eq!(w(&calm, IVec3::Y), ONE - 39322);
        assert_eq!(w(&calm, IVec3::new(2, 0, 0)), ONE / 4);
        // Wind towards +x at 6 m/s: fuel downwind of the flame (the flame
        // at -x) gets 1 + 2.
        let windy = hazard_table(PrevailingWind {
            sector: 0,
            speed_q: 24,
        });
        assert_eq!(w(&windy, IVec3::NEG_X), 3 * ONE);
        assert_eq!(w(&windy, IVec3::X), ONE);
        assert_eq!(calm.len(), 124);
        assert_eq!(isqrt(2 << 32), 92681);
    }
}
