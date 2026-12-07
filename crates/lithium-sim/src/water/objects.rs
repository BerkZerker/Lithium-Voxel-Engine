//! Objects and blasts in the water (water.md "Objects, players, blasts and
//! water", water-math §17):
//!
//! - **Flow.** The core's flow snapshot is the world's [`FlowSampler`]
//!   ([`WaterSim::flow_sampler`]): the object physics' buoyancy and drag
//!   read the columns' and streams' water through it.
//! - **Entries.** An awake object entering water faster than
//!   [`WaterConfig::object_wake_mm_s`](super::config::WaterConfig)
//!   strikes it as an impulse ([`WaterSim::object_impulses`]), with a
//!   ripple ring. Under the sea's waves the water it enters is the
//!   drawn one: a float riding them never leaves it.
//! - **Blasts.** Every force event ([`World::take_blasts`]) strikes the
//!   water within its reach as an impulse ([`blast_impulse`]).
//!
//! Objects are read in serial order and their boxes quantised, so the
//! water stays identical on any thread count.

use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{IVec3, Mat3, Quat, Vec3};
use lithium_core::World;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::destruct::Blast;
use lithium_core::flow::FlowSampler;
use lithium_core::object::VoxelObject;

use super::WaterSim;
use super::core::fall::impulse::Impulse;

const VPM: f32 = VOXELS_PER_METER as f32;
/// Force units per Q10 force.
const FORCE_UNIT: i64 = 1024;
/// Smallest blast reach, voxels.
const MIN_REACH: i64 = 4;
/// Largest blast reach, voxels (8 m).
const MAX_REACH: i64 = 128;

/// The world's objects in serial order.
fn objects(world: &World) -> Vec<&VoxelObject> {
    let mut list: Vec<&VoxelObject> = world.objects.iter().map(|(_, o)| o).collect();
    list.sort_by_key(|o| o.serial);
    list
}

fn q(x: f32, unit: f32) -> f32 {
    (x * unit).round() / unit
}

/// An object's box as the water sees it: the lattice voxel its positions
/// are measured from, its centre (voxels from the anchor) and its
/// world-axis bounds one voxel wider, all from a quantised pose (so the
/// same bits on any machine).
struct ObjectBox {
    anchor: IVec3,
    centre: Vec3,
    lo: Vec3,
    hi: Vec3,
}

impl ObjectBox {
    fn of(o: &VoxelObject) -> Self {
        let s = &o.state;
        let r = s.rotation;
        let r = Quat::from_xyzw(
            q(r.x, 4096.0),
            q(r.y, 4096.0),
            q(r.z, 4096.0),
            q(r.w, 4096.0),
        )
        .normalize();
        let rot = Mat3::from_quat(r);
        let anchor = lithium_core::coords::lattice_anchor(s.position);
        let pos = (s.position * VPM as f64 - anchor.as_dvec3()).as_vec3();
        let com = Vec3::new(q(pos.x, 16.0), q(pos.y, 16.0), q(pos.z, 16.0));
        let (min, max) = (o.shape.local_min, o.shape.local_max);
        let mid = (min + max).as_vec3() * 0.5;
        let half = (max - min).as_vec3() * 0.5;
        let centre = com + rot * (mid - o.shape.com);
        let ext = rot.abs() * half;
        Self {
            anchor,
            centre,
            lo: centre - ext - Vec3::ONE,
            hi: centre + ext + Vec3::ONE,
        }
    }
}

impl WaterSim {
    /// The sampler this simulation installs as [`World::flow`].
    pub fn flow_sampler(&self) -> Arc<dyn FlowSampler> {
        self.core.flow()
    }
}

/// A blast as the core's impulse: the reach (`blast_reach_cm` per force
/// unit, 4 to 128 voxels) and speed (`blast_speed_cm_s` per force unit) of
/// the blast shape in integers; the inner disk (half the reach)
/// gives all its water to the ring around it.
pub(crate) fn blast_impulse(b: &Blast, (reach_cm, speed_cm_s): (u32, u32)) -> Impulse {
    let force = b.force as i64;
    // Voxels: force / 1024 units x reach_cm x 0.16.
    let reach =
        (force * reach_cm as i64 * 16 / (FORCE_UNIT * 100)).clamp(MIN_REACH, MAX_REACH) as i32;
    let speed = (force * speed_cm_s as i64 * 10 / FORCE_UNIT).clamp(0, MAX_BLAST_MM_S);
    let radius = (reach / 2).max(1);
    let side = 2 * radius as i64 + 1;
    Impulse {
        at: b.origin,
        radius,
        fill: side * side * 64 * crate::water::FILL as i64,
        speed_mm_s: speed as u32,
    }
}

/// The fastest a blast or an object throws water, mm/s (the streams'
/// fastest exit, `MAX_EXIT`).
const MAX_BLAST_MM_S: i64 = 15_000;

/// Ticks out of the water after which an object has left it (half a
/// second): a float thrown off a crest, or one bobbing up out of a pool,
/// is back before that and strikes nothing.
const LEFT_TICKS: u8 = 10;

/// The least radius of an object's impulse, voxels: every point of a
/// cell is within 3 of its middle in x and z (2 and 2), so the struck
/// cell is always in it.
const MIN_STRIKE_RADIUS: i32 = 3;

impl WaterSim {
    /// Objects entering the water strike it: an awake object moving faster
    /// than [`WaterConfig::object_wake_mm_s`](super::config::WaterConfig)
    /// whose box holds water now and held none for the last [`LEFT_TICKS`]
    /// ticks queues an impulse: the box's water voxels move from the cells
    /// under it to the ring around them at its downward speed. On the sea's
    /// waves ([`lithium_core::sea::waves_over`]) the box is taken as far
    /// under the rest level as it is under the drawn surface, so a float
    /// the crests lift clear of the still voxels has not left the water,
    /// and an object strikes only when it also moves that fast against the
    /// surface (a wave washing over something that stands still is no
    /// entry, nor is a float set down by one). Objects are read in serial
    /// order; those in water are kept by serial (a `BTreeMap`; a sleeping
    /// one keeps its state). Each strike adds a ripple ring at tick `t`
    /// (presentation).
    pub(crate) fn object_impulses(&mut self, world: &World, t: u64) {
        let v_wake = self.config().object_wake_mm_s as f32 / 1000.0;
        let was = std::mem::take(&mut self.work.in_water);
        let mut now = BTreeMap::new();
        let mut rings = Vec::new();
        for o in objects(world) {
            if o.sleeping {
                if let Some(&out) = was.get(&o.serial) {
                    now.insert(o.serial, out);
                }
                continue;
            }
            let b = ObjectBox::of(o);
            let reach = ((b.hi.y - b.lo.y) * 0.5).ceil() as i32;
            let (lift, water) = match lithium_core::sea::waves_over(world, o.state.position, reach)
            {
                Some((s, top)) => ((s.y - (top + 1) as f32).round() as i32, s.velocity),
                None => (0, Vec3::ZERO),
            };
            let lo = b.lo.floor().as_ivec3() + b.anchor - IVec3::Y * lift;
            let hi = b.hi.ceil().as_ivec3() + b.anchor - IVec3::Y * lift;
            let (wet, top) = self.core.water_in(world, lo, hi);
            let Some(top) = top.filter(|_| wet > 0) else {
                if let Some(&out) = was.get(&o.serial).filter(|&&out| out + 1 < LEFT_TICKS) {
                    now.insert(o.serial, out + 1);
                }
                continue;
            };
            now.insert(o.serial, 0);
            let v = o.state.velocity - water;
            let s2 = v.length_squared().min(o.state.velocity.length_squared());
            if was.contains_key(&o.serial) || s2 <= v_wake * v_wake {
                continue;
            }
            let c = b.centre.floor().as_ivec3() + b.anchor;
            log::debug!(
                "water: object {} strikes it at {:.2} m/s ({wet} voxels)",
                o.serial,
                s2.sqrt()
            );
            let down = (-v.y * 1000.0).max(0.0) as i64;
            self.core.impulse(Impulse {
                at: IVec3::new(c.x, top, c.z),
                radius: ((hi.x - lo.x).max(hi.z - lo.z) / 2).max(MIN_STRIKE_RADIUS),
                fill: wet * crate::water::FILL as i64,
                speed_mm_s: down.min(MAX_BLAST_MM_S) as u32,
            });
            let at = Vec3::new(b.centre.x, (top + 1 - b.anchor.y) as f32, b.centre.z);
            rings.push((b.anchor, at, (s2 / 25.0).min(1.0)));
        }
        self.work.in_water = now;
        for (anchor, at, strength) in rings {
            self.push_ripple(anchor, at, strength, t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A blast's impulse preserves the blast shape in integers: one
    /// force unit reaches 16 voxels at 1 m/s per 100 cm/s.
    #[test]
    fn a_blast_impulse_keeps_the_blast_shape() {
        let b = Blast {
            origin: IVec3::new(3, -2, 5),
            force: 1024,
            step: 0,
        };
        let i = blast_impulse(&b, (100, 400));
        assert_eq!((i.at, i.radius, i.speed_mm_s), (b.origin, 8, 4000));
        assert_eq!(i.fill, 17 * 17 * 64 * crate::water::FILL as i64);
        let small = blast_impulse(&Blast { force: 1, ..b }, (100, 400));
        assert_eq!(small.radius, 2, "the least reach, 4 voxels");
        let big = blast_impulse(
            &Blast {
                force: 1 << 30,
                ..b
            },
            (100, 400),
        );
        assert_eq!((big.radius, big.speed_mm_s), (64, 15_000));
    }
}
