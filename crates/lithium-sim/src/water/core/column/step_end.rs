//! The end of a water step (water-math §24): the seam with the bodies, then
//! the settling sheets and the quiet clock.

use rayon::prelude::*;

use super::classes::Classes;
use super::layout::{Flat, Kind};
use super::solve::{BodyLevel, Work, levels};
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// Every face's flux, kept per substep of `from` substeps, as the same
/// discharge per substep of `to`: a flux is fill units a substep, so a step
/// that changes the substep count rescales the momentum (flux and carry,
/// Q16) by `from / to`, truncated toward zero (mirror-symmetric). Without
/// it a count rising with the speed raised the speed with it: a pump that
/// kept a woken lake's seiche alive.
pub(crate) fn rescale(w: &mut Work, from: u32, to: u32) {
    if from == to {
        return;
    }
    let (a, b) = (from.max(1) as i128, to.max(1) as i128);
    w.flux
        .par_iter_mut()
        .zip(w.carry.par_iter_mut())
        .for_each(|(q, c)| {
            let m = (*q as i128 * (1 << 16) + *c as i128) * a / b;
            *q = (m / (1 << 16)) as i64;
            *c = (m - *q as i128 * (1 << 16)) as i64;
        });
}

/// Every face's flux, kept per substep of `from` (the last step's count),
/// as the same discharge per substep of its class this step (`m from / k`,
/// as [`rescale`]); with one class, [`rescale`] itself.
pub(crate) fn rescale_classes(w: &mut Work, from: u32, cl: &Classes) {
    if cl.uniform {
        rescale(w, from, cl.k);
        return;
    }
    let a = from.max(1) as i128;
    w.flux
        .par_iter_mut()
        .zip(w.carry.par_iter_mut())
        .zip(cl.link.par_iter())
        .for_each(|((q, c), &k)| scale(q, c, a, k.max(1) as i128));
}

/// Every face's flux back per substep of the step's count (after the
/// substeps; `m k / K`, truncated toward zero), so everything after the
/// step reads one unit.
pub(crate) fn to_step(w: &mut Work, cl: &Classes) {
    if cl.uniform {
        return;
    }
    let b = cl.k.max(1) as i128;
    w.flux
        .par_iter_mut()
        .zip(w.carry.par_iter_mut())
        .zip(cl.link.par_iter())
        .for_each(|((q, c), &k)| scale(q, c, k.max(1) as i128, b));
}

/// The Q16 momentum of flux `q` and carry `c` times `a / b`.
fn scale(q: &mut i64, c: &mut i64, a: i128, b: i128) {
    if a == b {
        return;
    }
    let m = (*q as i128 * (1 << 16) + *c as i128) * a / b;
    *q = (m / (1 << 16)) as i64;
    *c = (m - *q as i128 * (1 << 16)) as i64;
}

/// The seam: each span in contact with a body's water beside it (both its
/// level and the body's over the bottom of their face) moves
/// `seam_per_mille` of the way to the body's level, the fill exchanged with
/// the body, link by link in order (an absorbing border: a wave reaching a
/// body ends there instead of reflecting).
pub(crate) fn seam(
    f: &Flat,
    w: &mut Work,
    p: &FluidParams,
    cl: &Classes,
    body_level: BodyLevel<'_>,
) {
    if p.seam_per_mille == 0 {
        return;
    }
    let n = f.spans();
    let r = p.seam_per_mille.min(1000) as i128;
    for l in f.links.iter().filter(|l| l.kind == Kind::Side) {
        let (b, s) = (l.a as usize, l.b as usize);
        if cl.is_frozen(s) {
            // A held span exchanges nothing.
            continue;
        }
        let sill = l.y_lo as i64 * F;
        let lb = body_level(b - n, w.vol[b]);
        let g = &f.geo[s];
        if lb <= sill || g.level_of(w.vol[s]) <= sill {
            continue;
        }
        let want = g.volume_at(lb).min(g.capacity());
        let t = ((want - w.vol[s]) as i128 * r / 1000) as i64;
        // The outlets' film rule holds here too: a body standing less
        // than a film over the face gives nothing (the seam fed the films
        // beside a drained terrace, which evaporated: the body drained
        // through its seam under the film the face law keeps).
        if t > 0 && lb - sill < p.film as i64 {
            continue;
        }
        let t = t.clamp(-w.vol[s], w.vol[b].max(0));
        w.vol[s] += t;
        w.vol[b] -= t;
        w.seamed[s] |= t > 0;
    }
}

/// After a water step: the levels, which spans a body feeds (carried a cell
/// a step), the settling sheets, and the quiet clock (water.md "Rest and
/// settling", water-math §24): a wet span is still at a step when its level
/// stayed within a film of where its still time began and its faces' law
/// gives nothing: it rests by the reach rule (`rest.rs`: its side faces
/// pass nothing out) or no face of it runs faster than the quiet speed
/// (`rest::moving`). The clock counts the still steps (0 when not still or
/// dry, and its anchor starts again at its level). No water leaves here
/// (films gather at the snap, they do not evaporate).
pub(crate) fn after_step(
    f: &Flat,
    w: &mut Work,
    p: &FluidParams,
    k: u32,
    cl: &Classes,
    body_level: BodyLevel<'_>,
) {
    levels(f, w, body_level);
    let n = f.spans();
    // Fed by a body: the seam gave it a body's water, or water ran in over
    // the last substep (not falling) from a body or from a span fed by one
    // at the step before (a body's sheet is known a cell a step out).
    {
        let Work {
            flux,
            falls,
            fed,
            fed_next,
            seamed,
            ..
        } = &mut *w;
        let (flux, falls, fed, seamed_r) = (&*flux, &*falls, &*fed, &*seamed);
        fed_next[..n].par_iter_mut().enumerate().for_each(|(i, x)| {
            *x = seamed_r[i]
                || f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                    .iter()
                    .any(|&e| {
                        let j = (e >> 1) as usize;
                        let l = &f.links[j];
                        let (q, other) = if e & 1 == 1 {
                            (-flux[j], l.a)
                        } else {
                            (flux[j], l.b)
                        };
                        q < 0 && !falls[j] && (other as usize >= n || fed[other as usize])
                    });
        });
        seamed[..n].fill(false);
        std::mem::swap(&mut w.fed, &mut w.fed_next);
    }
    // A sheet no deeper than the settle depth, fed by nothing outside it
    // (no stream landed in it, no parent dropped water into it, and every
    // span its faces took water from was still at the step before, a body's
    // water aside) does not pour off a lip (the solver's pass 3c) and the
    // snap does not join it across one (`sheet_held_at_lip`).
    let depth = p.settle_depth as i64;
    {
        let Work {
            vol,
            level,
            flux,
            falls,
            quiet,
            dropped,
            thin,
            hit,
            ..
        } = &mut *w;
        let (vol, level, flux, falls, quiet, dropped, hit_r) =
            (&*vol, &*level, &*flux, &*falls, &*quiet, &*dropped, &*hit);
        thin[..n].par_iter_mut().enumerate().for_each(|(i, x)| {
            let g = &f.geo[i];
            *x = depth > 0
                && vol[i] > 0
                && !f.is_parent[i]
                && !g.open_below
                && g.soak == 0
                && level[i] - g.floor as i64 * F <= depth
                && !hit_r[i]
                && dropped[i] <= 0
                && f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                    .iter()
                    .all(|&e| {
                        let j = (e >> 1) as usize;
                        let l = &f.links[j];
                        let (q, other) = if e & 1 == 1 {
                            (-flux[j], l.a as usize)
                        } else {
                            (flux[j], l.b as usize)
                        };
                        q >= 0 || falls[j] || other >= n || quiet[other] > 0
                    });
        });
    }
    let Work {
        vol,
        level,
        flux,
        area,
        rest,
        prev,
        quiet,
        hit,
        ..
    } = w;
    let (vol, level, flux, area, rest) = (&*vol, &*level, &*flux, &*area, &*rest);
    let band = p.film.max(0) as i64;
    quiet[..n]
        .par_iter_mut()
        .zip(prev.par_iter_mut())
        .enumerate()
        .for_each(|(i, (q, pv))| {
            if cl.is_frozen(i) {
                // A held span keeps its clock.
                return;
            }
            let l = level[i];
            let still = (l - *pv).abs() <= band
                && (rest[i]
                    || !f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                        .iter()
                        .any(|&e| {
                            let j = (e >> 1) as usize;
                            super::rest::moving(flux[j], area[j].0, k, p)
                        }));
            if vol[i] > 0 && still {
                *q = q.saturating_add(1);
            } else {
                *q = 0;
                *pv = l;
            }
        });
    hit[..n].fill(false);
}
