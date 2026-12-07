//! Impacts as impulses (water-math §25): a thrown object, a blast or a mass
//! of water landing moves water from the cells it strikes to a ring of
//! cells around them, with outward velocity on the ring's faces, in the
//! tick it happens. The column solver carries the wave from there, so a
//! wave that tops a rim spills real water. The volume moved is conserved
//! exactly: the ring gets what the middle gave, at most what it held. The
//! columns apply it (`Columns::kick`); the core wakes the body water there
//! first.

use glam::IVec3;
use lithium_core::World;

use crate::water::core::WaterCore;
use crate::water::core::body::flood::{Reader, bit_of};

/// One impact (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Impulse {
    /// Where it strikes (a voxel at or under the water's surface).
    pub at: IVec3,
    /// The struck cells: those whose middle is within this many voxels
    /// of `at` in x and z; the ring reaches twice as far.
    pub radius: i32,
    /// Fill units it moves out of the struck cells (at most what they
    /// hold).
    pub fill: i64,
    /// Outward speed on the ring's faces, mm/s.
    pub speed_mm_s: u32,
}

impl Impulse {
    /// The key impulses of one tick run in (position, then size).
    pub(crate) fn key(&self) -> (i32, i32, i32, i32, i64, u32) {
        (
            self.at.z,
            self.at.y,
            self.at.x,
            self.radius,
            self.fill,
            self.speed_mm_s,
        )
    }
}

/// Water striking water hard enough to throw it about, for the sound: an
/// impulse that moved water, or a landing that woke a body. Presentation
/// only: never hashed or saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splash {
    /// The voxel struck.
    pub at: IVec3,
    /// Fill units that struck (an impulse's: what it moved).
    pub fill: i64,
    /// Their speed, mm/s.
    pub speed_mm_s: u32,
}

/// The speed of a landing in mm/s: its exit velocity (Q16 voxels per
/// water step, `vel` horizontal and `vy`) and the speed gained over its
/// `drop` (Q16 voxels) at gravity `g` (Q16 voxels per step²), at `sps`
/// water steps a second.
pub(crate) fn landing_speed(vel: [i64; 2], vy: i64, drop: i64, g: i64, sps: u32) -> u32 {
    let v2 = vel[0] as i128 * vel[0] as i128
        + vel[1] as i128 * vel[1] as i128
        + vy as i128 * vy as i128
        + 2 * g as i128 * drop.max(0) as i128;
    let v = (v2.max(0) as u128).isqrt() as i128;
    // Q16 voxels a step to mm/s: a voxel is 62.5 mm.
    (v * sps as i128 * 1000 / (16 << 16)).clamp(0, u32::MAX as i128) as u32
}

impl WaterCore {
    /// An impact at the next tick (a thrown object, a blast, a mass of
    /// water falling in): see [`Impulse`]. The body water there wakes
    /// first.
    pub fn impulse(&mut self, i: Impulse) {
        self.impulses.push(i);
    }

    /// The splashes of the last tick, in the order they happened (the
    /// impulses in key order, then the landings step by step in stream
    /// key order).
    pub fn splashes(&self) -> &[Splash] {
        &self.columns.splashes
    }

    /// The water voxels in box `lo..hi` (max exclusive), still or in the
    /// columns, and the highest layer holding any: what an object there
    /// displaces and where its surface is.
    pub fn water_in(&self, world: &World, lo: IVec3, hi: IVec3) -> (i64, Option<i32>) {
        let mut rd = Reader::new(world, self.liquid);
        let (mut n, mut top) = (0i64, None);
        if hi.cmple(lo).any() {
            return (n, top);
        }
        let (blo, bhi): (IVec3, IVec3) = (lo >> 3, (hi - IVec3::ONE) >> 3);
        for bz in blo.z..=bhi.z {
            for by in blo.y..=bhi.y {
                for bx in blo.x..=bhi.x {
                    let gb = IVec3::new(bx, by, bz);
                    let still = rd.brick(gb).water;
                    let held = self.columns.held_in(gb);
                    if still.iter().chain(&held).all(|&w| w == 0) {
                        continue;
                    }
                    let o = gb * 8;
                    let (a, b) = (lo.max(o), hi.min(o + IVec3::splat(8)));
                    for z in a.z..b.z {
                        for y in a.y..b.y {
                            for x in a.x..b.x {
                                let v = IVec3::new(x, y, z);
                                let (w, bit) = bit_of(v);
                                let wet = (still[w] >> bit) & 1 != 0
                                    || (held[w] >> bit) & 1 != 0 && self.columns.is_wet(v);
                                if wet {
                                    n += 1;
                                    top = top.max(Some(y));
                                }
                            }
                        }
                    }
                }
            }
        }
        (n, top)
    }
}
