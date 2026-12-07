//! Local wind in the foliage sway (`docs/systems/wind.md` §5,
//! `wind-math.md` §8): the strongest few live emitters (the gust tool's
//! blast, a vortex, a directional fan) bend the grass and trees around
//! them. The CPU picks them and quantises each one's centre, radius and
//! amplitude per class once a frame into [`SwayEmitter`]s in the
//! [`super::SwayParams`]; the CPU picking and the GPU's field pass then
//! add the same integer term to each brick column's amplitudes.
//!
//! The falloff is the field's `(1 - rho^2)^2`; a blast or vortex leans
//! along `4 rho` times its direction (no square root: the shader and the
//! CPU stay integer and equal), so the foliage is pushed hardest in a
//! ring about half the radius out, and not at all right under the centre.

use bytemuck::{Pod, Zeroable};
use glam::DVec3;

use super::noise::{ONE, Q};
use crate::consts::VOXELS_PER_METER;
use crate::wind::{EmitterKind, WindEmitter};

/// Most emitters the sway follows at once (the strongest; WGSL twin:
/// the `emitters` array of `SwayUniform`).
pub const MAX_SWAY_EMITTERS: usize = 4;

/// Largest emitter radius the sway follows, level 0 voxels (64 m less a
/// voxel: the falloff's integer arithmetic stays in 32 bits).
pub const MAX_SWAY_EMITTER_RADIUS: i32 = 1023;

/// [`SwayEmitter::kind`] values (WGSL twins `SWAY_GUST_*` in
/// `sway_field.wgsl`).
pub const GUST_BLAST: u32 = 0;
/// See [`GUST_BLAST`].
pub const GUST_VORTEX: u32 = 1;
/// See [`GUST_BLAST`].
pub const GUST_DIRECTIONAL: u32 = 2;

/// One emitter as the sway sees it this frame, all integers.
///
/// WGSL twin: `SwayEmitter` in `common.wgsl` (32 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SwayEmitter {
    /// Centre, absolute level 0 voxel column (x, z).
    pub cx: i32,
    /// See `cx`.
    pub cz: i32,
    /// Radius, level 0 voxels (1 to [`MAX_SWAY_EMITTER_RADIUS`]).
    pub radius: i32,
    /// [`GUST_BLAST`], [`GUST_VORTEX`] or [`GUST_DIRECTIONAL`].
    pub kind: u32,
    /// Blade amplitude at the full falloff, Q4 level 0 voxels.
    pub blade: i32,
    /// Tree amplitude at the full falloff, Q4 level 0 voxels.
    pub tree: i32,
    /// A directional emitter's unit xz direction, Q12.
    pub dir_x: i32,
    /// See `dir_x`.
    pub dir_z: i32,
}

const _: () = assert!(size_of::<SwayEmitter>() == 32);

impl SwayEmitter {
    /// The sway's view of `e` at clock time `step` (fractional steps
    /// allowed) with the classes' gains per m/s (`blade_gain`,
    /// `tree_gain`, level 0 voxels), or `None` when it has no horizontal
    /// push now (an updraft, faded out, out of range).
    pub fn of(e: &WindEmitter, step: f64, blade_gain: f32, tree_gain: f32) -> Option<Self> {
        let a = e.strength as f64 * e.envelope(step) as f64;
        let q4 = |g: f32| (a * g as f64 * 16.0).round().clamp(-127.0, 127.0) as i32;
        let (blade, tree) = (q4(blade_gain), q4(tree_gain));
        if blade == 0 && tree == 0 {
            return None;
        }
        let (kind, dir) = match e.kind {
            EmitterKind::Blast => (GUST_BLAST, [0, 0]),
            EmitterKind::Vortex => (GUST_VORTEX, [0, 0]),
            EmitterKind::Directional(d) => {
                let h = glam::Vec2::new(d.x, d.z).normalize_or_zero();
                if h == glam::Vec2::ZERO {
                    return None;
                }
                let q = |v: f32| (v as f64 * ONE as f64).round() as i32;
                (GUST_DIRECTIONAL, [q(h.x), q(h.y)])
            }
            EmitterKind::Updraft => return None,
        };
        let c: DVec3 = (e.centre * VOXELS_PER_METER as f64).floor();
        let fits = |v: f64| v.abs() < (1u64 << 30) as f64;
        if !(fits(c.x) && fits(c.z)) {
            return None;
        }
        let radius = (e.radius as f64 * VOXELS_PER_METER as f64)
            .round()
            .clamp(1.0, MAX_SWAY_EMITTER_RADIUS as f64) as i32;
        Some(Self {
            cx: c.x as i32,
            cz: c.z as i32,
            radius,
            kind,
            blade,
            tree,
            dir_x: dir[0],
            dir_z: dir[1],
        })
    }

    /// What this emitter adds to the amplitudes (blade x, z, tree x, z,
    /// Q4 voxels) of the brick column centred on level 0 voxel column
    /// `(x, z)`. WGSL twin: `sway_gust` in `sway_field.wgsl`.
    pub fn push(&self, x: i32, z: i32) -> [i32; 4] {
        let (dx, dz) = (x.wrapping_sub(self.cx), z.wrapping_sub(self.cz));
        let r = self.radius as u32;
        if dx.unsigned_abs() >= r || dz.unsigned_abs() >= r {
            return [0; 4];
        }
        let rr = (dx * dx + dz * dz) as u32;
        let r2 = r * r;
        if rr >= r2 {
            return [0; 4];
        }
        // rho^2 in Q12, then the falloff (1 - rho^2)^2 in Q12.
        let rho2 = ((rr << Q) / r2) as i32;
        let one = ONE - rho2;
        let fall = (one * one) >> Q;
        // The direction in Q12: 4 rho times the radial or tangential unit
        // vector, or the fan's.
        let v = match self.kind {
            GUST_BLAST => [dx * (4 * ONE) / self.radius, dz * (4 * ONE) / self.radius],
            GUST_VORTEX => [-dz * (4 * ONE) / self.radius, dx * (4 * ONE) / self.radius],
            _ => [self.dir_x, self.dir_z],
        };
        let (b, t) = ((self.blade * fall) >> Q, (self.tree * fall) >> Q);
        [
            (b * v[0]) >> Q,
            (b * v[1]) >> Q,
            (t * v[0]) >> Q,
            (t * v[1]) >> Q,
        ]
    }
}

/// The strongest [`MAX_SWAY_EMITTERS`] of `emitters` at clock time `step`
/// as the sway sees them (strongest first, ties by id: deterministic),
/// written into `out`; returns how many.
pub(super) fn pick(
    emitters: &[WindEmitter],
    step: f64,
    blade_gain: f32,
    tree_gain: f32,
    out: &mut [SwayEmitter; MAX_SWAY_EMITTERS],
) -> u32 {
    let mut best: [(i32, u64, SwayEmitter); MAX_SWAY_EMITTERS] =
        [(0, 0, SwayEmitter::default()); MAX_SWAY_EMITTERS];
    let mut n = 0;
    for e in emitters.iter().take(crate::wind::MAX_EMITTERS) {
        let Some(s) = SwayEmitter::of(e, step, blade_gain, tree_gain) else {
            continue;
        };
        let key = (s.blade.abs().max(s.tree.abs()), e.id, s);
        // Insertion into the sorted list (strongest first, then id).
        let better = |a: &(i32, u64, SwayEmitter), b: &(i32, u64, SwayEmitter)| {
            a.0 > b.0 || (a.0 == b.0 && a.1 < b.1)
        };
        let mut i = n;
        while i > 0 && better(&key, &best[i - 1]) {
            if i < MAX_SWAY_EMITTERS {
                best[i] = best[i - 1];
            }
            i -= 1;
        }
        if i < MAX_SWAY_EMITTERS {
            best[i] = key;
            n = (n + 1).min(MAX_SWAY_EMITTERS);
        }
    }
    *out = [SwayEmitter::default(); MAX_SWAY_EMITTERS];
    for (o, b) in out.iter_mut().zip(&best[..n]) {
        *o = b.2;
    }
    n as u32
}

#[cfg(test)]
mod tests {
    use glam::DVec3;

    use super::*;
    use crate::sway::{SwayParams, SwaySettings, unpack_amplitude};
    use crate::wind::{WindField, WindSettings};

    fn blast(id: u64, centre: DVec3, strength: f32) -> WindEmitter {
        WindEmitter {
            id,
            kind: EmitterKind::Blast,
            centre,
            radius: 6.0,
            strength,
            start_step: 0,
            attack: 30,
            hold: 60,
            release: 120,
        }
    }

    /// Calm air with `emitters`: the sway at `time_s`.
    fn sway(emitters: Vec<WindEmitter>, time_s: f64) -> SwayParams {
        let mut w = WindField::new(WindSettings::default().calm());
        w.emitters = emitters;
        SwayParams::new(&w, &SwaySettings::default(), time_s)
    }

    /// Blade amplitudes (x, z) at level 0 voxel column (x, z).
    fn blade(p: &SwayParams, x: i32, z: i32) -> IVec {
        let a = p.amplitudes(x, z, 0);
        (unpack_amplitude(a, 0), unpack_amplitude(a, 1))
    }
    type IVec = (i32, i32);

    #[test]
    fn a_blast_pushes_the_grass_outward_in_a_ring() {
        let c = DVec3::new(10.0, 2.0, 10.0);
        let p = sway(vec![blast(1, c, 12.0)], 0.5);
        assert!(p.is_on(), "a gust sways calm grass");
        assert_eq!(p.emitter_count, 1);
        let (cx, cz) = (160, 160);
        assert_eq!(blade(&p, cx, cz), (0, 0), "nothing right under the centre");
        let (ex, _) = blade(&p, cx + 48, cz);
        let (wx, _) = blade(&p, cx - 48, cz);
        let (_, nz) = blade(&p, cx, cz - 48);
        assert!(ex > 16 && wx < -16 && nz < -16, "{ex} {wx} {nz}");
        assert_eq!(ex, -wx, "symmetric");
        assert_eq!(blade(&p, cx + 96, cz), (0, 0), "nothing at the radius");
        // A vortex turns the grass round the centre instead.
        let mut v = blast(1, c, 12.0);
        v.kind = EmitterKind::Vortex;
        let p = sway(vec![v], 0.5);
        let (x, z) = blade(&p, cx + 48, cz);
        assert!(x == 0 && z > 16, "{x} {z}");
        // Faded out, or an updraft: nothing, and calm air is off again.
        assert!(!sway(vec![blast(1, c, 12.0)], 10.0).is_on());
        let mut up = blast(1, c, 12.0);
        up.kind = EmitterKind::Updraft;
        assert!(!sway(vec![up], 0.5).is_on());
    }

    #[test]
    fn the_strongest_four_are_kept_in_a_fixed_order() {
        let at = |i: u64| DVec3::new(i as f64 * 20.0, 0.0, 0.0);
        let strengths = [4.0, 9.0, 1.0, 9.0, 6.0, 2.0];
        let all: Vec<_> = strengths
            .iter()
            .enumerate()
            .map(|(i, &s)| blast(i as u64 + 1, at(i as u64), s))
            .collect();
        let p = sway(all.clone(), 0.5);
        assert_eq!(p.emitter_count, 4);
        let kept: Vec<i32> = p.emitters.iter().map(|e| e.cx / 320).collect();
        // Strongest first, the two equal ones by id: 2 (index 1), 4 (3).
        assert_eq!(kept, [1, 3, 4, 0]);
        // The order the world lists them in does not matter.
        let mut rev = all;
        rev.reverse();
        assert_eq!(sway(rev, 0.5), p);
    }
}
