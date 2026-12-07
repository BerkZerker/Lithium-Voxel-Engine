//! Reference water scenes: small worlds and timelines the scene harness
//! (`tests/water_scenes.rs`) runs headless on the water core, measuring
//! cost, rest time and mass, and checking what correct water does there.
//!
//! - **Reference** ([`Suite::Reference`]): a roof tank draining down a
//!   channel into a dug pit, balls dropped on a ledge by a cliff, and a
//!   breached pool.
//! - **Feel** ([`Suite::Feel`]): classic interactive feel scenes: a dam
//!   break, two bodies merging, a stone thrown into a pool, and a body
//!   wading.
//! - **Behaviour** ([`Suite::Behaviour`]): physical behaviour and measured
//!   scenes: a pit dug beside a lake, a flood on a hillside, a 12 m
//!   channel, a U-tube, a siphon, a thin-walled tank, a one-voxel gap, a
//!   pit under a fall, and a pool draining through a hole in a thin wall,
//!   under a baffle and through a tunnel (covered necks).
//!
//! A scene is drawn relative to an origin voxel on the ground (y 0 is
//! the ground's top): its [`WaterScene::build`] boxes are painted in
//! order over air inside [`WaterScene::bounds`] (stone below y 0 and air
//! above outside them), then its [`WaterScene::events`] are issued as
//! commands at their ticks ([`TICKS_PER_SECOND`] a second). Each scene
//! lists what correct water does in it ([`WaterScene::expect`]), so the
//! harness can report and assert it.

mod behaviour;
mod feel;
mod reference;

use glam::IVec3;

/// Ticks a world second: scene event ticks count these.
pub const TICKS_PER_SECOND: u64 = 20;

/// A box `[lo, hi)` of voxels from the origin.
pub type Area = (IVec3, IVec3);

/// What a scene box or ball is made of (the caller maps it to the pack's
/// materials).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneMat {
    /// Nothing.
    Air,
    /// The ground, walls and buildings (stone).
    Solid,
    /// Still water.
    Water,
}

/// Which group of scenes a scene belongs to (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Suite {
    /// Core reference scenes (reservoir, ledge, breach).
    Reference,
    /// Interactive feel scenes.
    Feel,
    /// Physical behaviours and measured scenes.
    Behaviour,
}

/// One timed change of a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneEvent {
    /// Fill the box `[lo, hi)` (voxels from the origin).
    Box {
        /// Min corner.
        lo: IVec3,
        /// Max corner (exclusive).
        hi: IVec3,
        /// What it becomes.
        mat: SceneMat,
    },
    /// A ball of water of `radius` voxels around `centre`, placed in the
    /// air to fall.
    Ball {
        /// Centre, voxels from the origin.
        centre: IVec3,
        /// Radius in voxels.
        radius: i32,
    },
    /// A solid stone block thrown into the scene (an object).
    Block {
        /// Its centre, half voxels from the origin (so a block can stand
        /// half a voxel off the grid).
        centre2: IVec3,
        /// Its size, voxels.
        size: IVec3,
        /// Its velocity when placed, cm/s.
        velocity_cm_s: IVec3,
        /// For this many ticks its horizontal velocity is held at
        /// `velocity_cm_s` (a body pushed through the water); 0: thrown.
        push_ticks: u64,
    },
}

/// What correct water does in a scene: the checks the harness reports
/// and later units assert. "Water" in an area is a still water voxel or
/// a voxel the core holds moving water in; a surface is the top water
/// voxel of a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expect {
    /// At the end `area` holds water at one level: the surfaces of its
    /// wet columns differ by at most `tol` voxels.
    Level {
        /// Where.
        area: Area,
        /// Voxels.
        tol: i32,
    },
    /// No water in `area` at any tick (a wall holds).
    Dry {
        /// Where.
        area: Area,
    },
    /// At least `min` voxels of water in `area` at the end (water got
    /// through).
    Wet {
        /// Where.
        area: Area,
        /// Voxels.
        min: u32,
    },
    /// At the end the common surfaces over `a` and `b` agree within
    /// `tol` voxels (communicating vessels).
    SameLevel {
        /// One side.
        a: Area,
        /// The other.
        b: Area,
        /// Voxels.
        tol: i32,
    },
    /// At the end the common surface over `area` is at `y` within `tol`
    /// voxels (a siphon breaks at its intake; a U-tube's level).
    Surface {
        /// Where.
        area: Area,
        /// The expected top water voxel's y, from the origin.
        y: i32,
        /// Voxels.
        tol: i32,
    },
    /// The first water reaches `area` between ticks `earliest` and
    /// `latest` from the start (a fall's delay; a front's speed).
    Arrives {
        /// Where.
        area: Area,
        /// Earliest tick.
        earliest: u64,
        /// Latest tick.
        latest: u64,
    },
}

impl Expect {
    /// This check moved by `off` voxels.
    pub fn shifted(self, off: IVec3) -> Expect {
        let s = |a: Area| (a.0 + off, a.1 + off);
        match self {
            Expect::Level { area, tol } => Expect::Level { area: s(area), tol },
            Expect::Dry { area } => Expect::Dry { area: s(area) },
            Expect::Wet { area, min } => Expect::Wet { area: s(area), min },
            Expect::SameLevel { a, b, tol } => Expect::SameLevel {
                a: s(a),
                b: s(b),
                tol,
            },
            Expect::Surface { area, y, tol } => Expect::Surface {
                area: s(area),
                y: y + off.y,
                tol,
            },
            Expect::Arrives {
                area,
                earliest,
                latest,
            } => Expect::Arrives {
                area: s(area),
                earliest,
                latest,
            },
        }
    }

    /// A short name for tables.
    pub fn label(&self) -> &'static str {
        match self {
            Expect::Level { .. } => "level",
            Expect::Dry { .. } => "dry",
            Expect::Wet { .. } => "wet",
            Expect::SameLevel { .. } => "same level",
            Expect::Surface { .. } => "surface",
            Expect::Arrives { .. } => "arrives",
        }
    }
}

/// A reference scene (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaterScene {
    /// The name the harness selects it by.
    pub name: &'static str,
    /// Its group.
    pub suite: Suite,
    /// What it rebuilds or shows.
    pub about: &'static str,
    /// The space the scene owns, `[lo, hi)` voxels from the origin: air
    /// unless a build box fills it.
    pub bounds: Area,
    /// Boxes painted in order (later ones over earlier ones).
    pub build: Vec<(IVec3, IVec3, SceneMat)>,
    /// Timed changes: (tick from the start, change), in tick order.
    pub events: Vec<(u64, SceneEvent)>,
    /// Where the water settles at the end: the box whose surfaces the
    /// level spread reads.
    pub lake: Area,
    /// The tick of the last disturbance (the last event, a thrown block's
    /// landing, a push's end): rest is measured from it.
    pub settle_from: u64,
    /// What correct water does here.
    pub expect: Vec<Expect>,
}

impl WaterScene {
    /// Every reference scene: core reference, feel, and behaviour suites.
    pub fn all() -> Vec<WaterScene> {
        let mut v = reference::scenes();
        v.extend(feel::scenes());
        v.extend(behaviour::scenes());
        v
    }

    /// The scene called `name`.
    pub fn named(name: &str) -> Option<WaterScene> {
        Self::all().into_iter().find(|s| s.name == name)
    }

    /// What the build makes of voxel `v` (from the origin), `None` outside
    /// the bounds.
    pub fn mat_at(&self, v: IVec3) -> Option<SceneMat> {
        let (lo, hi) = self.bounds;
        if !(v.cmpge(lo).all() && v.cmplt(hi).all()) {
            return None;
        }
        Some(
            self.build
                .iter()
                .rev()
                .find(|(a, b, _)| v.cmpge(*a).all() && v.cmplt(*b).all())
                .map_or(SceneMat::Air, |b| b.2),
        )
    }

    /// The scene moved by `off` voxels (off the 4-voxel column grid, as
    /// the app's ground point usually is).
    pub fn shifted(&self, off: IVec3) -> WaterScene {
        let mut s = self.clone();
        s.bounds = (s.bounds.0 + off, s.bounds.1 + off);
        s.lake = (s.lake.0 + off, s.lake.1 + off);
        for b in &mut s.build {
            b.0 += off;
            b.1 += off;
        }
        for (_, e) in &mut s.events {
            match e {
                SceneEvent::Box { lo, hi, .. } => {
                    *lo += off;
                    *hi += off;
                }
                SceneEvent::Ball { centre, .. } => *centre += off,
                SceneEvent::Block { centre2, .. } => *centre2 += 2 * off,
            }
        }
        for x in &mut s.expect {
            *x = x.shifted(off);
        }
        s
    }
}

/// The ground under a scene: stone from the bounds' floor to y 0 and a
/// rim wall 4 voxels thick and `rim` voxels high around the bounds, so
/// the scene holds all its water.
fn ground(bounds: Area, rim: i32) -> Vec<(IVec3, IVec3, SceneMat)> {
    let (lo, hi) = bounds;
    let mut out = vec![(lo, IVec3::new(hi.x, 0, hi.z), SceneMat::Solid)];
    for (a, b) in [
        (IVec3::new(lo.x, 0, lo.z), IVec3::new(lo.x + 4, rim, hi.z)),
        (IVec3::new(hi.x - 4, 0, lo.z), IVec3::new(hi.x, rim, hi.z)),
        (IVec3::new(lo.x, 0, lo.z), IVec3::new(hi.x, rim, lo.z + 4)),
        (IVec3::new(lo.x, 0, hi.z - 4), IVec3::new(hi.x, rim, hi.z)),
    ] {
        out.push((a, b, SceneMat::Solid));
    }
    out
}

/// The bounds most scenes use: 15 x 10.75 x 8 m around the origin.
const BOUNDS: Area = (IVec3::new(-120, -48, -64), IVec3::new(120, 124, 64));

/// Shorthand for a build box.
fn bx(lo: [i32; 3], hi: [i32; 3], mat: SceneMat) -> (IVec3, IVec3, SceneMat) {
    (IVec3::from_array(lo), IVec3::from_array(hi), mat)
}

/// Shorthand for an area.
fn area(lo: [i32; 3], hi: [i32; 3]) -> Area {
    (IVec3::from_array(lo), IVec3::from_array(hi))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_are_named_ordered_and_stay_in_their_bounds() {
        let all = WaterScene::all();
        for s in &all {
            assert_eq!(WaterScene::named(s.name).as_ref(), Some(s));
            assert_eq!(all.iter().filter(|o| o.name == s.name).count(), 1);
            assert!(s.events.windows(2).all(|w| w[0].0 <= w[1].0), "{}", s.name);
            assert!(s.settle_from >= s.events.last().map_or(0, |e| e.0));
            let (lo, hi) = s.bounds;
            let inside = |v: IVec3| v.cmpge(lo).all() && v.cmple(hi).all();
            let inside_area = |a: Area| inside(a.0) && inside(a.1);
            for (a, b, _) in &s.build {
                assert!(inside(*a) && inside(*b), "{}: {a} {b}", s.name);
            }
            for (_, e) in &s.events {
                match *e {
                    SceneEvent::Box { lo: a, hi: b, .. } => assert!(inside(a) && inside(b)),
                    SceneEvent::Ball { centre, radius } => {
                        assert!(inside(centre - radius) && inside(centre + radius))
                    }
                    SceneEvent::Block { centre2, size, .. } => {
                        assert!(inside((centre2 - size) / 2) && inside((centre2 + size) / 2))
                    }
                }
            }
            assert!(inside_area(s.lake), "{}", s.name);
            for x in &s.expect {
                match *x {
                    Expect::Level { area, .. }
                    | Expect::Dry { area }
                    | Expect::Wet { area, .. }
                    | Expect::Surface { area, .. }
                    | Expect::Arrives { area, .. } => assert!(inside_area(area), "{}", s.name),
                    Expect::SameLevel { a, b, .. } => {
                        assert!(inside_area(a) && inside_area(b), "{}", s.name)
                    }
                }
            }
            assert_eq!(s.mat_at(lo), Some(SceneMat::Solid), "{}", s.name);
            assert_eq!(s.mat_at(hi), None);
        }
        assert_eq!(
            all.iter().filter(|s| s.suite == Suite::Reference).count(),
            3
        );
    }

    #[test]
    fn a_shifted_scene_moves_everything() {
        let s = WaterScene::named("siphon").expect("the siphon scene");
        let off = IVec3::new(3, 0, 1);
        let t = s.shifted(off);
        assert_eq!(
            t.mat_at(IVec3::new(-60, 20, 0) + off),
            s.mat_at(IVec3::new(-60, 20, 0))
        );
        assert_eq!(t.expect[0], s.expect[0].shifted(off));
    }
}
