//! The sea at a place (water-math "The sea at a place"): what the waves'
//! height depends on where they are, read from the world's voxels as the
//! renderer's water columns read it (`water_columns.wgsl`
//! `bake`), and the still surface the wave map draws there
//! (`wave_map.wgsl` `column_top`).
//!
//! A column has waves when its water lies open to the sky. They shrink
//! with the depth under it (shoaling), their crests stand no higher than
//! a share of that depth and their troughs leave a voxel of water; the
//! long cascades need water around (a pond keeps its ripples and loses
//! the swell). Not twinned: the wave pattern carried along by a river's
//! flow, the white rings, and the fade to flat water at the last drawn
//! level (a matter of where the camera is).

use glam::{DVec3, IVec2, IVec3, Vec3};

use super::field::Sea;
use super::{MAX_SEA_HEIGHT_M, SEA_CASCADES};
use crate::consts::{VOXELS_PER_METER, brick_index_v};
use crate::coords::split_voxel;
use crate::refs::BrickRefKind;
use crate::world::World;

const VPM: f32 = VOXELS_PER_METER as f32;
/// Most voxels of water a column counts under its surface (WGSL
/// `DEPTH_MAX`).
const DEPTH_MAX: i32 = 255;
/// The openness probes of the two evaluated cascades, level 0 voxels:
/// the offset along an axis and along each of a diagonal's (6 m and 24 m
/// around, WGSL `OPEN_RADII_M`, rounded as `openness` rounds them).
const PROBES: [(i32, i32); SEA_CASCADES - 1] = [(96, 68), (384, 272)];

/// A column of open still water as the waves see it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeaPlace {
    /// The rest surface's height, level 0 voxels (the top voxel's level
    /// when it is part full).
    pub rest: f32,
    /// Voxels of water under the surface, 1 to 255.
    pub depth: f32,
    /// How open the water is around, per evaluated cascade (2 to 16 m
    /// waves, then the longer): the share of 8 probes that are water,
    /// in thirds.
    pub open: [f32; SEA_CASCADES - 1],
}

/// The still surface over a point.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SeaSurface {
    /// Its height, level 0 voxels.
    pub y: f32,
    /// The water's velocity at it, metres per second (the waves'
    /// orbital motion).
    pub velocity: Vec3,
    /// Its slope, rise over run along `x` and `z`.
    pub slope: [f32; 2],
}

impl SeaPlace {
    /// The open water of level 0 column `column` whose surface lies
    /// within `reach` voxels of height `near_y`; `None` where there is
    /// none, or where anything but air stands over it in the level's
    /// window (water under a roof stays flat, as it is drawn).
    pub fn at(world: &World, column: IVec2, near_y: i32, reach: i32) -> Option<Self> {
        let l = world.levels.first()?;
        let at = |y: i32| IVec3::new(column.x, y, column.y);
        let liquid = |v: IVec3| {
            let m = world.get_voxel(0, v);
            m != 0 && world.materials.flows(m)
        };
        // The water's top voxel: up through the water, or down through
        // the air to it.
        let mut y = near_y;
        if liquid(at(y)) {
            while liquid(at(y + 1)) {
                y += 1;
                if y - near_y > reach {
                    return None;
                }
            }
        } else {
            while world.get_voxel(0, at(y)) == 0 {
                y -= 1;
                if near_y - y > reach {
                    return None;
                }
            }
            if !liquid(at(y)) {
                return None;
            }
        }
        // Open to the sky, a brick at a time where the bricks are empty.
        let top = (l.origin.y + l.dims.y as i32) * 64;
        let mut sy = y + 1;
        while sy < top {
            let (c, b, vx) = split_voxel(at(sy));
            match world.brick_ref(0, c, brick_index_v(b)).kind() {
                BrickRefKind::Empty | BrickRefKind::Uniform(0) => sy = (sy | 7) + 1,
                BrickRefKind::Uniform(_) => return None,
                BrickRefKind::Pool(i) => {
                    if world.brick_data(i).get(vx.x, vx.y, vx.z) != 0 {
                        return None;
                    }
                    sy += 1;
                }
            }
        }
        // The water under it, a brick at a time where it is uniform.
        let (mut depth, mut dy) = (0, y);
        while depth < DEPTH_MAX {
            let (c, b, vx) = split_voxel(at(dy));
            let (m, run) = match world.brick_ref(0, c, brick_index_v(b)).kind() {
                BrickRefKind::Empty => break,
                BrickRefKind::Uniform(m) => (m, (dy & 7) + 1),
                BrickRefKind::Pool(i) => (world.brick_data(i).get(vx.x, vx.y, vx.z), 1),
            };
            if m == 0 || !world.materials.flows(m) {
                break;
            }
            depth += run;
            dy -= run;
        }
        let q = world.water_levels.level(at(y));
        let level = if q != 0 {
            (q as f32 - 256.0) / 256.0
        } else {
            0.0
        };
        // Past the window the water goes on, as far as anyone can tell.
        let probe = |(dx, dz): (i32, i32)| {
            let v = IVec3::new(column.x + dx, y, column.y + dz);
            !l.contains(v >> 6) || liquid(v)
        };
        let open = PROBES.map(|(r, d)| {
            let around = [
                (r, 0),
                (d, d),
                (0, r),
                (-d, d),
                (-r, 0),
                (-d, -d),
                (0, -r),
                (d, -d),
            ];
            let wet = around.into_iter().filter(|&o| probe(o)).count();
            ((wet * 3 + 4) / 8) as f32 / 3.0
        });
        Some(Self {
            rest: (y + 1) as f32 + level,
            depth: depth.clamp(1, DEPTH_MAX) as f32,
            open,
        })
    }
}

/// How far under the sea's waves a point is still looked for their
/// surface by [`in_liquid`], level 0 voxels (8 m).
const UNDER_REACH: i32 = 128;

/// Still water's surface under the sea's waves over `p` (world metres),
/// and the top voxel of the water at rest there; `None` where the sea is
/// flat or the column has no open water whose top lies within the sea's
/// reach and `reach` more voxels of `p`.
pub fn waves_over(world: &World, p: DVec3, reach: i32) -> Option<(SeaSurface, i32)> {
    world.waves.over(world, p, reach)
}

/// Whether point `p` (world metres) is in a liquid as it is drawn and as
/// bodies meet it: under the sea's waves, under their surface in a
/// column that holds water; otherwise in a voxel of a flowing material,
/// or of moving water the world's flow sampler knows.
pub fn in_liquid(world: &World, p: DVec3) -> bool {
    let q = p * VOXELS_PER_METER as f64;
    let mut v = q.floor().as_ivec3();
    if let Some((s, top)) = waves_over(world, p, UNDER_REACH) {
        if q.y >= s.y as f64 {
            return false;
        }
        v.y = v.y.min(top);
    }
    crate::flow::liquid_at(world, v).is_some()
}

impl Sea {
    /// [`waves_over`] under this sea (the world's own, or a view's at
    /// its presentation time).
    pub fn over(&self, world: &World, p: DVec3, reach: i32) -> Option<(SeaSurface, i32)> {
        if self.is_flat() {
            return None;
        }
        let v = (p * VOXELS_PER_METER as f64).floor().as_ivec3();
        let reach = self.reach().ceil() as i32 + reach;
        let place = SeaPlace::at(world, IVec2::new(v.x, v.z), v.y, reach)?;
        Some((self.surface(&place, p.x, p.z), place.rest.ceil() as i32 - 1))
    }

    /// Metres of water the world holds over `p` (world metres) where
    /// `p` stands in the air of a wave's trough: over the waves'
    /// surface, in the voxels of the still water under its rest level.
    /// Zero anywhere else. A camera there is not in the water (the
    /// renderer's `WaterWaves::over_m`).
    pub fn trough_over(&self, world: &World, p: DVec3) -> f32 {
        let Some((s, top)) = self.over(world, p, 0) else {
            return 0.0;
        };
        let y = p.y * VOXELS_PER_METER as f64;
        let rest = (top + 1) as f64;
        if y < s.y as f64 || y >= rest {
            return 0.0;
        }
        ((rest - y) / VOXELS_PER_METER as f64) as f32
    }

    /// The farthest the surface stands over or under its rest level,
    /// level 0 voxels: the sea's significant height (the wave map's
    /// clamp).
    pub fn reach(&self) -> f32 {
        self.params().height_m.clamp(0.0, MAX_SEA_HEIGHT_M) * VPM
    }

    /// The still surface over `(x, z)` metres in the water of `place`,
    /// at the step the sea was prepared for.
    pub fn surface(&self, place: &SeaPlace, x: f64, z: f64) -> SeaSurface {
        let p = self.params();
        let amp = (place.depth / (p.shoal_depth_m * VPM).max(1.0)).min(1.0);
        let s = self.displaced(x, z, place.open.map(|o| o * amp));
        let reach = self.reach();
        let h = (s.height * VPM)
            .min(p.shoal_ratio * place.depth)
            .max(1.0 - place.depth)
            .clamp(-reach, reach);
        SeaSurface {
            y: place.rest + h,
            velocity: s.velocity,
            slope: s.slope,
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::UVec3;

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::packed::PackedChunk;
    use crate::sea::SeaParams;
    use crate::testutil::mat::{STONE, WATER};

    /// A world of sixteen chunks a side and eight high: `under` below y 0 (stone from
    /// y -64 down), air over it.
    fn world(under: u8) -> World {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::new(16, 8, 16),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = match c.y {
                y if y < -1 => PackedChunk::uniform(STONE),
                -1 => PackedChunk::uniform(under),
                _ => PackedChunk::empty(),
            };
            w.insert_packed(0, c, &p).expect("insert");
        }
        w
    }

    fn fill(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
        for z in lo.z..hi.z {
            for y in lo.y..hi.y {
                for x in lo.x..hi.x {
                    w.set_voxel(0, IVec3::new(x, y, z), m).expect("set");
                }
            }
        }
    }

    #[test]
    fn the_open_sea_is_deep_and_open() {
        let w = world(WATER);
        let sea = SeaPlace {
            rest: 0.0,
            depth: 64.0,
            open: [1.0, 1.0],
        };
        // From under the surface, from over it, and not from too far.
        assert_eq!(SeaPlace::at(&w, IVec2::new(3, 5), -9, 16), Some(sea));
        assert_eq!(SeaPlace::at(&w, IVec2::new(3, 5), 12, 16), Some(sea));
        assert_eq!(SeaPlace::at(&w, IVec2::new(3, 5), 40, 16), None);
        assert_eq!(SeaPlace::at(&w, IVec2::new(3, 5), -40, 16), None);
    }

    /// In a trough a point between the waves and the flat level is in
    /// voxels the world holds as water and in the air: `trough_over`
    /// says how much water stands over it, and nothing anywhere else.
    #[test]
    fn a_point_in_a_trough_is_over_the_waves() {
        let mut w = world(WATER);
        assert_eq!(w.waves.trough_over(&w, DVec3::new(0.5, -0.2, 0.5)), 0.0);
        let params = SeaParams {
            height_m: 2.0,
            swell: 1.0,
            swell_steepness: 0.03,
            ..SeaParams::default()
        };
        w.waves.prepare_for(&params, 0);
        let (mut troughs, mut crests) = (0, 0);
        for i in 0..64 {
            let (x, z) = (i as f64 * 0.75 - 24.0, i as f64 * 0.4 - 12.0);
            let (s, top) = waves_over(&w, DVec3::new(x, 0.0, z), 0).expect("open sea");
            assert_eq!(top, -1);
            let surface = s.y as f64 / VOXELS_PER_METER as f64;
            if surface < -0.2 {
                // Half way between the trough's surface and the flat one.
                troughs += 1;
                let y = 0.5 * surface;
                let over = w.waves.trough_over(&w, DVec3::new(x, y, z));
                assert!((over as f64 + y).abs() < 1e-4, "{over} over {y}");
                assert!(!in_liquid(&w, DVec3::new(x, y, z)));
                // Under the waves: in the water.
                let under = DVec3::new(x, surface - 0.1, z);
                assert_eq!(w.waves.trough_over(&w, under), 0.0);
                assert!(in_liquid(&w, under));
            } else if surface > 0.2 {
                // In a crest and over it the world holds air.
                crests += 1;
                for y in [0.5 * surface, surface + 0.1] {
                    assert_eq!(w.waves.trough_over(&w, DVec3::new(x, y, z)), 0.0);
                }
            }
        }
        assert!(
            troughs > 4 && crests > 4,
            "{troughs} troughs, {crests} crests"
        );
    }

    #[test]
    fn a_pond_keeps_no_swell_and_a_roofed_one_no_waves() {
        let mut w = world(STONE);
        // A pond 16 m across and 4 voxels deep: the probes 6 m around
        // its middle are water, those 24 m around are stone.
        fill(
            &mut w,
            IVec3::new(-128, -4, -128),
            IVec3::new(128, 0, 128),
            WATER,
        );
        let p = SeaPlace::at(&w, IVec2::ZERO, 2, 8).expect("the pond");
        assert_eq!((p.rest, p.depth, p.open), (0.0, 4.0, [1.0, 0.0]));
        // Near its shore half the near probes are stone too.
        let shore = SeaPlace::at(&w, IVec2::new(120, 0), 2, 8).expect("the shore");
        assert!(shore.open[0] > 0.0 && shore.open[0] < 1.0, "{shore:?}");
        // On the ground beside it: no water.
        assert_eq!(SeaPlace::at(&w, IVec2::new(140, 0), 2, 8), None);
        // A stone far overhead: the water under it is not open.
        w.set_voxel(0, IVec3::new(0, 100, 0), STONE).expect("set");
        assert_eq!(SeaPlace::at(&w, IVec2::ZERO, 2, 8), None);
        assert!(SeaPlace::at(&w, IVec2::new(1, 0), 2, 8).is_some());
    }

    #[test]
    fn the_surface_is_the_seas_in_deep_water_and_capped_in_shallow() {
        let params = SeaParams {
            height_m: 1.5,
            swell: 0.8,
            choppiness: 1.3,
            ..SeaParams::default()
        };
        let mut sea = Sea::default();
        sea.prepare_for(&params, 77);
        assert_eq!(sea.reach(), 24.0);
        let deep = SeaPlace {
            rest: 10.0,
            depth: 200.0,
            open: [1.0, 1.0],
        };
        let shallow = SeaPlace { depth: 4.0, ..deep };
        let pond = SeaPlace {
            open: [1.0, 0.0],
            ..deep
        };
        let (mut high, mut swell, mut ripple) = (0.0f32, 0.0f32, 0.0f32);
        for i in 0..400 {
            let (x, z) = (i as f64 * 1.37, i as f64 * 0.61);
            let s = sea.surface(&deep, x, z);
            let open = sea.displaced(x, z, [1.0, 1.0]);
            assert!((s.y - 10.0 - open.height * VPM).abs() < 1e-3);
            assert_eq!(s.velocity, open.velocity);
            high = high.max((s.y - 10.0).abs());
            // In 4 voxels of water: a crest 0.45 of the depth at most,
            // a trough that leaves a voxel.
            let h = sea.surface(&shallow, x, z).y - 10.0;
            assert!((-3.0..=1.8 + 1e-4).contains(&h), "{h}");
            // A pond's surface holds the short cascade only.
            let p = sea.surface(&pond, x, z).y - 10.0;
            ripple = ripple.max(p.abs());
            swell = swell.max((s.y - 10.0 - p).abs());
        }
        assert!(high > 12.0 && high <= 24.0, "{high}");
        assert!(ripple < swell, "ripple {ripple} swell {swell}");
        // A flat sea's surface is the rest level.
        let flat = Sea::default().surface(&deep, 3.0, 4.0);
        assert_eq!((flat.y, flat.velocity), (10.0, Vec3::ZERO));
    }
}
