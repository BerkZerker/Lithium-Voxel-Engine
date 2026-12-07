//! The relief's coast forms (generation-math §3):
//! **sea cliffs**, a step the land takes just seaward of the coastline
//! where the erosion is low, and **fjords**, the valleys drowned below
//! the sea where they reach such a coast: a U-shaped trough along the
//! valley field's zero lines whose floor falls from over the sea at its
//! head to deep under it at the mouth, so the sea fills it.

use serde::{Deserialize, Serialize};

use super::ReliefConfig;
use crate::math::noise::{Octaves, fbm2, gradient2};
use crate::math::profile::{Profile, ProfilePoints};
use crate::terrain::field::smoothstep;
use crate::terrain::scars::hash_profile;

/// How far the sea cliffs' coastline is moved, metres (about one spread
/// of a two-octave fBm times this; the cliff's step is limited to land
/// shares 0.6-0.97 around the coast, far wider than the move).
const COAST_WARP: f32 = 120.0;

/// The continent field's value at the coastline: where the land share
/// `smoothstep(-0.32, 0.02, c)` is 0.84, the frame's sea level.
const COAST_C: f32 = -0.072;

/// Fjords: valleys drowned where they reach a coast of low erosion. Off
/// when `depth` is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FjordConfig {
    /// Depth of the floor under the sea at the mouth by erosion,
    /// `[[erosion permille, depth centimetres], ...]` (empty: no fjords;
    /// none where it is 0).
    pub depth: ProfilePoints,
    /// Half width of the trough in the valley field's units, per mille
    /// (the river valleys' is `valley_width_permille`).
    pub width_permille: u32,
    /// How far inland the trough reaches past the coastline, in the
    /// continent field's units, per mille.
    pub reach_permille: u32,
    /// The floor at the head, centimetres over the sea level (0).
    pub head_cm: u32,
}

impl FjordConfig {
    /// No fjords.
    pub const OFF: Self = Self {
        depth: ProfilePoints::NONE,
        width_permille: 250,
        reach_permille: 200,
        head_cm: 300,
    };

    /// Whether any fjord can form.
    pub fn is_on(&self) -> bool {
        !self.depth.is_empty()
    }

    /// Feed every field to `h`.
    pub fn hash_into(&self, h: &mut lithium_core::hash::StableHasher) {
        hash_profile(h, &self.depth);
        for v in [self.width_permille, self.reach_permille, self.head_cm] {
            h.write_u32(v);
        }
    }

    /// Why the parameters cannot make fjords, if they cannot.
    pub fn check(&self) -> Result<(), String> {
        self.depth.check()?;
        if self.is_on() && (self.width_permille == 0 || self.reach_permille == 0) {
            return Err("fjords need a width and a reach".into());
        }
        Ok(())
    }
}

impl Default for FjordConfig {
    fn default() -> Self {
        Self::OFF
    }
}

/// The coast forms of a [`ReliefConfig`], resolved.
#[derive(Debug, Clone, Copy)]
pub(super) struct Coast {
    sea_cliffs: Profile,
    fjord_depth: Profile,
    fjord_width: f32,
    fjord_reach: f32,
    fjord_head: f32,
}

/// Where a coast form is evaluated: the continent field's seed, the
/// point, the warped point, and what the relief has read there.
pub(super) struct CoastInput {
    pub s_cont: u32,
    pub inv_continent: f32,
    pub p: (f32, f32),
    pub w: (f32, f32),
    /// The continent field.
    pub c: f32,
    /// The land share.
    pub land: f32,
    pub erosion: f32,
}

impl Coast {
    pub(super) fn new(c: &ReliefConfig) -> Self {
        let f = &c.fjords;
        Self {
            sea_cliffs: Profile::of(&c.sea_cliffs, 0.001, 0.01, 0.0),
            fjord_depth: Profile::of(&f.depth, 0.001, 0.01, 0.0),
            fjord_width: (f.width_permille as f32 / 1000.0).max(1e-3),
            fjord_reach: (f.reach_permille as f32 / 1000.0).max(1e-3),
            fjord_head: f.head_cm as f32 / 100.0,
        }
    }

    /// The sea cliffs' step at the point, metres: where the erosion is
    /// low the land rises just seaward of where the frame meets the sea
    /// (a land share of about 0.84), so the step stands in the water.
    /// The step follows the continent at a point moved by up to about
    /// 120 m (headlands, coves, the odd detached stack), and its height
    /// swings by a quarter along the coast.
    pub(super) fn cliff(&self, i: &CoastInput) -> f32 {
        if !self.sea_cliffs.is_some() || i.land <= 0.6 || i.land >= 0.97 {
            return 0.0;
        }
        let k = self.sea_cliffs.at(i.erosion);
        if k <= 0.0 {
            return 0.0;
        }
        let o2 = Octaves::new(2);
        let (u, v) = (i.p.0 * (1.0 / 70.0), i.p.1 * (1.0 / 70.0));
        let (dx, dz) = (
            COAST_WARP * fbm2(i.s_cont ^ 0x5EA, u, v, o2),
            COAST_WARP * fbm2(i.s_cont ^ 0x5EC, u, v, o2),
        );
        let c2 = fbm2(
            i.s_cont,
            (i.w.0 + dx) * i.inv_continent,
            (i.w.1 + dz) * i.inv_continent,
            Octaves::new(3),
        );
        let land2 = smoothstep(-0.32, 0.02, c2);
        let k = k * (1.0 + 0.25 * gradient2(i.s_cont ^ 0x5EB, 0.3 * u, 0.3 * v));
        k * smoothstep(0.83, 0.836, land2)
    }

    /// The fjord's weight at the point (1 on a trough's floor, 0 off
    /// fjords) and the ground `h` cut down to its floor. `vn` is the
    /// valley field: the trough follows its zero lines, `width` either
    /// side with walls over the outer 45 %, narrowing towards the head.
    /// The floor falls from `head_cm` over the sea at `reach` past the
    /// coastline to the depth at the coast, and runs on at that depth
    /// out to sea until it fades into the sea floor half a reach out.
    pub(super) fn fjord(&self, i: &CoastInput, vn: f32, h: f32) -> (f32, f32) {
        if !self.fjord_depth.is_some() {
            return (0.0, h);
        }
        let head = COAST_C + self.fjord_reach;
        let out = COAST_C - 0.5 * self.fjord_reach;
        if i.c >= head || i.c <= out {
            return (0.0, h);
        }
        let depth = self.fjord_depth.at(i.erosion);
        if depth <= 0.0 {
            return (0.0, h);
        }
        // 1 at the coast and seaward, 0 at the head.
        let s = 1.0 - smoothstep(COAST_C, head, i.c);
        let width = self.fjord_width * (0.45 + 0.55 * s);
        let u = vn.abs() / width;
        if u >= 1.0 {
            return (0.0, h);
        }
        let w = (1.0 - smoothstep(0.55, 1.0, u))
            * smoothstep(0.0, 6.0, depth)
            * smoothstep(0.0, 0.3, s)
            * smoothstep(out, COAST_C, i.c);
        // Deepening fast below the head, then level towards the mouth.
        let floor = self.fjord_head - (self.fjord_head + depth) * (1.0 - (1.0 - s) * (1.0 - s));
        (w, h + (floor.min(h) - h) * w)
    }
}

impl super::Relief {
    /// The land share at `(x, z)` ([`super::ReliefSample::land`]: 0 deep
    /// sea, 1 inland, the waterline about 0.84) without the rest of the
    /// relief (the coastal column fields' strip).
    pub fn land(&self, x: f32, z: f32) -> f32 {
        let [s_warp, s_cont, ..] = self.seeds;
        let (x, z) = (x + self.origin.0, z + self.origin.1);
        let o2 = Octaves::new(2);
        let (ux, uz) = (x * self.inv_warp, z * self.inv_warp);
        let wx = x + self.warp * fbm2(s_warp, ux, uz, o2);
        let wz = z + self.warp * fbm2(s_warp ^ 0x51ED_270B, ux, uz, o2);
        let c = fbm2(
            s_cont,
            wx * self.inv_continent,
            wz * self.inv_continent,
            Octaves::new(3),
        );
        smoothstep(-0.32, 0.02, c)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Relief, ReliefConfig};
    use super::FjordConfig;
    use crate::math::profile::ProfilePoints;

    /// T4: with 30 m fjords seed 1's relief has drowned troughs well
    /// inland (land share over 0.9, ground 5 m under the sea) within
    /// 4 km, never deeper than 30 m; without them none.
    #[test]
    fn fjords_drown_valleys_inland() {
        let fjords = ReliefConfig {
            fjords: FjordConfig {
                depth: ProfilePoints::new(&[[-1000, 3000], [1000, 3000]]),
                ..FjordConfig::OFF
            },
            ..ReliefConfig::DEFAULT
        };
        let count = |c: ReliefConfig| {
            let r = Relief::new(c, 1);
            let (mut drowned, mut deepest) = (0, 0.0f32);
            for k in 0..200 {
                for i in 0..200 {
                    let (x, z) = (i as f32 * 40.0 - 4000.0, k as f32 * 40.0 - 4000.0);
                    let s = r.sample(x, z);
                    drowned += (s.land > 0.9 && s.height < -5.0) as u32;
                    if s.fjord > 0.0 {
                        deepest = deepest.min(s.height);
                    }
                }
            }
            (drowned, deepest)
        };
        let (drowned, deepest) = count(fjords);
        assert!(drowned > 100, "{drowned} drowned points");
        assert!(deepest >= -30.001, "{deepest}");
        assert_eq!(count(ReliefConfig::DEFAULT).0, 0);
    }
}
