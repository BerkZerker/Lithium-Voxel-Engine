//! Grass growth: the carpet spreads onto disturbed, exposed dirt or ash
//! next to grass and dies under an opaque voxel; blades sprout on new
//! grass and grow back on grass whose blade was cut, from the generator's
//! blade for that column, so regrowth looks like generated meadow.

use std::sync::Arc;

use glam::IVec3;
use lithium_core::hash::StableHasher;
use lithium_core::materials::AIR;
use serde::{Deserialize, Serialize};

use super::{BLADE_REGROW, BLADE_SPROUT, GRASS_DEATH, GRASS_SPREAD, Palette, name_of};
use crate::growth::GrowthSource;
use crate::rng::{SimRng, threshold};
use crate::rule::{Activity, Cause, ChangeSink, FixedPoint, MaterialSet, Rule, RuleId, RuleMode};
use crate::view::SimView;

/// How fast grass comes back (simulation-math §8): the content pack's
/// `[growth]` table in `rules.toml`, read by the grass rules and hashed
/// into the rule registry's version (saves record it). The defaults green a
/// 4 m crater over in about 5-10 minutes at 20 ticks per second;
/// `--sim-tps` fast-forwards tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GrowthConfig {
    /// A random draw on disturbed, exposed dirt or ash next to grass
    /// converts it with probability `1 / spread_one_in` (the spread
    /// rate; the front moves at `R(R+1)/2 q / spread_one_in` voxels per
    /// tick, simulation-math §6).
    pub spread_one_in: u32,
    /// How far grass reaches sideways, voxels (`R`, 1-3); it reaches one
    /// voxel up or down.
    pub spread_reach: u8,
    /// Ticks from a voxel turning to grass to its blade sprouting: at
    /// least `sprout_min_ticks`, plus up to `sprout_span_ticks` more.
    pub sprout_min_ticks: u32,
    /// The spread of the sprout delay, ticks.
    pub sprout_span_ticks: u32,
    /// Ticks from a grass voxel's blade being cut (the voxel above it
    /// becoming air) to its blade growing back: at least
    /// `regrow_min_ticks` (at most 65 535), plus up to
    /// `regrow_span_ticks` more.
    pub regrow_min_ticks: u32,
    /// The spread of the regrowth delay, ticks.
    pub regrow_span_ticks: u32,
    /// Delay of the death check after the voxel above grass changed,
    /// ticks (a passing object does not kill grass).
    pub death_delay_ticks: u16,
    /// Ash does not grow over while a burning voxel lies within the
    /// spread reach: burnt ground stays ash while the fire is near.
    pub ash_waits_for_fire: bool,
}

impl Default for GrowthConfig {
    fn default() -> Self {
        Self {
            spread_one_in: 20,
            spread_reach: 2,
            sprout_min_ticks: 600,
            sprout_span_ticks: 1200,
            regrow_min_ticks: 2400,
            regrow_span_ticks: 3600,
            death_delay_ticks: 100,
            ash_waits_for_fire: true,
        }
    }
}

impl GrowthConfig {
    /// Why the settings are unusable, if they are.
    pub fn problem(&self) -> Option<String> {
        if self.spread_one_in == 0 || !(1..=3).contains(&self.spread_reach) {
            return Some(format!(
                "[growth]: spread_one_in must be at least 1 and spread_reach 1-3 ({self:?})"
            ));
        }
        (!(1..=u16::MAX as u32).contains(&self.regrow_min_ticks)).then(|| {
            format!(
                "[growth]: regrow_min_ticks must be 1 to 65535 (is {})",
                self.regrow_min_ticks
            )
        })
    }

    /// Feed every field to `h` in declaration order.
    pub fn hash_into(&self, h: &mut StableHasher) {
        h.write_u32(self.spread_one_in);
        h.write_u32(self.spread_reach as u32);
        h.write_u32(self.sprout_min_ticks);
        h.write_u32(self.sprout_span_ticks);
        h.write_u32(self.regrow_min_ticks);
        h.write_u32(self.regrow_span_ticks);
        h.write_u32(self.death_delay_ticks as u32);
        h.write_u32(self.ash_waits_for_fire as u32);
    }
}

/// `grass_spread`: random (p = `1 / spread_one_in` per draw) on dirt and
/// ash; converts a voxel that is disturbed (a command or rule changed it
/// or a neighbour, so generated slopes never creep), exposed (air or
/// foliage above) and within `spread_reach` voxels horizontally and 1
/// vertically of grass; ash waits while an ember burns in that window.
#[derive(Debug)]
pub struct GrassSpreadRule {
    pal: Palette,
    config: GrowthConfig,
}

impl GrassSpreadRule {
    /// The rule for `pal`'s grass, dirt and ash, at `config`'s rate.
    pub fn new(pal: Palette, config: GrowthConfig) -> Self {
        Self { pal, config }
    }

    fn eligible(&self, view: &SimView, v: IVec3) -> bool {
        if !view.disturbed(v) || !view.is_open(view.get(v + IVec3::Y)) {
            return false;
        }
        let r = self.config.spread_reach.clamp(1, 3) as i32;
        let wait = self.config.ash_waits_for_fire && view.get(v) == self.pal.ash;
        let mut grass = false;
        for dy in -1..=1 {
            for dz in -r..=r {
                for dx in -r..=r {
                    let d = IVec3::new(dx, dy, dz);
                    if d == IVec3::ZERO {
                        continue;
                    }
                    let m = view.get(v + d);
                    if wait && (m == self.pal.ember || m == self.pal.ember_dying) {
                        return false;
                    }
                    grass |= m == self.pal.grass;
                    if grass && !wait {
                        return true;
                    }
                }
            }
        }
        grass
    }
}

impl Rule for GrassSpreadRule {
    fn id(&self) -> RuleId {
        GRASS_SPREAD
    }
    fn name(&self) -> &str {
        name_of(GRASS_SPREAD)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.pal.dirt, self.pal.ash])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::Random {
            threshold: threshold(1, self.config.spread_one_in.max(1) as u64),
        }
    }
    fn hash_params(&self, h: &mut StableHasher) {
        self.config.hash_into(h);
    }
    fn fixed_point(&self) -> FixedPoint {
        FixedPoint::NeedsDisturbed
    }

    fn tick(
        &self,
        view: &SimView,
        v: IVec3,
        _cause: Cause,
        rng: SimRng,
        out: &mut ChangeSink,
    ) -> Activity {
        if !self.eligible(view, v) {
            return Activity::Idle;
        }
        out.set(v, self.pal.grass);
        let c = &self.config;
        let delay = c.sprout_min_ticks as u64 + (rng.draw(1) % (c.sprout_span_ticks + 1)) as u64;
        out.schedule_at(v, BLADE_SPROUT, out.tick() + delay, 0, 0);
        // Grass reaches `R` voxels: wake sleeping bricks it now reaches.
        let r = c.spread_reach.clamp(1, 3) as i32;
        for dz in [-r, r] {
            for dy in [-1, 1] {
                for dx in [-r, r] {
                    out.wake(v + IVec3::new(dx, dy, dz));
                }
            }
        }
        Activity::Active
    }
}

/// `grass_death`: on a face neighbour's change, a check after
/// [`GrowthConfig::death_delay_ticks`]: grass under an opaque voxel
/// becomes dirt.
#[derive(Debug)]
pub struct GrassDeathRule {
    pal: Palette,
    config: GrowthConfig,
}

impl GrassDeathRule {
    /// The rule for `pal`'s grass and dirt.
    pub fn new(pal: Palette, config: GrowthConfig) -> Self {
        Self { pal, config }
    }
}

impl Rule for GrassDeathRule {
    fn id(&self) -> RuleId {
        GRASS_DEATH
    }
    fn name(&self) -> &str {
        name_of(GRASS_DEATH)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.pal.grass])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::OnNeighbourChange {
            delay: self.config.death_delay_ticks,
        }
    }
    fn hash_params(&self, h: &mut StableHasher) {
        h.write_u32(self.config.death_delay_ticks as u32);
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
        if !matches!(cause, Cause::Scheduled { .. }) || view.get(v) != self.pal.grass {
            return Activity::Idle;
        }
        if !view.is_open(view.get(v + IVec3::Y)) {
            out.set(v, self.pal.dirt);
        }
        Activity::Active
    }
}

/// `blade_regrow`: on a face neighbour's change, a check after
/// [`GrowthConfig::regrow_min_ticks`]: grass with air above (its blade
/// was cut, burnt or dug away) schedules `blade_sprout` up to
/// [`GrowthConfig::regrow_span_ticks`] later, so a mown meadow grows
/// back blade by blade, not all at once. Where the generator grows no
/// blade the sprout grows nothing.
#[derive(Debug)]
pub struct BladeRegrowRule {
    pal: Palette,
    config: GrowthConfig,
}

impl BladeRegrowRule {
    /// The rule for `pal`'s grass at `config`'s pace.
    pub fn new(pal: Palette, config: GrowthConfig) -> Self {
        Self { pal, config }
    }
}

impl Rule for BladeRegrowRule {
    fn id(&self) -> RuleId {
        BLADE_REGROW
    }
    fn name(&self) -> &str {
        name_of(BLADE_REGROW)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.pal.grass])
    }
    fn mode(&self) -> RuleMode {
        RuleMode::OnNeighbourChange {
            delay: self.config.regrow_min_ticks.clamp(1, u16::MAX as u32) as u16,
        }
    }
    fn hash_params(&self, h: &mut StableHasher) {
        h.write_u32(self.config.regrow_min_ticks);
        h.write_u32(self.config.regrow_span_ticks);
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
        if !matches!(cause, Cause::Scheduled { .. })
            || view.get(v) != self.pal.grass
            || view.get(v + IVec3::Y) != AIR
        {
            return Activity::Idle;
        }
        let jitter = (rng.draw(1) % self.config.regrow_span_ticks.saturating_add(1)) as u64;
        out.schedule_at(v, BLADE_SPROUT, out.tick() + 1 + jitter, 0, 0);
        Activity::Active
    }
}

/// `blade_sprout`: scheduled after a spread or a regrowth check; grass
/// with air above grows the blade the [`GrowthSource`] says grows on its
/// column, into air only.
#[derive(Debug)]
pub struct BladeSproutRule {
    pal: Palette,
    growth: Arc<dyn GrowthSource>,
}

impl BladeSproutRule {
    /// The rule for `pal`'s grass with blades from `growth`.
    pub fn new(pal: Palette, growth: Arc<dyn GrowthSource>) -> Self {
        Self { pal, growth }
    }
}

impl Rule for BladeSproutRule {
    fn id(&self) -> RuleId {
        BLADE_SPROUT
    }
    fn name(&self) -> &str {
        name_of(BLADE_SPROUT)
    }
    fn triggers(&self) -> MaterialSet {
        MaterialSet::of(&[self.pal.grass])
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
        if !matches!(cause, Cause::Scheduled { .. })
            || view.get(v) != self.pal.grass
            || view.get(v + IVec3::Y) != AIR
        {
            return Activity::Idle;
        }
        self.growth.blade(v.x, v.z, &mut |off, m| {
            let p = v + IVec3::Y + off;
            if view.get(p) == AIR {
                out.set(p, m);
            }
        });
        Activity::Active
    }
}
