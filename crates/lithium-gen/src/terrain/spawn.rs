//! The spawn point (generation.md §3, generation-math.md §3d): a seeded
//! random point and a safe landing near it. A pure function of the world
//! seed and the pipeline, so the reference seed's start is fixed
//! (WORLD_SEED.md) and every other seed starts somewhere else. The caller
//! gives the highest ground a landing may have (the app: an eye under the
//! pack's cloud base). A game with its own rule calls
//! [`GeneratorPipeline::safe_landing`] from its own start, or ignores
//! both.

use glam::{Vec2, Vec3};

use crate::hash::{hash2, next, unit};
use crate::math::{cos, sin};
use crate::pipeline::GeneratorPipeline;

/// Spacing of the landing search's candidates, metres.
const STEP_M: f32 = 16.0;
/// Most candidates the search tries (a square spiral of 64 x 64).
const MAX_CANDIDATES: u32 = 4096;
/// No water within this distance, metres.
const DRY_M: f32 = 4.0;
/// Ground at least this far over the sea, metres.
const OVER_SEA_M: f32 = 1.0;
/// Radius of the ground that must be gentle, metres.
const FOOT_M: f32 = 1.5;
/// Nothing (trees, formations) within this distance, metres.
const CLEAR_M: f32 = 3.0;
/// Clear air over the landing, metres.
const AIR_M: f32 = 30.0;
/// Salt of the start's hash.
const SPAWN_SALT: u32 = 0x5BA7_C0DE;

/// The eight neighbour directions at unit length.
const AROUND: [(f32, f32); 8] = [
    (1.0, 0.0),
    (0.707_106_77, 0.707_106_77),
    (0.0, 1.0),
    (-0.707_106_77, 0.707_106_77),
    (-1.0, 0.0),
    (-0.707_106_77, -0.707_106_77),
    (0.0, -1.0),
    (0.707_106_77, -0.707_106_77),
];

impl GeneratorPipeline {
    /// Where a session without a camera starts: [`Self::spawn_start`]
    /// moved by [`Self::safe_landing`] under `ceiling` (the start itself
    /// when no candidate is safe), on the ground (metres).
    pub fn spawn_point(&self, ceiling: Option<f32>) -> Vec3 {
        let s = self.spawn_start();
        self.safe_landing(s, ceiling)
            .unwrap_or_else(|| Vec3::new(s.x, self.height_at(s.x, s.y), s.y))
    }

    /// The seeded start of the spawn search: a point drawn uniformly in
    /// the disc of the relief's `spawn_search_m` around the origin (the
    /// origin itself at 0).
    pub fn spawn_start(&self) -> Vec2 {
        let t = self.terrain();
        let r_max = t.fields.relief.config.spawn_search_m as f32;
        let h = hash2(
            SPAWN_SALT ^ t.seed,
            (t.world_seed >> 32) as i32,
            t.world_seed as i32,
        );
        let a = unit(h) * std::f32::consts::TAU;
        let r = r_max * unit(next(h)).sqrt();
        Vec2::new(r * cos(a), r * sin(a))
    }

    /// The first safe landing on a square spiral of candidates 16 m apart
    /// around `start` (at most 4096 of them): dry land over the sea with
    /// no water near, gentle ground under the feet (the relief's
    /// `spawn_slope_permille`), no lava, no tree, shrub, formation,
    /// floating island or sinkhole near or overhead, and ground below
    /// `ceiling` when one is given (metres; a view standing there stays
    /// under the clouds).
    pub fn safe_landing(&self, start: Vec2, ceiling: Option<f32>) -> Option<Vec3> {
        let (mut x, mut z) = (0i32, 0i32);
        let (mut dx, mut dz) = (1i32, 0i32);
        let (mut leg, mut walked, mut turns) = (1i32, 0i32, 0u32);
        for _ in 0..MAX_CANDIDATES {
            let p = start + Vec2::new(x as f32, z as f32) * STEP_M;
            if let Some(h) = self.landing_at(p, ceiling) {
                return Some(Vec3::new(p.x, h, p.y));
            }
            x += dx;
            z += dz;
            walked += 1;
            if walked == leg {
                walked = 0;
                (dx, dz) = (-dz, dx);
                turns += 1;
                if turns % 2 == 0 {
                    leg += 1;
                }
            }
        }
        None
    }

    /// The ground height at `p` if a player can land there safely, below
    /// `ceiling`.
    fn landing_at(&self, p: Vec2, ceiling: Option<f32>) -> Option<f32> {
        let t = self.terrain();
        let sea = t.fields.sea_level;
        let at = self.surface_at(p.x, p.y);
        let h = at.ground;
        if at.water.is_some_and(|w| w > h)
            || h < sea + OVER_SEA_M
            || ceiling.is_some_and(|c| h >= c)
        {
            return None;
        }
        for (ax, az) in AROUND {
            let q = p + Vec2::new(ax, az) * DRY_M;
            let a = self.surface_at(q.x, q.y);
            if a.water.is_some_and(|w| w > a.ground) {
                return None;
            }
        }
        // Gentle under the feet: every 1 m step around the centre and
        // four points of the foot's rim.
        let max_slope = t.fields.relief.config.spawn_slope_permille as f32 / 1000.0;
        let feet = [
            (0.0, 0.0),
            (FOOT_M, 0.0),
            (-FOOT_M, 0.0),
            (0.0, FOOT_M),
            (0.0, -FOOT_M),
        ];
        for (fx, fz) in feet {
            let c = p + Vec2::new(fx, fz);
            let hc = self.height_at(c.x, c.y);
            for (ax, az) in AROUND {
                if (self.height_at(c.x + ax, c.y + az) - hc).abs() > max_slope {
                    return None;
                }
            }
        }
        // Never in a crater's bowl or blast field (its fringe is fine: the
        // crater in view).
        if t.fields.lava_at(p.x, p.y, h)
            || (t.fields.scars.any() && t.fields.scar_influence(p.x, p.y) > t.fields.scars.dry)
        {
            return None;
        }
        let r = Vec2::splat(CLEAR_M);
        let mut trees = Vec::new();
        self.trees_in_box(
            Vec3::new(p.x - CLEAR_M, h - 1.0, p.y - CLEAR_M),
            Vec3::new(p.x + CLEAR_M, h + AIR_M, p.y + CLEAR_M),
            &mut trees,
        );
        if !trees.is_empty() {
            return None;
        }
        let mut found = Vec::new();
        self.formations_in_box(p - r, p + r, &mut found);
        if !found.is_empty() {
            return None;
        }
        let mut tops = Vec::new();
        self.island_tops_in_box(p - r, p + r, &mut tops);
        if !tops.is_empty() {
            return None;
        }
        let mut sites = Vec::new();
        self.sites_in_box(p - r, p + r, &mut sites);
        sites.is_empty().then_some(h)
    }
}

#[cfg(test)]
mod tests {
    use glam::Vec2;

    /// Every seed lands somewhere else, on dry, gentle ground with
    /// nothing overhead, the same every time.
    #[test]
    fn spawns_are_seeded_safe_and_spread() {
        let mut seen: Vec<Vec2> = Vec::new();
        for seed in 1..=6u64 {
            let g = crate::testutil::world_pipeline(seed);
            let p = g.spawn_point(None);
            assert_eq!(
                p,
                crate::testutil::world_pipeline(seed).spawn_point(None),
                "seed {seed}"
            );
            let at = g.surface_at(p.x, p.z);
            assert_eq!(at.ground, p.y);
            assert!(
                at.water.is_none_or(|w| w <= at.ground),
                "seed {seed}: in water"
            );
            assert!(
                p.y >= g.terrain().fields.sea_level + 1.0,
                "seed {seed}: {p}"
            );
            for d in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                let h = g.height_at(p.x + d.x, p.z + d.y);
                assert!((h - p.y).abs() <= 0.5, "seed {seed}: a cliff at {p}");
            }
            let mut trees = Vec::new();
            g.trees_in_box(
                p - glam::Vec3::splat(2.0),
                p + glam::Vec3::new(2.0, 20.0, 2.0),
                &mut trees,
            );
            assert!(trees.is_empty(), "seed {seed}: under a tree");
            assert!(
                seen.iter()
                    .all(|q| q.distance(p.truncate().with_y(p.z)) > 50.0),
                "seed {seed}: {p} repeats a spawn"
            );
            seen.push(Vec2::new(p.x, p.z));
        }
    }

    /// A ceiling moves a landing at or above it to lower ground, the same
    /// every time, and leaves one below it where it was.
    #[test]
    fn a_ceiling_keeps_the_landing_below_it() {
        let mut moved = 0;
        for seed in 1..=6u64 {
            let g = crate::testutil::world_pipeline(seed);
            let free = g.spawn_point(None);
            assert_eq!(g.spawn_point(Some(free.y + 0.01)), free, "seed {seed}");
            let start = g.spawn_start();
            let Some(low) = g.safe_landing(start, Some(free.y)) else {
                continue;
            };
            assert!(low.y < free.y, "seed {seed}: {low} not under {free}");
            assert_eq!(g.safe_landing(start, Some(free.y)), Some(low));
            moved += 1;
        }
        assert!(moved >= 4, "only {moved} seeds found lower ground");
    }
}
