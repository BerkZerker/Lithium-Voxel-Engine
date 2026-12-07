//! Brush settings and the crosshair pick: what an edit click would do
//! (ARCHITECTURE §9 "Editing").

use glam::{DVec3, IVec3, Vec3};
use lithium_core::consts::{MAX_LEVELS, VOXELS_PER_METER};
use lithium_core::destruct::MAX_FORCE;
use lithium_core::water::MovingWater;
use lithium_core::{Edit, FixedEdit, Hit, MaterialRegistry, Ray, World};
use lithium_render::Camera;

/// How far the crosshair pick searches for a surface (metres).
pub(crate) const PICK_DISTANCE: f32 = 64.0;
/// Smallest brush radius (metres).
pub(crate) const MIN_RADIUS: f32 = 0.1;
/// Largest brush radius (metres).
pub(crate) const MAX_RADIUS: f32 = 8.0;
/// Radius factor per scroll step.
pub(crate) const RADIUS_STEP: f32 = 1.2;

const VOXEL_M: f32 = 1.0 / VOXELS_PER_METER as f32;

/// Brush shape (Q with a material held cycles it, then flatten).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum BrushShape {
    /// Ball around the hit point.
    #[default]
    Sphere,
    /// Axis-aligned cube.
    Box,
    /// Cylinder along the hit normal.
    Cylinder,
}

impl BrushShape {
    /// Every shape, in cycle order.
    pub(crate) const ALL: [BrushShape; 3] =
        [BrushShape::Sphere, BrushShape::Box, BrushShape::Cylinder];

    /// Display name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            BrushShape::Sphere => "sphere",
            BrushShape::Box => "box",
            BrushShape::Cylinder => "cylinder",
        }
    }

    /// The next shape in [`BrushShape::ALL`].
    pub(crate) fn next(self) -> Self {
        let i = Self::ALL.iter().position(|&s| s == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// What a click does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditMode {
    /// Write air (left click).
    Remove,
    /// Write the brush material (right click).
    Place,
}

/// Smallest force of the break tool (force units).
pub(crate) const MIN_FORCE: f32 = 0.05;

/// The force tool: next to the brushes, not instead of them. Its presets live
/// in the tool registry ([`crate::editing::EditTool`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BreakSettings {
    /// Breaking instead of brushing (a break item is held).
    pub active: bool,
    /// Index of the preset in the tool registry (the held break item's).
    pub preset: usize,
    /// Force in force units (one unit drains a metre of dirt); the wheel
    /// scales it, a preset change resets it to the preset's.
    pub force: f32,
}

impl Default for BreakSettings {
    fn default() -> Self {
        Self {
            active: false,
            preset: 0,
            force: 0.6,
        }
    }
}

/// The brush the player edits with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Brush {
    /// Shape.
    pub shape: BrushShape,
    /// Radius (half edge for boxes) in metres.
    pub radius: f32,
    /// Material placed by [`EditMode::Place`] (air until the edit tool
    /// takes the pack's first solid, then the hotbar's choice).
    pub material: u8,
    /// Flatten: a box aligned to the hit face instead of `shape`. Removing
    /// cuts everything within `2 * radius` above the face (levels the
    /// ground to it); placing lays a `radius` thick slab on the face.
    pub flatten: bool,
    /// The break tool.
    pub breaking: BreakSettings,
}

impl Default for Brush {
    fn default() -> Self {
        Self {
            shape: BrushShape::Sphere,
            radius: 1.0,
            material: lithium_core::materials::AIR,
            flatten: false,
            breaking: BreakSettings::default(),
        }
    }
}

/// The surface under the crosshair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Pick {
    /// The look ray.
    pub ray: Ray,
    /// The raycast hit.
    pub hit: Hit,
    /// Hit point on the entered face, in world metres.
    pub point: DVec3,
    /// Outward face normal (a unit axis vector for the world; turned with
    /// the object for an object hit).
    pub normal: Vec3,
}

/// Raycast from the camera through the crosshair (allocation free).
pub(crate) fn pick(world: &World, camera: &Camera) -> Option<Pick> {
    let ray = Ray::from_world(camera.position, camera.forward());
    world.raycast(ray, PICK_DISTANCE).map(|hit| Pick {
        ray,
        hit,
        point: ray.at_world(hit.t),
        normal: world.hit_normal(&hit),
    })
}

/// [`pick`] with the level trace distances the GPU renders with
/// (`distance(level, configured)`, i.e. `RenderSettings::trace_distance`:
/// per-level overrides and the LOD bias), so the brush lands on the surface
/// the screen shows rather than on another level's. With `sway`
/// (the frame's foliage sway) the pick sees the blades where they are
/// drawn; with `moving` (the moving water the renderer draws) it stops at a
/// river's or a fall's surface as at still water's. Uses
/// `World::raycast_drawn`; the world is not touched.
pub(crate) fn pick_as_rendered(
    world: &World,
    camera: &Camera,
    distance: impl Fn(usize, f32) -> f32,
    sway: Option<&lithium_core::sway::SwayParams>,
    moving: Option<&MovingWater>,
) -> Option<Pick> {
    let mut distances = [0.0f32; MAX_LEVELS];
    let n = world.levels.len().min(MAX_LEVELS);
    for (d, (i, l)) in distances.iter_mut().zip(world.levels.iter().enumerate()) {
        *d = distance(i, l.max_trace_distance);
    }
    let ray = Ray::from_world(camera.position, camera.forward());
    let hit = match moving {
        Some(m) => world.raycast_drawn(ray, PICK_DISTANCE, &distances[..n], sway, m),
        None => world.raycast_shown(ray, PICK_DISTANCE, &distances[..n], sway),
    };
    hit.map(|hit| Pick {
        ray,
        hit,
        point: ray.at_world(hit.t),
        normal: world.hit_normal(&hit),
    })
}

impl Brush {
    /// Q with a material held: the next of sphere, box, cylinder and
    /// flatten. Returns the status line.
    pub(crate) fn next_option(&mut self) -> String {
        if self.flatten {
            self.flatten = false;
            self.shape = BrushShape::ALL[0];
        } else if self.shape == BrushShape::ALL[BrushShape::ALL.len() - 1] {
            self.flatten = true;
        } else {
            self.shape = self.shape.next();
        }
        let name = if self.flatten {
            "flatten"
        } else {
            self.shape.name()
        };
        format!("brush: {name}")
    }

    /// Scroll the radius (or, while breaking, the force) by `steps`
    /// geometric steps, clamped.
    pub(crate) fn scroll(&mut self, steps: f32) {
        let k = RADIUS_STEP.powf(steps);
        if self.breaking.active {
            let f = &mut self.breaking.force;
            *f = (*f * k).clamp(MIN_FORCE, MAX_FORCE);
        } else {
            self.radius = (self.radius * k).clamp(MIN_RADIUS, MAX_RADIUS);
        }
    }

    /// The command a click with `mode` at `pick` issues: [`Brush::edit`]
    /// quantised. A flowing material (water) placed fills only the air
    /// inside the brush connected to the voxel in front of the hit face, so
    /// it never lands behind rock; other modes fill directly.
    pub(crate) fn command(
        &self,
        pick: &Pick,
        mode: EditMode,
        materials: &MaterialRegistry,
    ) -> FixedEdit {
        let edit = FixedEdit::from_edit(&self.edit(pick, mode));
        if mode == EditMode::Place && materials.flows(self.material) {
            edit.filling_from(place_start(pick))
        } else {
            edit
        }
    }

    /// The edit a click with `mode` at `pick` applies. Placing centres the
    /// brush one voxel out along the normal so it sits on the surface.
    pub(crate) fn edit(&self, pick: &Pick, mode: EditMode) -> Edit {
        let (material, center) = match mode {
            EditMode::Remove => (0, pick.point),
            EditMode::Place => (
                self.material,
                pick.point + (pick.normal * VOXEL_M).as_dvec3(),
            ),
        };
        let r = self.radius;
        if self.flatten {
            return flatten_box(pick, r, material, mode);
        }
        match self.shape {
            BrushShape::Sphere => Edit::Sphere {
                center,
                radius: r,
                material,
            },
            BrushShape::Box => Edit::Box {
                min: center - r as f64,
                max: center + r as f64,
                material,
            },
            BrushShape::Cylinder => Edit::Cylinder {
                center,
                axis: pick.normal,
                radius: r,
                half_height: r,
                material,
            },
        }
    }
}

/// The level 0 voxel in front of the hit face: the air the pick's ray
/// came through, where a connected place starts.
pub(crate) fn place_start(pick: &Pick) -> IVec3 {
    let p = pick.point + (pick.normal * (0.5 * VOXEL_M)).as_dvec3();
    (p * VOXELS_PER_METER as f64).floor().as_ivec3()
}

/// A box on the hit face: `2r` wide across it; along the normal from the
/// face (snapped to the level 0 grid) out to `2r` when removing, `r` thick
/// when placing.
fn flatten_box(pick: &Pick, r: f32, material: u8, mode: EditMode) -> Edit {
    let n = pick.hit.normal;
    let axis = if n.x != 0 {
        0
    } else if n.y != 0 {
        1
    } else {
        2
    };
    let r = r as f64;
    let mut lo = pick.point - r;
    let mut hi = pick.point + r;
    let plane = (pick.point[axis] * VOXELS_PER_METER as f64).round() * VOXEL_M as f64;
    let depth = match mode {
        EditMode::Remove => 2.0 * r,
        EditMode::Place => r,
    };
    if n[axis] > 0 {
        lo[axis] = plane;
        hi[axis] = plane + depth;
    } else {
        lo[axis] = plane - depth;
        hi[axis] = plane;
    }
    Edit::Box {
        min: lo,
        max: hi,
        material,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use glam::{DVec3, IVec3, UVec3};
    use lithium_core::testutil::mat::STONE;
    use lithium_core::{LevelConfig, PackedChunk, WorldConfig};

    fn pick_at(point: Vec3, normal: IVec3) -> Pick {
        Pick {
            ray: Ray::new(point + normal.as_vec3(), -normal.as_vec3()),
            hit: Hit {
                t: 1.0,
                normal,
                material: STONE,
                level: 0,
                voxel: IVec3::ZERO,
                iterations: 0,
                object: None,
            },
            point: point.as_dvec3(),
            normal: normal.as_vec3(),
        }
    }

    #[test]
    fn options_cycle_shapes_then_flatten() {
        let mut b = Brush::default();
        let seen: Vec<String> = (0..4).map(|_| b.next_option()).collect();
        assert_eq!(
            seen,
            [
                "brush: box",
                "brush: cylinder",
                "brush: flatten",
                "brush: sphere"
            ]
        );
        assert!(!b.flatten);
        assert_eq!(b.shape, BrushShape::Sphere);
    }

    #[test]
    fn the_pick_uses_the_rendered_level_distances() {
        // Two levels of flat stone at y < 0; level 0 hands over to level 1
        // at 60 m. With LOD bias 0.25 the GPU shows level 1 from 15 m, so a
        // pick 20 m away must land on level 1.
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![
            LevelConfig {
                dims: UVec3::new(16, 4, 16),
                max_trace_distance: 60.0,
            },
            LevelConfig {
                dims: UVec3::new(16, 4, 16),
                max_trace_distance: f32::INFINITY,
            },
        ]));
        for level in 0..2 {
            let coords: Vec<IVec3> = w.levels[level].window_coords().collect();
            for c in coords {
                let p = if c.y < 0 {
                    PackedChunk::uniform(STONE)
                } else {
                    PackedChunk::empty()
                };
                w.insert_packed(level, c, &p).unwrap();
            }
        }
        let pitch = -(2.0f32 / 20.0).atan();
        let cam = Camera::new(DVec3::new(0.0, 2.0, 0.0), 0.0, pitch);
        let plain = pick(&w, &cam).unwrap();
        assert_eq!(plain.hit.level, 0);
        let biased = pick_as_rendered(&w, &cam, |_, d| d * 0.25, None, None).unwrap();
        assert_eq!(biased.hit.level, 1);
        assert!((biased.hit.t - 20.1).abs() < 0.5, "{}", biased.hit.t);
        assert_eq!(w.levels[0].max_trace_distance, 60.0, "untouched");
        // The core API agrees with the pick and leaves the world alone.
        let ray = Ray::new(cam.position.as_vec3(), cam.forward());
        let core = w.raycast_with_distances(ray, PICK_DISTANCE, &[15.0, f32::INFINITY]);
        assert_eq!(core, Some(biased.hit));
        assert_eq!(
            w.raycast_with_distances(ray, PICK_DISTANCE, &[]),
            Some(plain.hit)
        );
    }

    /// The pick stops at moving water's surface (the world holds air there)
    /// and a click there acts as on still water's.
    #[test]
    fn the_pick_stops_at_moving_water_as_drawn() {
        use lithium_core::EditWrite;
        use lithium_core::testutil::mat::WATER;
        use lithium_core::water::{HEIGHT_FIX, HeightPage};
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = match c.y < 0 {
                true => PackedChunk::uniform(STONE),
                false => PackedChunk::empty(),
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        // A river 4 voxels deep over chunk 0's lowest bricks.
        let mut page = HeightPage::default();
        for k in 0..9 {
            page.set_corner(k, 4 * HEIGHT_FIX, 4 * HEIGHT_FIX);
        }
        for q in 0..4 {
            page.set_cell(q, 0);
        }
        let mut river = MovingWater {
            dims: UVec3::ONE,
            heights: page.0.to_vec(),
            grid: vec![1],
            ..Default::default()
        };
        river.grid.extend([0; 512]);
        for b in 0..64 {
            river.grid[1 + (b % 8) + 64 * (b / 8)] = 1;
        }
        let cam = Camera::new(DVec3::new(2.0, 2.0, 2.0), 0.0, -1.2);
        let dry = pick_as_rendered(&w, &cam, |_, d| d, None, None).unwrap();
        let wet = pick_as_rendered(&w, &cam, |_, d| d, None, Some(&river)).unwrap();
        assert_eq!(dry.hit.material, STONE);
        assert_eq!((wet.hit.material, wet.normal), (WATER, Vec3::Y));
        assert!(wet.hit.t < dry.hit.t, "{wet:?} before {dry:?}");
        assert!((wet.point.y - 4.0 * VOXEL_M as f64).abs() < 1e-4, "{wet:?}");
        // Placing water fills from the voxel over the surface, as on
        // still water's face.
        let start = place_start(&wet);
        assert_eq!(start.y, 4);
        let b = Brush {
            material: WATER,
            ..Default::default()
        };
        assert_eq!(
            b.command(&wet, EditMode::Place, &w.materials).write,
            EditWrite::FillConnected { start }
        );
        // Without moving water: the pick as before.
        let none = MovingWater::default();
        assert_eq!(
            pick_as_rendered(&w, &cam, |_, d| d, None, Some(&none)),
            Some(dry)
        );
    }

    #[test]
    fn radius_scroll_is_geometric_and_clamped() {
        let mut b = Brush::default();
        b.scroll(1.0);
        assert!((b.radius - 1.2).abs() < 1e-5);
        b.scroll(-100.0);
        assert_eq!(b.radius, MIN_RADIUS);
        b.scroll(100.0);
        assert_eq!(b.radius, MAX_RADIUS);
        // While breaking, the wheel scales the force instead.
        b.breaking.active = true;
        b.scroll(1.0);
        assert_eq!(b.radius, MAX_RADIUS);
        assert!((b.breaking.force - 0.72).abs() < 1e-5);
        b.scroll(100.0);
        assert_eq!(b.breaking.force, MAX_FORCE);
        b.scroll(-100.0);
        assert_eq!(b.breaking.force, MIN_FORCE);
    }

    #[test]
    fn place_sits_on_the_surface_and_flatten_is_face_aligned() {
        let b = Brush {
            radius: 1.0,
            material: lithium_core::testutil::mat::DIRT,
            ..Default::default()
        };
        let p = pick_at(Vec3::new(2.0, 5.0, 1.0), IVec3::Y);
        match b.edit(&p, EditMode::Place) {
            Edit::Sphere {
                center, material, ..
            } => {
                assert_eq!(material, lithium_core::testutil::mat::DIRT);
                assert!((center.y - (5.0 + VOXEL_M) as f64).abs() < 1e-6);
            }
            e => panic!("{e:?}"),
        }
        let f = Brush { flatten: true, ..b };
        let p = pick_at(Vec3::new(2.0, 5.01, 1.0), IVec3::Y);
        match f.edit(&p, EditMode::Remove) {
            Edit::Box { min, max, material } => {
                assert_eq!(material, 0);
                assert_eq!(min.y, 5.0);
                assert_eq!(max.y, 7.0);
                assert_eq!((min.x, max.x), (1.0, 3.0));
            }
            e => panic!("{e:?}"),
        }
        let p = pick_at(Vec3::new(-3.0, 1.0, 0.5), IVec3::NEG_X);
        match f.edit(&p, EditMode::Place) {
            Edit::Box { min, max, .. } => assert_eq!((min.x, max.x), (-4.0, -3.0)),
            e => panic!("{e:?}"),
        }
        assert_eq!(BrushShape::Cylinder.next(), BrushShape::Sphere);
    }

    #[test]
    fn placed_water_fills_from_the_voxel_in_front_of_the_face() {
        use lithium_core::EditWrite;
        use lithium_core::testutil::mat::{DIRT, WATER};
        let materials = lithium_core::testutil::palette();
        let water = Brush {
            material: WATER,
            ..Default::default()
        };
        let start = |p: &Pick, b: &Brush, mode| b.command(p, mode, &materials).write;
        let floor = pick_at(Vec3::new(2.0, 5.0, 1.0), IVec3::Y);
        let wall = pick_at(Vec3::new(-3.0, 1.0, 0.5), IVec3::NEG_X);
        let connected = |s| EditWrite::FillConnected { start: s };
        assert_eq!(
            start(&floor, &water, EditMode::Place),
            connected(IVec3::new(32, 80, 16))
        );
        assert_eq!(
            start(&wall, &water, EditMode::Place),
            connected(IVec3::new(-49, 16, 8))
        );
        // Removing and placing a solid fill directly.
        assert_eq!(start(&floor, &water, EditMode::Remove), EditWrite::Fill);
        let dirt = Brush {
            material: DIRT,
            ..water
        };
        assert_eq!(start(&floor, &dirt, EditMode::Place), EditWrite::Fill);
    }
}
