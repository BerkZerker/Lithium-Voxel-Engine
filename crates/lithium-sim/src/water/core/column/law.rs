//! Water's flux law in integers (water-math §23): the
//! local-inertial face update, q-centred, with upwind advection on fast
//! faces (the along-face term conservative), semi-implicit Manning friction
//! over a depth floor, the reversal damping, the equalisation cap and the
//! critical-flux cap.
//!
//! Everything is `i128` fixed point with truncating division (symmetric
//! under a mirror, so a symmetric world stays symmetric); the one root of
//! the friction, `h^(1/3)`, is an integer cube root and the critical speed
//! an integer square root, so the result is the same on every machine and
//! thread. The divisions and roots run in 64 bits when their operands fit,
//! which gives the same bits (`i128` division was most of the law's cost,
//! the solve's largest pass).

use crate::water::FILL;
use crate::water::core::fluid::{Face, FluidParams, FluxLaw, WaterLaw};

/// Q16 fixed point.
const Q: i128 = 1 << 16;
/// `g` in voxels/s² times 1024 per 100: `9.81 m/s² · 16 voxel/m`, with
/// the fill units' 1024 per voxel of height folded in (water-math §23).
const G_NUM: i128 = 981 * 16;
/// The denominator of [`G_NUM`] before the step and cell terms.
const G_DEN: i128 = 100 * FILL as i128;

/// `a / b` truncated toward zero, as `i128` division gives it, by a
/// 64-bit division when both fit.
#[inline]
pub(crate) fn div(a: i128, b: i128) -> i128 {
    match (i64::try_from(a), i64::try_from(b)) {
        (Ok(x), Ok(y)) if !(x == i64::MIN && y == -1) => (x / y) as i128,
        _ => a / b,
    }
}

/// `x.isqrt()`, in 64 bits when `x` fits.
#[inline]
pub(crate) fn isqrt_u128(x: u128) -> u128 {
    match u64::try_from(x) {
        Ok(x) => x.isqrt() as u128,
        Err(_) => x.isqrt(),
    }
}

/// The integer cube root of `x` (rounded down), bit by bit from its
/// highest set bit's triple (the triples above it leave the root 0), in
/// 64 bits when `x` fits.
pub(crate) fn icbrt(x: u128) -> u128 {
    if x == 0 {
        return 0;
    }
    let top = 127 - x.leading_zeros() as i32;
    let mut s = top - top % 3;
    if let Ok(x64) = u64::try_from(x) {
        // The root is under 2^22, `b` under 2^46, and `b << s` at most x.
        let (mut x, mut y) = (x64, 0u64);
        while s >= 0 {
            y <<= 1;
            let b = 3 * y * (y + 1) + 1;
            if (x >> s) >= b {
                x -= b << s;
                y += 1;
            }
            s -= 3;
        }
        return y as u128;
    }
    let mut x = x;
    let mut y: u128 = 0;
    while s >= 0 {
        y <<= 1;
        let b = 3 * y * (y + 1) + 1;
        if (x >> s) >= b {
            x -= b << s;
            y += 1;
        }
        s -= 3;
    }
    y
}

/// `g h` for depth `h` (fill units), squared voxels per substep², Q32.
fn gh_q32(h: i128, p: &FluidParams, k: i128) -> i128 {
    let s = p.steps_per_second.max(1) as i128;
    div(G_NUM * h * Q * Q, G_DEN * s * s * k * k)
}

/// A face's wave stiffness `g A Δt² / Δx` for open area `a` (sub-rows times
/// fill units) at `p`'s cell size and `k` substeps, Q16: the level change
/// of one fill unit drives this many fill units a substep through the face
/// per substep (the wave cap).
pub(crate) fn stiffness(a: i64, p: &FluidParams, k: u32) -> i64 {
    let s = p.steps_per_second.max(1) as i128;
    let (k, cv) = (k.max(1) as i128, p.cell_voxels.max(1) as i128);
    (G_NUM * a.max(0) as i128 * Q / (G_DEN * cv * s * s * k * k)).min(i64::MAX as i128) as i64
}

/// The shallow-water wave speed `√(g h)` for depth `h` (fill units),
/// voxels per substep, Q16.
pub(crate) fn wave_speed(h: i64, p: &FluidParams, substeps: u32) -> i64 {
    let k = substeps.max(1) as i128;
    isqrt_u128(gh_q32(h.max(0) as i128, p, k) as u128) as i64
}

/// Outgoing-wave (Sommerfeld) face from a body to a span beside it,
/// Q16 fill units a substep: `c d w`, `c` the [`wave_speed`] at the span's
/// depth `h`, `d` the body's level over the span's, `w` the face's wet
/// width, at most `room` (Q16, the water that brings the span to the body's
/// level). Whole fill units only: the face has no momentum, so what it
/// passes under a unit is no carry (a head of two fill units over a narrow
/// alcove passed 0.78 of a unit every substep, which moved no water and,
/// kept as the face's carry, held the lake awake for ever).
pub(crate) fn seam_wave(d: i64, h: i64, w: u32, room: i128, p: &FluidParams, k: u32) -> i64 {
    let q = wave_speed(h, p, k) as i128 * d as i128 * w as i128;
    let q = q
        .clamp(-room, room)
        .clamp(-(i64::MAX as i128), i64::MAX as i128) as i64;
    q / Q as i64 * Q as i64
}

impl FluxLaw for WaterLaw {
    fn flux(&self, f: &Face, p: &FluidParams) -> i64 {
        if f.area <= 0 || f.width == 0 {
            return 0;
        }
        let k = f.substeps.max(1) as i128;
        let s = p.steps_per_second.max(1) as i128;
        let cv = p.cell_voxels.max(1) as i128;
        let d_eta = (f.level[1] - f.level[0]) as i128;
        // 1. Dead-band: a head difference this small pushes nothing (a
        //    face at rest stays at rest; a moving one coasts on).
        let slack = d_eta.abs() < p.dead_band as i128;
        if slack && f.flux[1] == 0 && f.carry == 0 {
            return 0;
        }
        let a = f.area as i128;
        let w = f.width as i128;
        // The face's own momentum, Q16 fill units per substep (the carry
        // keeps what a thin sheet's flow has below a fill unit).
        let own = f.flux[1] as i128 * Q + f.carry as i128;
        let q = |i: usize| {
            if f.widths[i] == 0 {
                0
            } else if i == 1 {
                div(own, f.widths[i] as i128)
            } else {
                div(f.flux[i] as i128 * Q, f.widths[i] as i128)
            }
        };
        let (q0, q1, q2) = (q(0), q(1), q(2));
        // 2. q-centring (de Almeida 2012) on unit discharges; `m` is Q16
        //    from here on, truncated once at the solver.
        let th = p.theta_per_mille.min(1000) as i128;
        let q_avg = div(2 * th * q1 + (1000 - th) * (q0 + q2), 2000);
        let mut m = q_avg * w;
        // 3. First-order upwind momentum advection on fast faces, the x
        //    term conservative: ∂(u q)/∂x from the momentum flux at the two
        //    cells' centres, each its upwind face's discharge at that face's
        //    speed (none from a face running the other way), so water reaching
        //    a slow face (a front entering dry cells) carries its momentum
        //    into it; the cross term `v ∂q/∂z` as before
        //    (`advect_conservative` off: non-conservative advective `u ∂q/∂x` with the
        //    face's own speed, for A/B).
        let u = div(own, a);
        let fast = div(p.advect_speed_mm_s as i128 * 16 * Q, 1000 * s * k);
        let dir = if own != 0 {
            own.signum()
        } else {
            -d_eta.signum()
        };
        let iu = if dir > 0 { 0 } else { 2 };
        let au = f.areas[iu] as i128;
        let uu = if au > 0 && f.flux[iu] as i128 * dir > 0 {
            div(f.flux[iu] as i128 * Q, au)
        } else {
            0
        };
        let cons = p.advect_conservative;
        let advect = if cons {
            u.abs().max(uu.abs()) > fast
        } else {
            u.abs() > fast
        };
        if advect {
            let dx = if !cons {
                u * if u > 0 { q1 - q0 } else { q2 - q1 }
            } else if dir > 0 {
                u * q1 - uu * q0
            } else {
                uu * q2 - u * q1
            };
            let v = div(f.across as i128 * w, a);
            let dqz = match v.signum() {
                1 => q1 - q(3),
                -1 => q(4) - q1,
                _ => 0,
            };
            m -= div((dx + v * dqz) * w, cv * Q);
        }
        // 4. Gravity: -g A Δt² Δη / Δx, less the wave cap's cut.
        if !slack {
            let keep = Q - (f.gravity_cut as i128).clamp(0, Q);
            m -= div(G_NUM * a * d_eta * keep, G_DEN * cv * s * s * k * k);
        }
        // 5. Semi-implicit Manning friction, depth floored (Bates 2010):
        //    divide by 1 + g Δt n² |q| / h^(7/3) (Δt cancels: q per step).
        let floor = p.depth_floor_voxels.max(1) as i128 * FILL as i128;
        let h = div(a, w).max(floor).min(1 << 20);
        let c = (icbrt((h as u128) << 16) as i128).max(1);
        let n2 = (p.manning_e4 as i128).pow(2);
        let num = 981 * n2 * (1 << 20) * (f.flux[1] as i128).abs();
        let den = 10_000_000_000 * w * h * h * c;
        let mut out = div(m * den, den + num);
        // 6. Reversal damping: flux running up the surface slope.
        if out * d_eta > 0 {
            let r = 1000 * s * k;
            out = div(out * r, r + p.reversal_per_mille_s as i128);
        }
        // 7. Equalisation cap: no more than closes the level difference.
        let [sa, sb] = f.surface.map(|x| x.max(0) as i128);
        let sur = match (sa, sb) {
            (0, 0) => None,
            (0, x) | (x, 0) => Some(x),
            (x, y) => Some(div(x * y, x + y)),
        };
        if let Some(sur) = sur.filter(|_| p.equalise_per_mille > 0) {
            let cap = div(d_eta.abs() * sur * p.equalise_per_mille as i128 * Q, 1000);
            out = out.clamp(-cap, cap);
        }
        // 8. Critical-flux cap, |q| <= h √(g h) (Froude 1), on the faces
        //    the local-inertial form holds alone: with the advection term the
        //    face runs the full shallow-water momentum equation. An overfall
        //    (the receiving side's level under the sill) is critical at its
        //    brink, fast or not.
        let to = if out > 0 { f.level[1] } else { f.level[0] };
        let overfall = to < f.sill;
        if p.critical_cap && (overfall || (!advect && div(out.abs(), a) <= fast)) {
            let vc = isqrt_u128(gh_q32(div(a, w), p, k) as u128) as i128;
            let cap = a * vc;
            out = out.clamp(-cap, cap);
        }
        // 9. Courant cap where the substep count is at its most: at
        //    most the CFL fraction of a cell a substep.
        if f.substeps >= super::solve::MAX_SUBSTEPS {
            let cap = div(a * p.cfl_per_mille as i128 * cv * Q, 1000);
            out = out.clamp(-cap, cap);
        }
        out.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }
}

#[cfg(test)]
#[path = "law_tests.rs"]
mod law_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const F: i64 = FILL as i64;

    fn face(lo: i64, hi: i64, flux: i64) -> Face {
        let up = lo.max(hi);
        Face {
            level: [lo, hi],
            area: 4 * up,
            width: 4,
            sill: 0,
            surface: [16, 16],
            flux: [flux, flux, flux, 0, 0],
            carry: 0,
            widths: [4; 5],
            areas: [4 * up, 4 * up, 4 * up, 0, 0],
            across: 0,
            gravity_cut: 0,
            substeps: 1,
        }
    }

    #[test]
    fn cube_roots_are_exact_floors() {
        for x in [
            0u128,
            1,
            7,
            8,
            26,
            27,
            1000,
            999,
            1 << 60,
            (1 << 90) + 12345,
        ] {
            let r = icbrt(x);
            assert!(r * r * r <= x && (r + 1) * (r + 1) * (r + 1) > x, "{x}");
        }
    }

    /// The seam's outgoing wave passes whole fill units and keeps no
    /// remainder, so a head too small to pass one is no momentum.
    #[test]
    fn a_seam_wave_under_a_fill_unit_passes_nothing() {
        let p = FluidParams::default();
        let (h, room) = (887, i128::MAX);
        let c = wave_speed(h, &p, 1);
        assert!(c > 0 && c < Q as i64);
        let under = (Q as i64 - 1) / c;
        assert_eq!(seam_wave(under, h, 1, room, &p, 1), 0);
        assert_eq!(seam_wave(-under, h, 1, room, &p, 1), 0);
        let d = 40;
        let q = seam_wave(d, h, 3, room, &p, 1);
        assert_eq!(q, c * d * 3 / Q as i64 * Q as i64);
        assert!(q >= Q as i64, "a head over a unit passes water");
        assert_eq!(seam_wave(-d, h, 3, room, &p, 1), -q);
        assert_eq!(seam_wave(d, h, 3, 2 * Q + 5, &p, 1), 2 * Q as i64);
    }

    #[test]
    fn a_level_face_at_rest_stays_at_rest() {
        let p = FluidParams::default();
        assert_eq!(WaterLaw.flux(&face(8 * F, 8 * F, 0), &p), 0);
    }

    #[test]
    fn water_runs_downhill_and_the_law_is_mirror_symmetric() {
        let p = FluidParams::default();
        let down = WaterLaw.flux(&face(8 * F, 12 * F, 0), &p);
        assert!(down < 0, "{down}");
        let up = WaterLaw.flux(&face(12 * F, 8 * F, 0), &p);
        assert_eq!(up, -down);
        let moving = WaterLaw.flux(&face(8 * F, 12 * F, -3000), &p);
        let mirrored = WaterLaw.flux(&face(12 * F, 8 * F, 3000), &p);
        assert_eq!(moving, -mirrored);
    }

    #[test]
    fn a_thin_sheet_builds_up_flow_below_a_fill_unit() {
        // A sheet 1/32 voxel deep against one 1/16 deep on a level floor:
        // gravity pushes a third of a fill unit a substep, which truncated
        // to nothing every substep before the carry (the ledge's sheet
        // froze as a dome a third of a voxel high).
        let p = FluidParams::default();
        let mut f = Face {
            level: [F / 32, F / 16],
            area: 4 * F / 16,
            width: 4,
            sill: 0,
            surface: [16, 16],
            flux: [0; 5],
            carry: 0,
            widths: [4; 5],
            areas: [4 * F / 16, 4 * F / 16, 4 * F / 16, 0, 0],
            across: 0,
            gravity_cut: 0,
            substeps: 1,
        };
        let first = WaterLaw.flux(&f, &p);
        assert!(first < 0 && first > -(1 << 16), "{first}");
        let mut q = first;
        for _ in 0..8 {
            f.flux[1] = q / (1 << 16);
            f.carry = q - f.flux[1] * (1 << 16);
            q = WaterLaw.flux(&f, &p);
        }
        assert!(q <= -(1 << 16), "{q}");
    }

    #[test]
    fn the_critical_cap_bounds_the_flux() {
        let p = FluidParams::default();
        let f = WaterLaw.flux(&face(0, 16 * F, -10_000), &p) >> 16;
        let cap = 4 * 16 * F * wave_speed(16 * F, &p, 1) / (1 << 16);
        assert!(f.abs() <= cap, "{f} > {cap}");
    }

    #[test]
    fn an_overfall_runs_at_critical_flow_however_fast() {
        // Water 4 voxels deep over a sill at 8 falls to a side standing
        // at 2: fast (the advection branch), still capped at A √(g h).
        let p = FluidParams::default();
        let f = Face {
            level: [2 * F, 12 * F],
            area: 4 * 4 * F,
            width: 4,
            sill: 8 * F,
            surface: [16, 16],
            flux: [-60_000, -60_000, -60_000, 0, 0],
            carry: 0,
            widths: [4; 5],
            areas: [4 * 4 * F, 4 * 4 * F, 4 * 4 * F, 0, 0],
            across: 0,
            gravity_cut: 0,
            substeps: 1,
        };
        let q = WaterLaw.flux(&f, &p) / (1 << 16);
        let cap = 4 * 4 * F * wave_speed(4 * F, &p, 1) / (1 << 16);
        assert!(q < 0 && q.abs() <= cap, "{q} against {cap}");
        // Submerged (the far side over the sill), the same face runs free.
        let free = WaterLaw.flux(
            &Face {
                level: [10 * F, 12 * F],
                ..f
            },
            &p,
        );
        assert!(free.abs() >> 16 > cap, "{free}");
    }
}
