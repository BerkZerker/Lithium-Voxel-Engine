//! The wave cap (water-math §23): the gravity term of the faces around a
//! span whose wave stiffness passes the step's stability bound is cut down
//! to it, once a water step.
//!
//! The local-inertial step is explicit: per substep a face's flux takes `κ (η_a -
//! η_b)`, `κ = g A Δt² / Δx`, and a span's level moves by its net flux over its
//! surface `S`. With q-centring (θ) the grid-scale mode (a checkerboard) is
//! damped only while `λ Δt² ≤ 4 θ`, `λ` its stiffness; past it the mode grows
//! every substep, and at it the mode neither grows nor decays. It decays at the
//! full rate `√d` a substep (`d = 2θ - 1`) only under `(1 + √d)²` (3.15 at θ =
//! 0.8, against 3.2), so that is the cap's bound. On a regular grid `λ Δt² = 8
//! C²` (`C` the Courant number), so the bound is `C ≤ √(θ/2)` (0.63 at θ = 0.8),
//! under the CFL rule's 0.7: deep, frictionless water at the top of its substep
//! band never came to rest, and a cell cut by a wall off the cell grid (a
//! one-voxel strip, a corner) is stiffer still. Per span the stiffness is bounded
//! by the symmetric Gershgorin row `λ_i = Σ_f κ_f (1/S_i + 1/√(S_i S_j))` (a
//! body's side: `S_j` unbounded); a face keeps `min(1, L/λ_a, L/λ_b)` of its
//! gravity, `L` the cap's share of `(1 + √d)²`, so every span's row stays under
//! `L` and the step damps every mode at the full rate. Below the bound nothing
//! changes.

use rayon::prelude::*;

use super::classes::Classes;
use super::faces::area_peek;
use super::law::{div, isqrt_u128, stiffness};
use super::layout::{Flat, Kind};
use super::solve::Work;
use crate::water::core::fluid::FluidParams;

const Q: i64 = 1 << 16;

/// Each link's gravity cut for this water step (`Work::cut`, Q16), from
/// the levels and surfaces at its start and the classes' substeps per
/// link.
pub(crate) fn plan(f: &Flat, w: &mut Work, p: &FluidParams, cl: &Classes) {
    let nl = f.links.len();
    if p.wave_cap_per_mille == 0 {
        w.cut[..nl].fill(0);
        return;
    }
    let n = f.spans();
    let Work {
        level,
        surf,
        kap,
        stiff,
        cut,
        layer,
        ..
    } = w;
    let (level, surf, layer) = (&*level, &*surf, &*layer);
    // Per link: κ, Q16 (0 for a link not running or not a face).
    kap[..nl].par_iter_mut().enumerate().for_each(|(i, x)| {
        let l = &f.links[i];
        let k = cl.link[i];
        *x = if k == 0 || l.neck || !matches!(l.kind, Kind::X | Kind::Z | Kind::Side) {
            0
        } else {
            // Through the area pass's hint (kept across forms): the
            // face's table, its own allocation, read only when the level
            // left the hint's layer.
            let (a, _) = area_peek(
                l.y_lo,
                &l.faces,
                level[l.a as usize].max(level[l.b as usize]),
                &layer[i],
            );
            stiffness(a, p, k)
        };
    });
    let kap = &*kap;
    let s_of = |i: usize| surf[i].max(1) as i128;
    // Per span: what it may keep, Q16 (the cap's bound over its row). The
    // checkerboard's centring factor `d = 2θ - 1` (per mille) damps it at
    // the full rate `√d` a substep while its stiffness stays under `(1 +
    // √d)²` (`4θ` is where the mode no longer decays at all).
    let d = (2 * p.theta_per_mille.min(1000) as i128 - 1000).max(0);
    let sd = ((d * 1000) as u128).isqrt() as i128;
    let bound =
        (1000 + sd) * (1000 + sd) * p.wave_cap_per_mille as i128 * Q as i128 / 1_000_000_000;
    stiff[..n].par_iter_mut().enumerate().for_each(|(i, x)| {
        let si = s_of(i);
        let row: i128 = f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
            .iter()
            .map(|&e| {
                let j = (e >> 1) as usize;
                let l = &f.links[j];
                let other = (if e & 1 == 1 { l.a } else { l.b }) as usize;
                let k = kap[j] as i128;
                if k == 0 {
                    return 0;
                }
                let off = if other < n {
                    div(k, isqrt_u128((si * s_of(other)) as u128).max(1) as i128)
                } else {
                    0
                };
                div(k, si) + off
            })
            .sum();
        *x = if row > bound {
            (bound * Q as i128 / row) as i64
        } else {
            Q
        };
    });
    let stiff = &*stiff;
    cut[..nl].par_iter_mut().enumerate().for_each(|(i, c)| {
        let l = &f.links[i];
        let keep = |x: u32| {
            if (x as usize) < n {
                stiff[x as usize]
            } else {
                Q
            }
        };
        *c = if kap[i] == 0 {
            0
        } else {
            Q - keep(l.a).min(keep(l.b))
        };
    });
}
