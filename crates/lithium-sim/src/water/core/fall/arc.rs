//! A fall stream's arc (water-math §25): the parabola from the exit point
//! and velocity, walked voxel by voxel in fixed point until it meets a
//! solid or still water. The walk takes time steps short enough that no
//! axis moves more than a voxel in one, and between two points it visits
//! the voxels axis by axis (x, then z, then y), so the path is 6-connected
//! and the same on every machine (integers only). An arc that meets the
//! frontier (an unloaded brick) or flies past its limits runs down from its
//! last open voxel as down a wall, so its water always lands.

use glam::IVec3;

use crate::water::core::body::flood::{Reader, bit_of};

/// Q16 fixed point: positions in voxels, velocities in voxels per water
/// step, times in water steps.
pub(crate) const Q: i64 = 1 << 16;
/// Water steps an arc flies at most (20 s at 30 steps a second).
const MAX_STEPS: i64 = 600;
/// Voxels an arc's walk visits at most.
const MAX_VOXELS: usize = 8192;

/// `g` in Q16 voxels per water step², at `steps_per_second` water steps a
/// second (`9.81 m/s² · 16 voxel/m`).
pub(crate) fn gravity(steps_per_second: u32) -> i64 {
    let s = steps_per_second.max(1) as i64;
    981 * 16 * Q / (100 * s * s)
}

/// Where an arc ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hit {
    /// The last open voxel before a solid (the floor or a wall): the
    /// water lands in the column span holding it.
    Open(IVec3),
    /// A still water voxel: the water joins the body owning it.
    Water(IVec3),
}

/// How far over a shut lip voxel its water may leave, voxels (a tall
/// plant's height).
const SHUT_CLIMB: i32 = 8;

/// A traced arc: where it lands, after how long, and the bricks it
/// passes (in key order), which a write must touch to move the landing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Trace {
    /// `None` only when the lip's own voxel is not loaded, or it, the
    /// voxel behind it and those over it are shut (the water waits in the
    /// delay line until a trace lands it); a shut lip lands its water
    /// back behind it or over it.
    pub(crate) hit: Option<Hit>,
    /// Fall time, Q16 water steps.
    pub(crate) time: i64,
    /// Global bricks along the path, sorted, no repeats.
    pub(crate) bricks: Vec<IVec3>,
}

/// Trace the arc from `from` (Q16 voxels) with velocity `vel` (Q16
/// voxels per water step) under gravity `g` (Q16 voxels per step²).
pub(crate) fn trace(rd: &mut Reader<'_>, from: [i64; 3], vel: [i64; 3], g: i64) -> Trace {
    let mut out = Trace::default();
    let at = |t: i64| -> [i64; 3] {
        let t = t as i128;
        let q = Q as i128;
        [
            (from[0] as i128 + vel[0] as i128 * t / q) as i64,
            (from[1] as i128 + vel[1] as i128 * t / q - g as i128 * t * t / (2 * q * q)) as i64,
            (from[2] as i128 + vel[2] as i128 * t / q) as i64,
        ]
    };
    let vox = |p: [i64; 3]| {
        IVec3::new(
            p[0].div_euclid(Q) as i32,
            p[1].div_euclid(Q) as i32,
            p[2].div_euclid(Q) as i32,
        )
    };
    let mut cur = vox(from);
    let mut last_open = cur;
    let mut t = 0i64;
    let mut seen = 0usize;
    let mut bricks = vec![cur >> 3];
    // The start voxel itself (the lip's first open voxel) must be open.
    match look(rd, cur) {
        Look::Open => {}
        Look::Water => {
            out.hit = Some(Hit::Water(cur));
            out.bricks = bricks;
            return out;
        }
        Look::Solid => {
            // Shut (a plant grown into the lip, an edit; grass in the
            // meadow's lips held its streams' water in flight for good):
            // the water goes back behind the lip, to the donor's side, else
            // over what shuts it, as a spill into a plant leaves over it.
            // Shut all the way: it waits.
            let back = vox([0, 1, 2].map(|i| from[i] - vel[i].signum()));
            let over = (1..=SHUT_CLIMB).map(|dy| cur + IVec3::Y * dy);
            for v in std::iter::once(back).filter(|&b| b != cur).chain(over) {
                match look(rd, v) {
                    Look::Open => out.hit = Some(Hit::Open(v)),
                    Look::Water => out.hit = Some(Hit::Water(v)),
                    Look::Solid => continue,
                    Look::Unloaded => {}
                }
                break;
            }
            out.bricks = bricks;
            return out;
        }
        Look::Unloaded => {
            out.bricks = bricks;
            return out;
        }
    }
    'walk: while t < MAX_STEPS * Q && seen < MAX_VOXELS {
        let vy = (vel[1] - g * t / Q).abs();
        let speed = vel[0].abs().max(vel[2].abs()).max(vy + g).max(1);
        let dt = (Q * Q / speed).clamp(1, Q);
        t += dt;
        let next = vox(at(t));
        // Axis by axis: x, z, y.
        for axis in [0usize, 2, 1] {
            loop {
                let d = next[axis] - cur[axis];
                if d == 0 {
                    break;
                }
                let mut step = cur;
                step[axis] += d.signum();
                seen += 1;
                if bricks.last() != Some(&(step >> 3)) {
                    bricks.push(step >> 3);
                }
                match look(rd, step) {
                    Look::Open => {
                        cur = step;
                        last_open = cur;
                    }
                    Look::Water => {
                        out.hit = Some(Hit::Water(step));
                        out.time = t;
                        break 'walk;
                    }
                    Look::Solid => {
                        out.hit = Some(Hit::Open(last_open));
                        out.time = t;
                        break 'walk;
                    }
                    Look::Unloaded => break 'walk,
                }
            }
        }
    }
    if out.hit.is_none() {
        // The arc met the frontier or flew too long. The frontier is a wall
        // (the bodies' rule): the water runs down it from the last open
        // voxel to what stops it there.
        let vy = vel[1] - g * t / Q;
        let y0 = at(t)[1].min(last_open.y as i64 * Q + Q - 1);
        let mut cur = last_open;
        for _ in 0..MAX_VOXELS {
            let step = cur - IVec3::Y;
            if bricks.last() != Some(&(step >> 3)) {
                bricks.push(step >> 3);
            }
            match look(rd, step) {
                Look::Open => cur = step,
                Look::Water => {
                    out.hit = Some(Hit::Water(step));
                    break;
                }
                Look::Solid | Look::Unloaded => break,
            }
        }
        // Both land at the bottom of `cur` (a water hit's surface is the
        // top of the voxel under it).
        out.hit = out.hit.or(Some(Hit::Open(cur)));
        out.time = t + fall_time(y0 - cur.y as i64 * Q, vy, g);
    }
    bricks.sort_by_key(|b| (b.z, b.y, b.x));
    bricks.dedup();
    out.bricks = bricks;
    out
}

/// What one voxel of the path is.
enum Look {
    Open,
    Water,
    Solid,
    Unloaded,
}

fn look(rd: &mut Reader<'_>, v: IVec3) -> Look {
    let m = rd.brick(v >> 3);
    if m.unloaded {
        return Look::Unloaded;
    }
    let (w, b) = bit_of(v);
    if (m.solid[w] >> b) & 1 != 0 {
        Look::Solid
    } else if (m.water[w] >> b) & 1 != 0 {
        Look::Water
    } else {
        Look::Open
    }
}

/// The fall time (Q16 water steps) from height `h` (Q16 voxels) over the
/// landing with vertical velocity `vy` (Q16 voxels per step, up
/// positive): the root of `h + vy t - g t² / 2 = 0`.
pub(crate) fn fall_time(h: i64, vy: i64, g: i64) -> i64 {
    if h <= 0 && vy <= 0 {
        return 0;
    }
    let (h, vy, g) = (h.max(0) as i128, vy as i128, g.max(1) as i128);
    let q = Q as i128;
    // t = (vy + √(vy² + 2 g h)) / g, all Q16.
    let disc = vy * vy + 2 * g * h;
    ((vy + (disc as u128).isqrt() as i128) * q / g) as i64
}
