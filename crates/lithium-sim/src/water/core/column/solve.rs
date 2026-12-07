//! One water step of the columns on the flat form (water-math
//! §23): the CFL substep count by an integer rule, then per substep the
//! levels, the face fluxes from the old state (the flux law), the
//! three-pass outflow limiter (fluxes; each donor's scale so it never gives
//! more than it holds, and each closed span's so it never takes more than
//! its room; the scaled fluxes as integer transfers), and the in-cell
//! settle (water over a full span's top goes to the span above it, water
//! over a span's children falls into them, water over a body joins it).
//! Jacobi throughout: every parallel pass reads the last pass's arrays and
//! writes only its own entry, so the result is the same on any number of
//! threads.

use rayon::prelude::*;

#[cfg(test)]
use super::classes::count_for;
use super::classes::{CHUNK, Classes};
use super::geom::NONE;
use super::law::seam_wave;
#[cfg(test)]
use super::law::wave_speed;
use super::layout::{Flat, Kind};
use super::rest;
use crate::water::FILL;
use crate::water::core::body::orifice_flow;
#[cfg(test)]
use crate::water::core::fluid::FluidParams;
use crate::water::core::fluid::{Face, Fluid};

const F: i64 = FILL as i64;
const Q: i64 = 1 << 16;
pub(crate) use super::openings::{PRESS_HOPS, head, hole_top, sheet_held_at_lip};
/// Substeps a water step takes at most.
use super::openings::{falls_over, held, orifice, submerged};
pub(crate) use super::step_end::{after_step, rescale_classes, seam, to_step};
pub(crate) use super::work::{BodyLevel, BodyRoom, Work};

pub(crate) const MAX_SUBSTEPS: u32 = 16;

/// The substep count for the next water step: the shallow-water CFL
/// `Δt ≤ α Δx / c`, `c` the largest characteristic speed: per face
/// `|u| + √(g h)` (u its flux over the open area it ran through at the
/// last substep, h that area's depth; a face down only `|u|`), and per
/// wet span `√(g h)` (still or new water); an integer rule (rounded up,
/// at most [`MAX_SUBSTEPS`]). Only fast water pays for more substeps.
/// The step takes it from the cached needs (`Classes::needs`); tests
/// check those against this.
#[cfg(test)]
pub(crate) fn substeps(f: &Flat, w: &Work, p: &FluidParams) -> u32 {
    let n = f.spans();
    let wave = (0..n)
        .into_par_iter()
        .filter(|&i| w.vol[i] > 0)
        .map(|i| count_for(wave_speed(w.level[i] - f.geo[i].floor as i64 * F, p, 1), p))
        .max()
        .unwrap_or(1);
    let k = w.substeps.max(1) as i64;
    let face = (0..f.links.len())
        .into_par_iter()
        .filter(|&l| w.area[l].0 > 0 && w.area[l].1 > 0)
        .map(|l| {
            let (a, wd) = w.area[l];
            let u = w.flux[l].abs() * k * Q / a;
            count_for(
                match f.links[l].kind {
                    Kind::Down => u,
                    _ => u + wave_speed(a / wd as i64, p, 1),
                },
                p,
            )
        })
        .max()
        .unwrap_or(1);
    wave.max(face).max(1)
}

/// Levels and wet surfaces of every node from the volumes.
pub(crate) fn levels(f: &Flat, w: &mut Work, body_level: BodyLevel<'_>) {
    levels_of(f, w, body_level, &|_| true, &|_| false);
}

/// [`levels`] for the spans `on` picks (the others keep theirs; a run of
/// [`CHUNK`] spans `idle` marks holds none of them) and every body node.
fn levels_of(
    f: &Flat,
    w: &mut Work,
    body_level: BodyLevel<'_>,
    on: &(dyn Fn(usize) -> bool + Sync),
    idle: &(dyn Fn(usize) -> bool + Sync),
) {
    let n = f.spans();
    let Work {
        vol,
        level,
        surf,
        raw_levels,
        ..
    } = w;
    let vol = &*vol;
    // A full child stands at its parent's level, top down in each cell
    // (every child is in a stack of two spans or more): a stack inside a
    // run of CHUNK spans in that run's task, after its levels (the stacks
    // had a pass of their own, 1.4 ms of a tick's substeps on one thread
    // before that); the few across two runs after them.
    debug_assert!(
        f.children.iter().all(|&c| f
            .stacks
            .binary_search_by(|s| if s.1 <= c {
                std::cmp::Ordering::Less
            } else if s.0 > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            })
            .is_ok_and(|j| f.stacks[j].1 - f.stacks[j].0 >= 2)),
        "a child outside the stacks"
    );
    let children = |l: &mut [i64], s: &mut [i64], base: usize, first: usize, end: usize| {
        for c in (first..end).rev() {
            let p = f.parent[c];
            if p != NONE && on(c) && vol[c] >= f.geo[c].capacity() && vol[p as usize] > 0 {
                let p = p as usize;
                (l[c - base], s[c - base]) = (l[p - base], s[p - base]);
            }
        }
    };
    let crosses = |&(first, end): &(u32, u32)| {
        end - first >= 2 && first as usize / CHUNK != (end as usize - 1) / CHUNK
    };
    level[..n]
        .par_chunks_mut(CHUNK)
        .zip(surf[..n].par_chunks_mut(CHUNK))
        .zip(raw_levels.par_chunks_mut(CHUNK))
        .enumerate()
        .for_each(|(c, ((lc, sc), cached))| {
            if idle(c) {
                return;
            }
            for (j, (l, s)) in lc.iter_mut().zip(sc.iter_mut()).enumerate() {
                let i = c * CHUNK + j;
                if !on(i) {
                    continue;
                }
                (*l, *s) = cached[j].get(&f.geo[i], vol[i]);
            }
            let (lo, hi) = (c * CHUNK, c * CHUNK + lc.len());
            let at = f.stacks.partition_point(|st| (st.0 as usize) < lo);
            for &(first, end) in f.stacks[at..].iter().take_while(|st| st.1 as usize <= hi) {
                if end - first >= 2 {
                    children(lc, sc, lo, first as usize, end as usize);
                }
            }
        });
    for st in f.stacks.iter().filter(|st| crosses(st)) {
        children(
            &mut level[..n],
            &mut surf[..n],
            0,
            st.0 as usize,
            st.1 as usize,
        );
    }
    for j in 0..f.bodies.len() {
        level[n + j] = body_level(j, vol[n + j]);
        surf[n + j] = 0;
    }
    // A span on a body's partial top layer stands at its level.
    for i in f.supported_spans() {
        if idle(i / CHUNK) || !on(i) {
            continue;
        }
        let b = f.on_body[i] as usize;
        if in_top_layer(f.geo[i].floor, level[b]) {
            level[i] = level[i].max(level[b]);
        }
    }
}

/// Whether a body standing at `lb` has its partial top layer in layer
/// `floor`, a span's floor resting on it. The span's water under that level
/// is the body's top layer in the columns' room: it joins the body (as a
/// film kept there, it ran on for ever), and the span stands at the body's
/// level.
pub(super) fn in_top_layer(floor: i32, lb: i64) -> bool {
    lb > floor as i64 * F && lb < (floor as i64 + 1) * F
}

/// Substep `s` of the step's classes `cl` (see the module docs and
/// `classes.rs`): the faces whose class runs at `s` move water, each
/// with its own time step.
#[allow(clippy::too_many_arguments)] // the step's borrowed context
pub(crate) fn substep(
    f: &Flat,
    w: &mut Work,
    fluid: &Fluid,
    cl: &Classes,
    s: u32,
    body_level: BodyLevel<'_>,
    body_room: BodyRoom<'_>,
) {
    let p = &fluid.params;
    let n = f.spans();
    let thr = cl.threshold(s);
    let (kl, kn) = (&cl.link, &cl.node);
    let on_l = |i: usize| kl[i] >= thr;
    let on_n = |i: usize| kn[i] >= thr;
    // Runs of entries none of which runs at this substep (the passes
    // skip them whole; a pass writing every entry writes its idle value).
    let idle_l = |c: usize| cl.links_idle(c, thr);
    let idle_n = |c: usize| cl.nodes_idle(c, thr);
    // An idle run of links whose new fluxes may not be 0 yet: the step's
    // first substep, or one after a substep the run ran at (an idle run
    // keeps its zeros from then on).
    let prev = s.checked_sub(1).map(|r| cl.threshold(r));
    let stale_l = |c: usize| prev.is_none_or(|t| !cl.links_idle(c, t));
    levels_of(f, w, body_level, &on_n, &idle_n);
    let Work {
        vol,
        level,
        surf,
        flux,
        area,
        newf,
        carry,
        newc,
        scaled,
        agg,
        io,
        falls,
        fallen,
        cut,
        thin,
        rest,
        layer,
        ..
    } = w;
    // A side face passes nothing out of a span at rest.
    let rest_r = &*rest;
    let resting = |i: usize, q: i64| {
        let l = &f.links[i];
        let from = if q > 0 { l.a } else { l.b } as usize;
        if q != 0 && matches!(l.kind, Kind::X | Kind::Z) && rest_r[from] {
            0
        } else {
            q
        }
    };
    // Open area and width of every face under its upper level.
    area.par_chunks_mut(CHUNK)
        .zip(layer.par_chunks_mut(CHUNK))
        .enumerate()
        .for_each(|(ch, (ac, hc))| {
            if idle_l(ch) {
                return;
            }
            for (j, (a, h)) in ac.iter_mut().zip(hc.iter_mut()).enumerate() {
                let i = ch * CHUNK + j;
                if !on_l(i) {
                    continue;
                }
                let l = &f.links[i];
                *a = match l.kind {
                    Kind::Down => {
                        let c = super::faces::open_hinted(&l.faces, h);
                        (c as i64 * F, c)
                    }
                    _ => super::faces::area_hinted(
                        l.y_lo,
                        &l.faces,
                        level[l.a as usize].max(level[l.b as usize]),
                        h,
                    ),
                };
            }
        });
    // Each span's faces per side.
    each(agg, &idle_n, |i, g| {
        if !on_n(i) {
            return;
        }
        *g = [(0, 0, 0); 4];
        for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
            let (l, high) = ((e >> 1) as usize, e & 1 == 1);
            let side = match f.links[l].kind {
                _ if f.links[l].neck => continue,
                Kind::X => !high as usize,
                Kind::Z => 2 + !high as usize,
                _ => continue,
            };
            // Discharge per step (each face's flux is per its own
            // substep): the law divides by its own count.
            g[side].0 += flux[l] * kl[l] as i64;
            g[side].1 += area[l].1;
            g[side].2 += area[l].0;
        }
    });
    // New fluxes from the old state.
    // The law's fluxes are Q16: the whole fill units transfer, the rest
    // is the face's carry (a thin sheet's slow flow builds up instead of
    // truncating to nothing every substep).
    let (flux_r, carry_r, area_r, agg_r) = (&*flux, &*carry, &*area, &*agg);
    let (level_r, surf_r, cut_r) = (&*level, &*surf, &*cut);
    let law = |i: usize| -> i64 {
        let k = kl[i];
        let l = &f.links[i];
        let (a, b) = (l.a as usize, l.b as usize);
        let (ar, wd) = area_r[i];
        match l.kind {
            Kind::X | Kind::Z if l.neck => {
                // A covered neck inside a cell runs as an orifice under the
                // head between its sides (a free jet where the far side
                // stands under a row), at most half the transfer that
                // levels them (its sides are not a cell apart: the face
                // law's inertia does not apply).
                let t = &l.faces[..];
                let (d, r, sign) = if level_r[a] >= level_r[b] {
                    (a, b, 1)
                } else {
                    (b, a, -1)
                };
                let (hi, lo) = (head(f, level_r, d, r, PRESS_HOPS), level_r[r]);
                if hi < l.sill as i64 * F {
                    return 0;
                }
                let (sd, sr) = (surf_r[d].max(1) as i128, surf_r[r].max(1) as i128);
                let level = ((hi - lo).max(0) as i128 * sd * sr / (2 * (sd + sr))) as i64;
                sign * submerged(l.y_lo, t, hi, lo, p, k).min(level) * Q
            }
            Kind::X | Kind::Z => {
                // A jet: a hole under head over a drop (the donor over the
                // opening's top, the far side under its sill) runs by the
                // orifice law, as a body's (a woken tank). A closed span
                // feeding the hole (a tunnel through a wall a cell thick)
                // drives it with the head pressing into it.
                let t = &l.faces[..];
                let sill = l.sill as i64 * F;
                let (d, r, sign) = if level_r[a] >= level_r[b] {
                    (a, b, 1)
                } else {
                    (b, a, -1)
                };
                // The last film over a lip stays (surface tension, as a
                // body keeps it over an outlet's sill, below): water less
                // than a film over the sill of a drop that has slowed
                // under the rest speed (a running brink pours on) does not
                // run off it. Without this cutoff, outflow decays with
                // head indefinitely so terraced pools spilling into each
                // other would drain over every lip for minutes.
                if level_r[r] < sill
                    && level_r[d] - sill < p.film.max(0) as i64
                    && !rest::fast(flux_r[i], ar, k, p)
                {
                    return 0;
                }
                if level_r[r] < sill
                    && let Some(top) = hole_top(f, l, t)
                {
                    let ld = head(f, level_r, d, r, PRESS_HOPS);
                    if ld > top {
                        return sign * orifice(l.y_lo, t, ld, p, k) * Q;
                    }
                }
                let (back, ahead, across) = if l.kind == Kind::X {
                    (
                        agg_r[a][0],
                        agg_r[b][1],
                        [agg_r[a][2], agg_r[a][3], agg_r[b][2], agg_r[b][3]],
                    )
                } else {
                    (
                        agg_r[a][2],
                        agg_r[b][3],
                        [agg_r[a][0], agg_r[a][1], agg_r[b][0], agg_r[b][1]],
                    )
                };
                let (sf, sw) = across
                    .iter()
                    .fold((0i64, 0u32), |(s, x), (q, y, _)| (s + q, x + y));
                let sf = sf / k as i64;
                let (back, ahead) = (
                    (back.0 / k as i64, back.1, back.2),
                    (ahead.0 / k as i64, ahead.1, ahead.2),
                );
                let beside = l.beside.map(|j| {
                    if j == NONE {
                        (0, 0, 0)
                    } else {
                        let (a, w) = area_r[j as usize];
                        (flux_r[j as usize] * kl[j as usize] as i64 / k as i64, w, a)
                    }
                });
                let face = Face {
                    level: [level_r[a], level_r[b]],
                    area: ar,
                    width: wd,
                    sill: l.sill as i64 * F,
                    surface: [surf_r[a], surf_r[b]],
                    flux: [back.0, flux_r[i], ahead.0, beside[0].0, beside[1].0],
                    carry: carry_r[i],
                    widths: [back.1, wd, ahead.1, beside[0].1, beside[1].1],
                    areas: [back.2, ar, ahead.2, beside[0].2, beside[1].2],
                    across: if sw == 0 { 0 } else { sf * Q / sw as i64 },
                    substeps: k,
                    gravity_cut: cut_r[i],
                };
                held(fluid.law.flux(&face, p), [level_r[a], level_r[b]], sill)
            }
            Kind::Side => {
                // A span resting on this body's own water stands at its
                // level (what rises over it joins the body): the face
                // between them is one water, so it carries no momentum,
                // only water running down to the lower side. Its flux
                // coasting at a level difference of nothing ran a body
                // round through its span and back for ever.
                if f.on_body[b] == l.a && level_r[a].abs_diff(level_r[b]) <= p.dead_band as u64 {
                    return 0;
                }
                // A body keeps the last film over an outlet's sill
                // (surface tension: water that thin does not run off).
                let sill = l.sill as i64 * F;
                let keep = p.film.max(0) as i64;
                if level_r[a] > level_r[b] && level_r[a] - sill < keep {
                    return 0;
                }
                // A jet: the body over the opening's top and the far side
                // under its sill run by the orifice law, row
                // by row under its head.
                let top = (l.y_lo + l.len as i32) as i64 * F;
                let t = &l.faces[..];
                if level_r[a] > top && level_r[b] < sill {
                    return orifice(l.y_lo, t, level_r[a], p, k) * Q;
                }
                // An opening under pressure (the higher side over its top:
                // a flooded passage's mouth) runs at most as a submerged
                // orifice under the head to the far side, `√(2 g Δh)`: the
                // face law's local inertia across one cell would run it at
                // tens of m/s.
                let (hi, lo) = (level_r[a].max(level_r[b]), level_r[a].min(level_r[b]));
                let cap = if hi > top {
                    submerged(l.y_lo, t, hi, lo, p, k) * Q
                } else {
                    i64::MAX
                };
                // The body cannot show a wave (it holds one level), so the
                // face law against it reflected every wave reaching the
                // seam. A small wave (under a quarter of the span's depth)
                // leaves through an outgoing-wave (Sommerfeld) face
                // instead, `Q = c (η_body − η_span) w`, `c = √(g h)`, `h`
                // the span's depth.
                let h = level_r[b] - f.geo[b].floor as i64 * F;
                let d = level_r[a] - level_r[b];
                if level_r[a] > sill && h > 0 && d.abs() * 4 < h {
                    // At most the water between the span's level and the
                    // body's in a substep: the explicit face over a narrow
                    // span (a row of sub-columns at a wall) overshot the
                    // body's level and rang, growing until it emptied the
                    // span.
                    let room = (f.geo[b].volume_at(level_r[a]) - f.geo[b].volume_at(level_r[b]))
                        .abs() as i128
                        * Q as i128;
                    let q = seam_wave(d, h, wd, room, p, k);
                    return held(q, [level_r[a], level_r[b]], sill).clamp(-cap, cap);
                }
                let face = Face {
                    level: [level_r[a], level_r[b]],
                    area: ar,
                    width: wd,
                    sill: l.sill as i64 * F,
                    surface: [0, surf_r[b]],
                    flux: [flux_r[i], flux_r[i], flux_r[i], 0, 0],
                    carry: carry_r[i],
                    widths: [wd, wd, wd, 0, 0],
                    areas: [ar, ar, ar, 0, 0],
                    across: 0,
                    substeps: k,
                    gravity_cut: cut_r[i],
                };
                held(fluid.law.flux(&face, p), [level_r[a], level_r[b]], sill).clamp(-cap, cap)
            }
            Kind::Down => {
                let head = level_r[a] - l.y_lo as i64 * F;
                let per = p.steps_per_second.max(1) * k.max(1);
                orifice_flow(head, per) * wd as i64 * Q
            }
        }
    };
    newf.par_chunks_mut(CHUNK)
        .zip(newc.par_chunks_mut(CHUNK))
        .enumerate()
        .for_each(|(ch, (fc, cc))| {
            if idle_l(ch) {
                if stale_l(ch) {
                    fc.fill(0);
                    cc.fill(0);
                }
                return;
            }
            for (j, (out, c)) in fc.iter_mut().zip(cc.iter_mut()).enumerate() {
                let i = ch * CHUNK + j;
                let l = &f.links[i];
                let q = if !on_l(i) {
                    0
                } else if matches!(l.kind, Kind::X | Kind::Z)
                    && rest_r[l.a as usize]
                    && rest_r[l.b as usize]
                {
                    // Either donor is depth-rested. The result is zero
                    // whichever direction the expensive law would pick;
                    // area and neighbor samples above still participate.
                    #[cfg(test)]
                    assert_eq!(resting(i, law(i)), 0, "rested face shortcut");
                    0
                } else {
                    resting(i, law(i))
                };
                *out = q / Q;
                *c = q - *out * Q;
            }
        });
    // Limiter, pass 2: each node's outflow and inflow.
    let newf_r = &*newf;
    each(io, &idle_n, |i, x| {
        if !on_n(i) {
            return;
        }
        let (mut out, mut inn) = (0i64, 0i64);
        for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
            let q = newf_r[(e >> 1) as usize];
            let q = if e & 1 == 1 { -q } else { q };
            if q > 0 {
                out += q;
            } else {
                inn -= q;
            }
        }
        *x = (out, inn);
    });
    // Pass 3a: every face scaled by its donor and a bounded receiver; pass
    // 3c: the transfers that fall (a lip): the receiver gets them through a
    // fall stream after the fall time, not now. A settling sheet (quiet
    // test: no deeper than the settle depth, nothing outside feeding
    // it, still at the step before) does not pour off a lip: it gathers
    // into voxels on the ledge top (poured hop by hop down the flood's
    // terraces, its streams ran for 10 s). A fed one (a stream landing in
    // it) still pours. Then the falls' water and the faces' new flux: a
    // face the limiter cut keeps no carry; a face not running keeps its
    // flux and carry. Each reads only its own link's entries and the nodes'
    // `io`, `vol`, `level` and `thin` (which pass 3b below writes after),
    // so they run as one pass.
    let (vol_r, io_r) = (&*vol, &*io);
    let level_r = &*level;
    let min_drop = p.fall_min_drop as i64;
    let thin_r = &*thin;
    let newc_r = &*newc;
    scaled
        .par_chunks_mut(CHUNK)
        .zip(falls.par_chunks_mut(CHUNK))
        .zip(fallen.par_chunks_mut(CHUNK))
        .zip(flux.par_chunks_mut(CHUNK).zip(carry.par_chunks_mut(CHUNK)))
        .enumerate()
        .for_each(|(ch, (((sc, xc), dc), (fc, cc)))| {
            if idle_l(ch) {
                // Every flux of the run is 0: nothing falls.
                if stale_l(ch) {
                    sc.fill(0);
                    xc.fill(false);
                }
                return;
            }
            for (j, (((s, x), dn), (fl, c))) in sc
                .iter_mut()
                .zip(xc.iter_mut())
                .zip(dc.iter_mut())
                .zip(fc.iter_mut().zip(cc.iter_mut()))
                .enumerate()
            {
                let i = ch * CHUNK + j;
                let q = newf_r[i];
                let l = &f.links[i];
                *s = if q == 0 {
                    0
                } else {
                    let (d, r) = if q > 0 { (l.a, l.b) } else { (l.b, l.a) };
                    let (d, r) = (d as usize, r as usize);
                    let m = q.abs() as i128;
                    let (out, have) = (io_r[d].0 as i128, vol_r[d].max(0) as i128);
                    let mut m1 = if out > have { m * have / out } else { m };
                    if r < n && f.bounded[r] {
                        let room = (f.geo[r].capacity() - vol_r[r]).max(0) as i128;
                        let inn = io_r[r].1 as i128;
                        if inn > room {
                            m1 = m1.min(m * room / inn);
                        }
                    }
                    q.signum() * m1 as i64
                };
                *x = falls_over(l, *s, level_r, min_drop);
                let d = if *s > 0 { l.a } else { l.b } as usize;
                if *x
                    && matches!(l.kind, Kind::X | Kind::Z)
                    && d < n
                    && f.geo[d].open_above
                    && thin_r.get(d).is_some_and(|&t| t)
                {
                    *x = false;
                    *s = 0;
                }
                if *x {
                    *dn += *s;
                }
                if on_l(i) {
                    *fl = *s;
                    *c = if *s == q { newc_r[i] } else { 0 };
                }
            }
        });
    let scaled_r = &*scaled;
    // Pass 3b: the transfers, gathered per node.
    let falls_r = &*falls;
    each(vol, &idle_n, |i, v| {
        if !on_n(i) {
            return;
        }
        for &e in &f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize] {
            let l = (e >> 1) as usize;
            let q = scaled_r[l];
            let gain = if e & 1 == 1 { q } else { -q };
            if gain > 0 && falls_r[l] {
                continue;
            }
            *v += gain;
        }
    });
    super::settle::settle(f, w, body_level, body_room, min_drop, &cl.stack, thr);
}

/// `f(i, x)` for every entry `x` of `v` (index `i`) outside the runs of
/// [`CHUNK`] entries `idle` marks, in parallel.
fn each<T: Send>(
    v: &mut [T],
    idle: &(dyn Fn(usize) -> bool + Sync),
    f: impl Fn(usize, &mut T) + Sync,
) {
    v.par_chunks_mut(CHUNK).enumerate().for_each(|(c, ch)| {
        if idle(c) {
            return;
        }
        for (j, x) in ch.iter_mut().enumerate() {
            f(c * CHUNK + j, x);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water::core::column::geom::SpanGeom;

    #[test]
    fn cached_raw_levels_restore_before_changing_stack_support() {
        let mut lower = SpanGeom::coarse(0, std::sync::Arc::from([0, 16 * F]), 0);
        lower.parent = Some(1);
        let upper = SpanGeom::coarse(1, std::sync::Arc::from([0, 16 * F]), 16);
        let mut f = Flat::default();
        f.keys.extend([((0, 0), 0, 0), ((0, 0), 0, 1)]);
        f.geo.extend([lower, upper]);
        f.parent.extend([1, NONE]);
        f.on_body.extend([NONE; 2]);
        f.children.push(0);
        // A cell of two spans is a stack (as `layout::build` lists it).
        f.stacks.push((0, 2));
        let mut w = Work::default();
        w.size(&f);
        w.vol.copy_from_slice(&[16 * F, 8 * F]);
        let no_body = |_: usize, _: i64| unreachable!("no body nodes in this form");
        levels(&f, &mut w, &no_body);
        assert_eq!(w.level, [F + F / 2, F + F / 2]);
        // The lower span's unchanged volume hits the raw cache; its
        // final level must follow the upper span's new support instead.
        w.vol[1] = 4 * F;
        levels(&f, &mut w, &no_body);
        assert_eq!(w.level, [F + F / 4, F + F / 4]);
        // Draining the parent restores the lower span's own closed top
        // and its last wet layer's surface, rather than its cached FINAL
        // supported values.
        w.vol[1] = 0;
        levels(&f, &mut w, &no_body);
        assert_eq!(w.level, [F, F]);
        assert_eq!(w.surf, [16, 16]);
        // A same-sized layout can replace the geometry without changing
        // volume. Sizing the new form must invalidate the old answer.
        f.geo[0] = SpanGeom::coarse(-2, std::sync::Arc::from([0, 32 * F]), 0);
        w.size(&f);
        levels(&f, &mut w, &no_body);
        assert_eq!(w.level[0], -2 * F + F / 2);
        assert_eq!(w.surf[0], 32);
    }
}
