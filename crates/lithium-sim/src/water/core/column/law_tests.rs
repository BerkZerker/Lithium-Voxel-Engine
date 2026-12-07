//! The face law against its reference: the law's integer fast paths (64-bit
//! division and roots where the operands fit) give the reference's every
//! bit.

use super::*;
use crate::water::core::fluid::{Face, FluidParams, FluxLaw, WaterLaw};

/// [`icbrt`] as written first: every bit pair from the top.
fn icbrt_ref(x: u128) -> u128 {
    let mut x = x;
    let mut y: u128 = 0;
    let mut s: i32 = 126;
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

fn gh_q32_ref(h: i128, p: &FluidParams, k: i128) -> i128 {
    let s = p.steps_per_second.max(1) as i128;
    G_NUM * h * Q * Q / (G_DEN * s * s * k * k)
}

/// The law as written before the fast paths, all in `i128`.
fn flux_ref(f: &Face, p: &FluidParams) -> i64 {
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
            own / f.widths[i] as i128
        } else {
            f.flux[i] as i128 * Q / f.widths[i] as i128
        }
    };
    let (q0, q1, q2) = (q(0), q(1), q(2));
    // 2. q-centring (de Almeida 2012) on unit discharges; `m` is Q16
    //    from here on, truncated once at the solver.
    let th = p.theta_per_mille.min(1000) as i128;
    let q_avg = (2 * th * q1 + (1000 - th) * (q0 + q2)) / 2000;
    let mut m = q_avg * w;
    // 3. First-order upwind momentum advection on fast faces, the x term
    //    conservative: ∂(u q)/∂x from the momentum flux at the two cells'
    //    centres, each its upwind face's discharge at that face's speed (none
    //    from a face running the other way), so water reaching a slow face (a
    //    front entering dry cells) carries its momentum into it; the cross
    //    term `v ∂q/∂z` as before (`advect_conservative` off: non-conservative advective
    //    `u ∂q/∂x` with the face's own speed, for A/B).
    let u = own / a;
    let fast = p.advect_speed_mm_s as i128 * 16 * Q / (1000 * s * k);
    let dir = if own != 0 {
        own.signum()
    } else {
        -d_eta.signum()
    };
    let iu = if dir > 0 { 0 } else { 2 };
    let au = f.areas[iu] as i128;
    let uu = if au > 0 && f.flux[iu] as i128 * dir > 0 {
        f.flux[iu] as i128 * Q / au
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
        let v = f.across as i128 * w / a;
        let dqz = match v.signum() {
            1 => q1 - q(3),
            -1 => q(4) - q1,
            _ => 0,
        };
        m -= (dx + v * dqz) * w / (cv * Q);
    }
    // 4. Gravity: -g A Δt² Δη / Δx, less the wave cap's cut.
    if !slack {
        let keep = Q - (f.gravity_cut as i128).clamp(0, Q);
        m -= G_NUM * a * d_eta * keep / (G_DEN * cv * s * s * k * k);
    }
    // 5. Semi-implicit Manning friction, depth floored (Bates 2010):
    //    divide by 1 + g Δt n² |q| / h^(7/3) (Δt cancels: q per step).
    let floor = p.depth_floor_voxels.max(1) as i128 * FILL as i128;
    let h = (a / w).max(floor).min(1 << 20);
    let c = (icbrt_ref((h as u128) << 16) as i128).max(1);
    let n2 = (p.manning_e4 as i128).pow(2);
    let num = 981 * n2 * (1 << 20) * (f.flux[1] as i128).abs();
    let den = 10_000_000_000 * w * h * h * c;
    let mut out = m * den / (den + num);
    // 6. Reversal damping: flux running up the surface slope.
    if out * d_eta > 0 {
        let r = 1000 * s * k;
        out = out * r / (r + p.reversal_per_mille_s as i128);
    }
    // 7. Equalisation cap: no more than closes the level difference.
    let [sa, sb] = f.surface.map(|x| x.max(0) as i128);
    let sur = match (sa, sb) {
        (0, 0) => None,
        (0, x) | (x, 0) => Some(x),
        (x, y) => Some(x * y / (x + y)),
    };
    if let Some(sur) = sur.filter(|_| p.equalise_per_mille > 0) {
        let cap = d_eta.abs() * sur * p.equalise_per_mille as i128 * Q / 1000;
        out = out.clamp(-cap, cap);
    }
    // 8. Critical-flux cap, |q| <= h √(g h) (Froude 1), on the faces the
    //    local-inertial form holds alone: with the advection term the face
    //    runs the full shallow-water momentum equation. An overfall (the
    //    receiving side's level under the sill) is critical at its brink, fast
    //    or not.
    let to = if out > 0 { f.level[1] } else { f.level[0] };
    let overfall = to < f.sill;
    if p.critical_cap && (overfall || (!advect && out.abs() / a <= fast)) {
        let vc = (gh_q32_ref(a / w, p, k) as u128).isqrt() as i128;
        let cap = a * vc;
        out = out.clamp(-cap, cap);
    }
    // 9. Courant cap at the most substeps.
    if f.substeps >= super::super::solve::MAX_SUBSTEPS {
        let cap = a * p.cfl_per_mille as i128 * cv * Q / 1000;
        out = out.clamp(-cap, cap);
    }
    out.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// A small deterministic generator (xorshift).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// In `lo..=hi`.
    fn int(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo) as u64 + 1)) as i64
    }
    /// Mostly small, sometimes large (inside what the law's `i128`
    /// products hold: the solver's fluxes stay far under these).
    fn wide(&mut self, small: i64) -> i64 {
        match self.next() % 16 {
            0 => 0,
            1 => self.int(-(1 << 18), 1 << 18),
            _ => self.int(-small, small),
        }
    }
}

const FU: i64 = crate::water::FILL as i64;

fn random_face(r: &mut Rng) -> Face {
    let lo = r.int(-8 * FU, 200 * FU);
    let level = [lo, lo + r.int(-4 * FU, 4 * FU)];
    let width = r.int(0, 16) as u32;
    let area = match r.next() % 8 {
        0 => r.int(-4, 0),
        1 => width as i64 * r.int(1 << 16, 1 << 17),
        _ => width as i64 * r.int(16, 64 * FU),
    };
    let w = |r: &mut Rng| r.int(0, 16) as u32;
    let widths = [w(r), width, w(r), w(r), w(r)];
    let mut areas = [0; 5];
    for (a, &wd) in areas.iter_mut().zip(&widths) {
        *a = if r.next().is_multiple_of(8) {
            0
        } else {
            wd as i64 * r.int(16, 64 * FU)
        };
    }
    let mut flux = [0; 5];
    for q in &mut flux {
        *q = r.wide(20_000);
    }
    Face {
        level,
        area,
        width,
        sill: r.int(-8 * FU, 200 * FU),
        surface: [r.int(0, 64), r.int(0, 64)],
        flux,
        carry: r.int(-(1 << 16) + 1, (1 << 16) - 1),
        widths,
        areas,
        across: r.wide(1 << 20),
        substeps: r.int(0, 16) as u32,
        gravity_cut: r.int(-1000, (1 << 16) + 1000),
    }
}

fn params(r: &mut Rng) -> FluidParams {
    let mut p = FluidParams::default();
    if r.next().is_multiple_of(4) {
        p.advect_conservative = false;
    }
    if r.next().is_multiple_of(4) {
        p.equalise_per_mille = r.int(1, 1000) as u32;
    }
    if r.next().is_multiple_of(8) {
        p.critical_cap = false;
    }
    if r.next().is_multiple_of(4) {
        p.cell_voxels = [1, 2, 4, 8, 16, 32][r.int(0, 5) as usize];
    }
    if r.next().is_multiple_of(4) {
        p.steps_per_second = [15, 20, 30, 60][r.int(0, 3) as usize];
    }
    p
}

#[test]
fn the_fast_roots_are_the_reference_roots() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..200_000u64 {
        let x = match i % 4 {
            0 => (r.next() >> (r.next() % 64)) as u128,
            1 => ((r.next() as u128) << 64 | r.next() as u128) >> (r.next() % 128),
            2 => i as u128,
            _ => (1u128 << (i % 128)).wrapping_sub(i as u128 % 3),
        };
        assert_eq!(icbrt(x), icbrt_ref(x), "cube root of {x}");
        assert_eq!(isqrt_u128(x), x.isqrt(), "square root of {x}");
    }
    for x in [
        0,
        1,
        u64::MAX as u128,
        u64::MAX as u128 + 1,
        u128::MAX,
        u128::MAX - 1,
    ] {
        assert_eq!(icbrt(x), icbrt_ref(x), "cube root of {x}");
        assert_eq!(isqrt_u128(x), x.isqrt(), "square root of {x}");
    }
}

#[test]
fn the_law_is_its_reference_on_random_faces() {
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    let mut moved = 0;
    for _ in 0..400_000 {
        let p = params(&mut r);
        let f = random_face(&mut r);
        let (a, b) = (WaterLaw.flux(&f, &p), flux_ref(&f, &p));
        assert_eq!(a, b, "{f:?} {p:?}");
        moved += (a != 0) as u32;
    }
    assert!(moved > 100_000, "the faces mostly move water: {moved}");
}

/// A face one voxel deep under a head of 16 m with a fast flux already
/// on it (a closed span at the foot of a tall column, which could
/// otherwise pump up into vertical spikes over its own height) moves at
/// most the CFL fraction of a cell a substep, at any substep count.
#[test]
fn a_face_never_runs_past_the_courant_number() {
    let p = FluidParams::default();
    for k in [16] {
        for flux in [0, 40 * FU, -40 * FU, 4000 * FU] {
            let f = Face {
                level: [200 * FU, 456 * FU],
                area: 2 * FU,
                width: 2,
                sill: 0,
                surface: [16, 16],
                flux: [flux; 5],
                carry: 0,
                widths: [2; 5],
                areas: [2 * FU; 5],
                across: 0,
                gravity_cut: 0,
                substeps: k,
            };
            let q = WaterLaw.flux(&f, &p) as i128;
            let cap = 2 * FU as i128 * p.cfl_per_mille as i128 * p.cell_voxels as i128 * Q / 1000;
            assert!(q.abs() <= cap, "k {k} flux {flux}: {q} over {cap}");
        }
    }
}

/// `orifice_flow` as written first, all in `u128`.
fn orifice_flow_ref(head: i64, steps_per_s: u32) -> i64 {
    if head <= 0 {
        return 0;
    }
    let h_um = head as u128 * 1_000_000 / (crate::water::FILL as u128 * 16);
    let v_um = (2 * 9_810_000u128 * h_um).isqrt();
    let fill_per_s = 6 * 16 * v_um * crate::water::FILL as u128 / (10 * 1_000_000);
    (fill_per_s / steps_per_s.max(1) as u128) as i64
}

#[test]
fn the_fast_orifice_is_the_reference_orifice() {
    use crate::water::core::body::orifice_flow;
    let mut r = Rng(0xD1B5_4A32_D192_ED03);
    for i in 0..300_000i64 {
        let head = match i % 3 {
            0 => r.int(-FU, 256 * FU),
            1 => r.int((1 << 30) - 4096, (1 << 30) + 4096),
            _ => (r.next() >> (r.next() % 64)) as i64,
        };
        let s = r.int(0, 960) as u32;
        assert_eq!(
            orifice_flow(head, s),
            orifice_flow_ref(head, s),
            "{head} {s}"
        );
    }
}

/// Law evaluations a second, the fast law and the reference (`cargo test
/// --release -p lithium-sim law_timing -- --ignored --nocapture`).
#[test]
#[ignore]
fn law_timing() {
    let mut r = Rng(7);
    let p = FluidParams::default();
    let faces: Vec<Face> = (0..100_000)
        .map(|_| {
            let mut f = random_face(&mut r);
            // The realistic part: small fluxes, a positive area.
            f.flux = f.flux.map(|q| q % 20_000);
            f.width = f.width.max(1);
            f.area = f.width as i64 * r.int(16, 64 * FU);
            f.substeps = f.substeps.max(1);
            f
        })
        .collect();
    for (name, law) in [
        (
            "fast",
            &(|f: &Face| WaterLaw.flux(f, &p)) as &dyn Fn(&Face) -> i64,
        ),
        ("reference", &|f: &Face| flux_ref(f, &p)),
    ] {
        let t = std::time::Instant::now();
        let mut s = 0i64;
        for _ in 0..10 {
            for f in &faces {
                s = s.wrapping_add(law(std::hint::black_box(f)));
            }
        }
        let ns = t.elapsed().as_nanos() as f64 / 1e6;
        eprintln!("{name}: {ns:.1} ns a face (sum {s})");
    }
}
