//! Buoyancy and water drag on objects (water.md "Objects, players,
//! blasts and water", water-math §16): one-way coupling, applied through the
//! physics' [`ExternalForces`] hook as [`WaterForces`] (registered by
//! default next to wind drag).
//!
//! Each object carries a lattice of up to 4x4x4 cells over its solid
//! bounds ([`float_lattice`], built once when the object is measured):
//! the centroid of each cell's solid voxels and their volume. Every
//! physics step each cell's submerged fraction is sampled from the world
//! (liquid voxels, with partial voxels cut at their display level,
//! [`crate::water::WaterLevels`]); the submerged volume pushes up with
//! the weight of the liquid it displaces, at its centroid (which also
//! rights a floating object), and quadratic drag and a spin damping
//! oppose motion through the liquid. Drag acts on the velocity relative
//! to the liquid's flow: each submerged cell asks the world's
//! [`crate::flow::FlowSampler`] ([`World::flow`]) and the drag uses the
//! submerged-volume-weighted mean, so a river carries a log downstream
//! and moving water shoves what it meets. A cell whose own voxels are dry
//! also looks at the liquid beside the object at its height (four probes
//! just outside the object's box), when any liquid touches the box at
//! all. An object whose box (plus a margin) holds no liquid at all, by
//! the storage bricks and the sampler's moving water, gets no force
//! without being sampled.
//!
//! Still water under the sea's waves (water-math "The sea at a place"):
//! where the object's column is open water and the sea is up
//! ([`World::waves`]), a point is in the water when it lies under the
//! drawn surface ([`Sea::surface`]) of a column that holds water, so the
//! object rides the swells, and the drag also works against the waves'
//! orbital velocity (the pack's `[sea]` `push` of it), which carries it.
//! An object under two metres across reads the surface once, as a plane
//! at its centre; a wider one at every cell. A flat sea changes nothing.

use glam::{DVec3, IVec2, IVec3, Vec3};

use super::VoxelObject;
use super::physics::forces::{ExternalForces, Wrench};
use crate::consts::{VOXELS_PER_METER, brick_index_v};
use crate::refs::BrickRefKind;
use crate::sea::{Sea, SeaPlace, SeaSurface};
use crate::world::World;

/// Cells per axis of the buoyancy lattice.
pub const LATTICE: i32 = 4;
/// Drag coefficient of a submerged body (water-math §16).
pub const WATER_DRAG_COEFFICIENT: f32 = 1.0;
/// Spin damping per cubic metre submerged, N m s (water-math §16).
pub const WATER_SPIN_DAMPING: f32 = 500.0;
/// How fast a float's rise and fall through the water dies, per second
/// (water-math §16): the waves a bobbing body makes carry its motion
/// off. A float's own bob (a few radians a second) is damped to about
/// a third of critical; without it a sea kept every float bobbing at
/// its own period, off the surface by a third of the swell.
pub const WATER_HEAVE_DAMPING: f32 = 3.0;
/// Standard gravity, m/s^2 (the physics' own value).
const G: f32 = 9.81;
/// Height samples per lattice cell.
const SAMPLES: i32 = 4;

const VPM: f32 = VOXELS_PER_METER as f32;

/// One lattice cell: the centroid of its solid voxels relative to the
/// object's centre of mass (metres, object axes), their volume (m^3) and
/// the cell's extent (metres, object axes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatCell {
    /// Centroid relative to the centre of mass, metres, object axes.
    pub point: Vec3,
    /// Volume of the cell's solid voxels, m^3.
    pub volume: f32,
    /// Edge lengths of the cell, metres, object axes.
    pub extent: Vec3,
}

/// The buoyancy lattice of an object with solid voxels `voxels` (object
/// voxel coordinates) inside bounds `lo..hi` and centre of mass `com`
/// (object voxels): non-empty cells in cell order.
pub fn float_lattice(
    voxels: impl Iterator<Item = IVec3>,
    lo: IVec3,
    hi: IVec3,
    com: Vec3,
) -> Vec<FloatCell> {
    let size = (hi - lo).max(IVec3::ONE);
    let n = (LATTICE * LATTICE * LATTICE) as usize;
    let mut count = vec![0u32; n];
    let mut sum = vec![DVec3::ZERO; n];
    for v in voxels {
        let c = ((v - lo) * LATTICE / size).clamp(IVec3::ZERO, IVec3::splat(LATTICE - 1));
        let i = (c.x + c.y * LATTICE + c.z * LATTICE * LATTICE) as usize;
        count[i] += 1;
        sum[i] += v.as_dvec3() + 0.5;
    }
    let extent = size.as_vec3() / (LATTICE as f32 * VPM);
    (0..n)
        .filter(|&i| count[i] > 0)
        .map(|i| FloatCell {
            point: ((sum[i] / count[i] as f64).as_vec3() - com) / VPM,
            volume: count[i] as f32 / (VPM * VPM * VPM),
            extent,
        })
        .collect()
}

/// Half the width (metres, along x or z) up to which an object reads the
/// waves once, as a plane at its centre: the shortest wave that moves
/// things is 2 m long.
const WAVE_PLANE_M: f64 = 1.0;

/// The sea's waves at an object in open still water (module docs).
struct Waves<'a> {
    sea: &'a Sea,
    place: SeaPlace,
    /// The top voxel of the water at rest.
    top: i32,
    centre: DVec3,
    /// The surface at the centre.
    at: SeaSurface,
    /// Whether the object is too wide for one plane.
    wide: bool,
}

impl<'a> Waves<'a> {
    fn of(world: &'a World, o: &VoxelObject, rot: glam::Mat3) -> Option<Self> {
        let sea = &world.waves;
        if sea.is_flat() {
            return None;
        }
        let (centre, ext) = world_box(o, rot);
        let v = (centre * VOXELS_PER_METER as f64).floor().as_ivec3();
        let reach = sea.reach().ceil() as i32 + (ext.y * VOXELS_PER_METER as f64).ceil() as i32;
        let place = SeaPlace::at(world, IVec2::new(v.x, v.z), v.y, reach + DRY_MARGIN)?;
        Some(Self {
            sea,
            place,
            top: place.rest.ceil() as i32 - 1,
            centre,
            at: sea.surface(&place, centre.x, centre.z),
            wide: ext.x.max(ext.z) > WAVE_PLANE_M,
        })
    }

    /// The surface over `(x, z)` metres: its height (level 0 voxels) and
    /// the water's velocity at it.
    fn surface(&self, x: f64, z: f64) -> (f32, Vec3) {
        if self.wide {
            let s = self.sea.surface(&self.place, x, z);
            return (s.y, s.velocity);
        }
        let d = [(x - self.centre.x) as f32, (z - self.centre.z) as f32];
        let rise = self.at.slope[0] * d[0] + self.at.slope[1] * d[1];
        (self.at.y + rise * VPM, self.at.velocity)
    }
}

/// The fraction of the vertical segment of height `h` (metres) centred
/// on `p` that lies in liquid, and the liquid's density (kg/m^3; 0 when
/// dry): `SAMPLES` points, each in liquid when its voxel holds a
/// flowing material below the voxel's display level or, under `waves`,
/// when it lies under their surface in a column that holds liquid.
fn submerged(world: &World, p: DVec3, h: f32, waves: Option<&Waves<'_>>) -> (f32, f32) {
    let mut wet = 0;
    let mut density = 0.0;
    let surface = waves.map(|w| (w.surface(p.x, p.z).0 as f64, w.top));
    for k in 0..SAMPLES {
        let y = p.y + ((k as f64 + 0.5) / SAMPLES as f64 - 0.5) * h as f64;
        let q = DVec3::new(p.x, y, p.z) * VOXELS_PER_METER as f64;
        let mut v = q.floor().as_ivec3();
        if let Some((sy, top)) = surface {
            if q.y >= sy {
                continue;
            }
            // In a crest: over the column's water at rest.
            v.y = v.y.min(top);
        }
        let Some(m) = crate::flow::liquid_at(world, v) else {
            continue;
        };
        let level = world.water_levels.level(v);
        if surface.is_none() && level != 0 && (q.y - v.y as f64) * 256.0 > level as f64 {
            continue;
        }
        wet += 1;
        density = world.materials.physics(m).density;
    }
    (wet as f32 / SAMPLES as f32, density)
}

/// Voxels of margin around an object's box in [`dry`]: more than any
/// sample or probe reaches past it (probes sit 0.75 voxel out, one more
/// below).
const DRY_MARGIN: i32 = 4;

/// Whether no level 0 voxel within [`DRY_MARGIN`] of `o`'s world box can
/// be liquid: every storage brick there is empty, unloaded or uniform in
/// a material that does not flow, and the world's flow sampler knows no
/// moving liquid there. Then every sample would be dry, so the wrench is
/// exactly zero.
fn dry(world: &World, o: &VoxelObject, rot: glam::Mat3) -> bool {
    let (centre, ext) = world_box(o, rot);
    let vpm = VOXELS_PER_METER as f64;
    // A crest reaches the sea's height over the water at rest.
    let margin = DRY_MARGIN + world.waves.reach().ceil() as i32;
    let lo = ((centre - ext) * vpm).floor().as_ivec3() - margin;
    let hi = ((centre + ext) * vpm).floor().as_ivec3() + margin;
    if world.flow.may_hold_moving_liquid(world, lo, hi) {
        return false;
    }
    let (blo, bhi) = (lo >> 3i32, hi >> 3i32);
    for z in blo.z..=bhi.z {
        for y in blo.y..=bhi.y {
            for x in blo.x..=bhi.x {
                let gb = IVec3::new(x, y, z);
                let r = world.brick_ref(0, gb >> 3i32, brick_index_v((gb & 7).as_uvec3()));
                match r.kind() {
                    BrickRefKind::Empty => {}
                    BrickRefKind::Uniform(m) if !world.materials.flows(m) => {}
                    _ => return false,
                }
            }
        }
    }
    true
}

/// The centre (world metres) and half extents (metres, world axes) of
/// `o`'s solid bounds turned by `rot`.
fn world_box(o: &VoxelObject, rot: glam::Mat3) -> (DVec3, DVec3) {
    let sh = &o.shape;
    let mid = (sh.local_min + sh.local_max).as_vec3() * 0.5;
    let half = (sh.local_max - sh.local_min).as_vec3() * 0.5 / VPM;
    let centre = o.state.position + (rot * ((mid - sh.com) / VPM)).as_dvec3();
    (centre, (rot.abs() * half).as_dvec3())
}

/// The object's world box, when liquid touches its sides (see the
/// module docs).
struct Beside {
    centre: DVec3,
    /// Half extents plus a voxel, metres.
    reach: DVec3,
}

impl Beside {
    fn of(world: &World, o: &VoxelObject, rot: glam::Mat3) -> Option<Self> {
        let (centre, ext) = world_box(o, rot);
        let b = Self {
            centre,
            reach: ext + 0.75 / VPM as f64,
        };
        let low = centre.y - ext.y + 0.5 / VPM as f64;
        let wet = b
            .probes(DVec3::new(centre.x, low, centre.z))
            .into_iter()
            .chain([DVec3::new(centre.x, low - 1.0 / VPM as f64, centre.z)])
            .any(|q| {
                let v = (q * VOXELS_PER_METER as f64).floor().as_ivec3();
                crate::flow::liquid_at(world, v).is_some()
            });
        wet.then_some(b)
    }

    /// Points beside the box at `p`'s height, across each side face.
    fn probes(&self, p: DVec3) -> [DVec3; 4] {
        let (c, r) = (self.centre, self.reach);
        [
            DVec3::new(c.x - r.x, p.y, p.z),
            DVec3::new(c.x + r.x, p.y, p.z),
            DVec3::new(p.x, p.y, c.z - r.z),
            DVec3::new(p.x, p.y, c.z + r.z),
        ]
    }
}

/// Buoyancy and water drag (see the module docs).
#[derive(Debug, Clone, Copy, Default)]
pub struct WaterForces;

impl ExternalForces for WaterForces {
    fn name(&self) -> &str {
        "water"
    }

    fn wrench(&self, world: &World, object: &VoxelObject) -> Wrench {
        let s = &object.state;
        let rot = glam::Mat3::from_quat(s.rotation);
        if dry(world, object, rot) {
            return Wrench::ZERO;
        }
        let mut volume = 0.0f32;
        let mut moment = Vec3::ZERO;
        let mut density = 0.0f32;
        let mut flow = Vec3::ZERO;
        let beside = Beside::of(world, object, rot);
        let waves = Waves::of(world, object, rot);
        let push = world.waves.params().push;
        for c in &object.shape.float {
            let r = rot * c.point;
            // The cell's vertical extent in world axes.
            let h = rot.row(1).abs().dot(c.extent).max(1.0 / VPM);
            let mut p = s.position + r.as_dvec3();
            let (mut chi, mut rho) = submerged(world, p, h, waves.as_ref());
            if chi < 1.0
                && let Some(b) = &beside
            {
                for q in b.probes(p) {
                    let (c, d) = submerged(world, q, h, waves.as_ref());
                    if c > chi {
                        (chi, rho, p) = (c, d, q);
                    }
                }
            }
            if chi > 0.0 {
                if let Some(u) = world.flow.velocity(world, p) {
                    flow += u * (chi * c.volume);
                }
                if let Some(w) = &waves {
                    // The surface's rise whole, its to and fro by the push.
                    let u = w.surface(p.x, p.z).1;
                    flow += Vec3::new(u.x * push, u.y, u.z * push) * (chi * c.volume);
                }
                volume += chi * c.volume;
                moment += r * (chi * c.volume);
                density = density.max(rho);
            }
        }
        if volume <= 0.0 || density <= 0.0 {
            return Wrench::ZERO;
        }
        let up = Vec3::Y * (density * G);
        let buoyancy = up * volume;
        let v = s.velocity - flow / volume;
        let drag = -v
            * (0.5
                * density
                * WATER_DRAG_COEFFICIENT
                * {
                    let c = libm::cbrtf(volume);
                    c * c
                }
                * v.length());
        let heave = Vec3::Y * (-WATER_HEAVE_DAMPING * density * volume * v.y);
        Wrench {
            force: buoyancy + drag + heave,
            torque: moment.cross(up) - s.angular_velocity * (WATER_SPIN_DAMPING * volume),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lattice_holds_the_volume() {
        let voxels = (0..16)
            .flat_map(|z| (0..8).flat_map(move |y| (0..16).map(move |x| IVec3::new(x, y, z))));
        let cells = float_lattice(
            voxels,
            IVec3::ZERO,
            IVec3::new(16, 8, 16),
            Vec3::new(8.0, 4.0, 8.0),
        );
        assert_eq!(cells.len(), 64);
        let v: f32 = cells.iter().map(|c| c.volume).sum();
        assert!((v - 16.0 * 8.0 * 16.0 / 4096.0).abs() < 1e-6);
        // The centroids balance about the centre of mass.
        let m: Vec3 = cells.iter().map(|c| c.point * c.volume).sum();
        assert!(m.length() < 1e-6, "{m}");
    }
}
