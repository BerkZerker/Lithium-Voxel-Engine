//! The fields of the terrain's landmarks on [`Fields`]: the craters
//! ([`super::scars`]) and the tepuis ([`super::tepuis`]), each a mask
//! other stages read, and the ground they stand on.

use super::field::Fields;
use super::field::smoothstep;
use super::landforms::{LEVEL_REACH, LEVEL_SLOPE};
use super::relief::{DetailInput, ReliefSample};
use super::scars::ScarSample;
use super::tepuis::{TepuiEnv, TepuiSample, Tepuis};

impl Fields {
    /// The crater at `(x, z)`, if the point lies in one: its influence
    /// (`1 - q`, 1 at the centre, 0 at the fringe's edge), centre, radius
    /// and level ([`super::scars`]).
    #[inline]
    pub fn scar_at(&self, x: f32, z: f32) -> Option<ScarSample> {
        if !self.scars.any() {
            return None;
        }
        self.scars.at(
            &|x, z| self.height_without_scars(x, z),
            self.sea_level,
            x,
            z,
        )
    }

    /// The scar influence at `(x, z)` in `[0, 1]`: 1 at a crater's centre,
    /// falling to 0 at its fringe's outer edge, 0 outside every crater.
    #[inline]
    pub fn scar_influence(&self, x: f32, z: f32) -> f32 {
        self.scar_at(x, z).map_or(0.0, |s| s.influence)
    }

    /// The craters whose centres lie within `reach` metres of `(x, z)`,
    /// nearest first (`q` in each holds its distance in radii).
    pub fn scars_near(&self, x: f32, z: f32, reach: f32) -> Vec<ScarSample> {
        self.scars.near(
            &|x, z| self.height_without_scars(x, z),
            self.sea_level,
            x,
            z,
            reach,
        )
    }

    /// [`Fields::height`] without the craters (what a crater's level is
    /// measured on): the tepuis stand on the landforms' ground.
    #[inline]
    pub fn height_without_scars(&self, x: f32, z: f32) -> f32 {
        self.height_without_scars_with(x, z, true)
    }

    /// [`Fields::height_without_scars`], with or without the terrain
    /// detail.
    #[inline]
    pub(super) fn height_without_scars_with(&self, x: f32, z: f32, detail: bool) -> f32 {
        let h = self.landform_height_with(x, z, detail);
        match self.tepui_at(x, z) {
            Some(s) => self.tepuis.as_ref().map_or(h, |t| t.shape(&s, x, z, h)),
            None => h,
        }
    }

    /// The tepui at `(x, z)`, if the point lies on one or its apron
    /// ([`super::tepuis`]).
    #[inline]
    pub fn tepui_at(&self, x: f32, z: f32) -> Option<TepuiSample> {
        let t = self.tepuis.as_ref()?;
        self.with_tepui_env(t, |env| t.at(env, x, z))
    }

    /// The tepui top influence at `(x, z)` in `[0, 1]`: 1 on a tepui's
    /// top and wall, 0 off its apron.
    #[inline]
    pub fn tepui_influence(&self, x: f32, z: f32) -> f32 {
        self.tepui_at(x, z).map_or(0.0, |s| s.influence)
    }

    /// The tepuis whose centres lie within `reach` metres of `(x, z)`,
    /// nearest first (`e` in each holds its distance).
    pub fn tepuis_near(&self, x: f32, z: f32, reach: f32) -> Vec<TepuiSample> {
        self.tepuis.as_ref().map_or_else(Vec::new, |t| {
            self.with_tepui_env(t, |env| t.near(env, x, z, reach))
        })
    }

    /// What a tepui's site is measured and accepted on: the landforms'
    /// ground, a host biome at its centre, land over the sea and no
    /// crater within its reach.
    #[inline]
    fn with_tepui_env<R>(&self, t: &Tepuis, f: impl FnOnce(&TepuiEnv<'_>) -> R) -> R {
        f(&TepuiEnv {
            ground: &|x, z| self.landform_height(x, z),
            accept: &|x, z, level, reach| {
                level > self.sea_level + 2.0
                    && !self.scars.touches(x, z, reach)
                    && t.hosts(x, z, level, self.sea_level)
            },
        })
    }

    /// The relief with the region layer and the biomes' own landforms
    /// (no tepuis, no craters).
    #[inline]
    pub(super) fn landform_height(&self, x: f32, z: f32) -> f32 {
        self.landform_height_with(x, z, true)
    }

    /// The relief with the region layer and its masks, under the biomes'
    /// own landforms (what they stand on).
    pub fn relief_sample(&self, x: f32, z: f32) -> ReliefSample {
        match &self.landforms {
            Some(l) => l.relief_sample(&self.relief, x, z),
            None => self.relief.sample(x, z),
        }
    }

    /// [`Fields::landform_height`], with or without the terrain detail.
    fn landform_height_with(&self, x: f32, z: f32, detail: bool) -> f32 {
        let input = |r: &ReliefSample, rough: f32| DetailInput {
            ground: r.height,
            sea: self.sea_level,
            mountain: r.mountain,
            valley: r.valley,
            erosion: r.erosion,
            rough,
        };
        match &self.landforms {
            Some(l) => {
                let r = l.relief_sample(&self.relief, x, z);
                let h = r.height;
                let s = l.at(x, z, h);
                let mut out = h + s.offset;
                let mut keep = 1.0 - s.calm;
                if s.fill.0 > 0.0 {
                    // An ice sheet: the hollows filled to the land's
                    // smoothed level plus its thickness, smooth ice (no
                    // detail); higher ground pokes through.
                    let (level, _) = l.level(&self.relief, x, z);
                    let up = (level + s.fill.1 - h).max(0.0);
                    let fill = s.fill.0.min(1.0);
                    out += fill * up;
                    keep *= 1.0 - fill * smoothstep(0.0, 2.0, up);
                }
                if s.level > 0.0 {
                    // A playa's floor: levelled where the land is near
                    // level, the pull bounded (and no detail on it).
                    let (level, slope) = l.level(&self.relief, x, z);
                    let flat = 1.0 - smoothstep(LEVEL_SLOPE.0, LEVEL_SLOPE.1, slope);
                    out += s.level * flat * (level - h).clamp(-LEVEL_REACH, LEVEL_REACH);
                    keep *= 1.0 - (s.level * flat).min(1.0);
                }
                if detail && self.detail.is_on() && keep > 0.0 {
                    let ground = |x, z| l.relief_height(&self.relief, x, z);
                    out += keep * self.detail.at(x, z, &input(&r, s.rough), l.id(), &ground);
                }
                out
            }
            None if detail && self.detail.is_on() => {
                let r = self.relief.sample(x, z);
                let ground = |x, z| self.relief.height(x, z);
                r.height + self.detail.at(x, z, &input(&r, 1.0), 0, &ground)
            }
            None => self.relief.height(x, z),
        }
    }
}
