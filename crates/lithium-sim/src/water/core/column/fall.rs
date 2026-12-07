//! The columns' side of the fall streams (water-math §25): each water step,
//! the fill that fell across a lip (an overfall face, a body's outlet over
//! a drop, a body's floor opening, a parent span's water falling into a
//! lower child) pours into the stream of that lip, and the water the
//! streams land this step goes into the span holding the landing voxel (its
//! horizontal momentum on the face ahead) or the body it meets. All in
//! link, span and stream key order, so the threads change nothing.

use std::collections::BTreeMap;

use glam::IVec3;

use super::geom::NONE;
use super::job::BodyView;
use super::layout::{Flat, Kind};
use super::solve::{self, Work};
use super::tile::{TKey, Tile, cell_of, origin, sub_of, tile_of};
use crate::water::FILL;
use crate::water::core::fall::arc::{self, Hit, Q};
use crate::water::core::fall::impulse::{Splash, landing_speed};
use crate::water::core::fall::{LipKey, MAX_EXIT, Streams, lip_key};
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

/// One step's pour of one lip: its key, exit point and velocity (Q16),
/// width and fill.
pub(crate) type Pour = (LipKey, [i64; 3], [i64; 3], u32, i64);

/// The flat node of the span holding open voxel `v` (the coarse span
/// holding it in a block), if its tile is in the flat form.
pub(super) fn node_at(tiles: &BTreeMap<TKey, Tile>, flat: &Flat, v: IVec3) -> Option<usize> {
    let k = tile_of(v);
    let c = cell_of(v);
    let bit = sub_of(v);
    let i = tiles
        .get(&k)?
        .cells
        .get(c as usize)?
        .iter()
        .position(|s| s.has(bit, v.y))?;
    flat.node_of((k, c, i as u8))
}

/// The index of the `n`-th set bit of `m` (from bit 0).
fn nth_bit(m: u16, n: u32) -> Option<u32> {
    let mut rest = m;
    for _ in 0..n {
        rest &= rest.wrapping_sub(1);
    }
    (rest != 0).then(|| rest.trailing_zeros())
}

/// The voxel of Q16 point `p`.
fn vox(p: [i64; 3]) -> IVec3 {
    IVec3::new(
        p[0].div_euclid(Q) as i32,
        p[1].div_euclid(Q) as i32,
        p[2].div_euclid(Q) as i32,
    )
}

/// The free-jet speed `√(2 g h)` under head `h` (fill units; none under 0),
/// Q16 voxels a step: no water leaves an opening faster than its head
/// drives it.
fn torricelli(h: i64, g: i64) -> i64 {
    let h = h.max(0) as i128 * Q as i128 / F as i128;
    ((2 * g as i128 * h) as u128).isqrt() as i64
}

/// The critical speed `∛(g q)` of the discharge `d` (fill units a step)
/// over a brink `w` sub-columns wide, Q16 voxels a step, at most
/// `MAX_EXIT`: the speed water leaves a free overfall at.
fn critical(d: i64, w: u32, g: i64) -> i64 {
    let n = d.max(0) as i128 * g as i128 * Q as i128 * Q as i128 / (F as i128 * w.max(1) as i128);
    let (mut lo, mut hi) = (0i128, MAX_EXIT as i128);
    if hi * hi * hi <= n {
        return MAX_EXIT;
    }
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if mid * mid * mid <= n {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo as i64
}

/// The lips that poured this water step into `out` (cleared first),
/// their fallen fill taken from the work arrays; `g` is gravity (Q16
/// voxels per step², for a jet's speed).
pub(super) fn lips(flat: &Flat, work: &mut Work, g: i64, out: &mut Vec<Pour>) {
    out.clear();
    let n = flat.spans();
    for (l, fl) in flat.links.iter().enumerate() {
        let q = std::mem::take(&mut work.fallen[l]);
        if q == 0 {
            continue;
        }
        let (area, width) = work.area[l];
        let width = width.max(1);
        let area = area.max(width as i64 * F);
        // Exit speed: the step's flux over the open area (voxels a step).
        let mut u = ((q.abs() as i128 * Q as i128) / area as i128) as i64;
        let toward_b = q > 0;
        let sill_y = fl.sill as i64 * Q + Q / 2;
        let (from, vel, dir) = match fl.kind {
            Kind::X | Kind::Z => {
                // From the middle open voxel of the receiving span's row
                // along the face, at the sill (a coarse span's: its first
                // member open there on the face's side).
                let node = if toward_b { fl.b } else { fl.a } as usize;
                let dir = match (fl.kind == Kind::Z, toward_b) {
                    (false, true) => 0u8,
                    (false, false) => 1,
                    (true, true) => 2,
                    (true, false) => 3,
                };
                let side: u16 = [0x1111, 0x8888, 0x000F, 0xF000][dir as usize];
                let (pk, pg) = flat.parts(node);
                let row_of = |gm: &super::geom::SpanGeom| {
                    gm.masks
                        .get((fl.sill - gm.floor).max(0) as usize)
                        .copied()
                        .unwrap_or(0)
                };
                let m = pg
                    .iter()
                    .position(|g| row_of(g) & side != 0)
                    .or_else(|| pg.iter().position(|g| row_of(g) != 0))
                    .unwrap_or(0);
                let (x0, z0) = origin(pk[m].0, pk[m].1);
                let row = row_of(&pg[m]);
                // From the sub-rows open on both sides of the face (the
                // hole itself), not the receiver's whole row.
                let donor = if toward_b { fl.a } else { fl.b } as usize;
                let (_, dg) = flat.parts(donor);
                let drow = dg.iter().fold(0u16, |o, g| o | row_of(g));
                // A neck's sides share a cell: the receiver's voxels beside
                // the donor's inside it.
                let shared = match (fl.neck, dir) {
                    (false, 0) => (drow >> 3) & row & 0x1111,
                    (false, 1) => ((drow << 3) & row) & 0x8888,
                    (false, 2) => (drow >> 12) & row & 0x000F,
                    (false, _) => ((drow << 12) & row) & 0xF000,
                    (true, 0) => (drow << 1) & !0x1111 & row,
                    (true, 1) => (drow >> 1) & !0x8888 & row,
                    (true, 2) => (drow << 4) & row,
                    (true, _) => (drow >> 4) & row,
                };
                let beside = super::geom::grow(drow) & row;
                let shared = if shared == 0 && fl.neck {
                    beside
                } else {
                    shared
                };
                let m = if shared != 0 {
                    shared
                } else if row & side != 0 {
                    row & side
                } else {
                    row
                };
                let bit = nth_bit(m, m.count_ones() / 2).unwrap_or(0) as i32;
                let v = IVec3::new(x0 + (bit & 3), fl.sill, z0 + (bit >> 2));
                let c = [v.x as i64 * Q + Q / 2, sill_y, v.z as i64 * Q + Q / 2];
                // A jet through a hole under head (the donor over the
                // opening's top, or pressed full by the water feeding it: a
                // tunnel): the orifice speed √(2 g H) over the opening's
                // middle.
                let t = &fl.faces[..];
                let head = solve::head(flat, &work.level, donor, node, solve::PRESS_HOPS);
                if let Some(top) = solve::hole_top(flat, fl, t)
                    && head > top
                {
                    let mid = (fl.sill as i64 * F + top) / 2;
                    u = torricelli(head - mid, g);
                }
                u = u
                    .min(torricelli(head - fl.sill as i64 * F, g))
                    .min(MAX_EXIT);
                match dir {
                    0 => ([v.x as i64 * Q, c[1], c[2]], [u, 0, 0], 0),
                    1 => ([v.x as i64 * Q + Q - 1, c[1], c[2]], [-u, 0, 0], 1),
                    2 => ([c[0], c[1], v.z as i64 * Q], [0, 0, u], 2),
                    _ => ([c[0], c[1], v.z as i64 * Q + Q - 1], [0, 0, -u], 3),
                }
            }
            Kind::Side => {
                let body = fl.a as usize;
                let top = (fl.y_lo + fl.len as i32) as i64 * F;
                if toward_b && work.level[body] > top {
                    // A jet: the orifice speed √(2 g H) over the opening's
                    // middle.
                    let mid = fl.y_lo as i64 * F + fl.len as i64 * F / 2;
                    u = torricelli(work.level[body] - mid, g);
                }
                let from = if toward_b { body } else { fl.b as usize };
                u = u
                    .min(torricelli(work.level[from] - fl.sill as i64 * F, g))
                    .min(MAX_EXIT);
                let a = fl.at;
                let c = [
                    a.x as i64 * Q + Q / 2,
                    a.y as i64 * Q + Q / 2,
                    a.z as i64 * Q + Q / 2,
                ];
                let d = if toward_b { fl.dir } else { fl.dir ^ 1 };
                match d {
                    0 => ([a.x as i64 * Q, c[1], c[2]], [u, 0, 0], 0),
                    1 => ([a.x as i64 * Q + Q - 1, c[1], c[2]], [-u, 0, 0], 1),
                    2 => ([c[0], c[1], a.z as i64 * Q], [0, 0, u], 2),
                    3 => ([c[0], c[1], a.z as i64 * Q + Q - 1], [0, 0, -u], 3),
                    _ => (c, [0, -u, 0], 4),
                }
            }
            Kind::Down => {
                let a = fl.at;
                u = u
                    .min(torricelli(
                        work.level[fl.a as usize] - fl.y_lo as i64 * F,
                        g,
                    ))
                    .min(MAX_EXIT);
                (
                    [
                        a.x as i64 * Q + Q / 2,
                        a.y as i64 * Q + Q - 1,
                        a.z as i64 * Q + Q / 2,
                    ],
                    [0, -u, 0],
                    4,
                )
            }
        };
        out.push((lip_key(vox(from), dir), from, vel, width, q.abs()));
    }
    // Vertical streams: a parent's water falling into a child of its
    // cell, from the child's top (no drawn arc in the presentation).
    for j in 0..n {
        let d = std::mem::take(&mut work.dropped[j]);
        if d == 0 {
            continue;
        }
        // A coarse span has no parent: its last part stands for it.
        let (pk, pg) = flat.parts(j);
        let (pk, gm) = (pk[pk.len() - 1], &pg[pg.len() - 1]);
        let Some(&m) = gm.masks.last() else {
            continue;
        };
        if let Some(&p) = flat.parent.get(j).filter(|&&p| p != NONE)
            && let Some(b) = brink(flat, work, p as usize, (pk.0, pk.1), gm.top(), m, d, g)
        {
            out.push(b);
            continue;
        }
        let bit = m.trailing_zeros() as i32;
        let (x0, z0) = origin(pk.0, pk.1);
        let (x, z) = (x0 + (bit & 3), z0 + (bit >> 2));
        let y = gm.top() - 1;
        let from = [
            x as i64 * Q + Q / 2,
            gm.top() as i64 * Q - 1,
            z as i64 * Q + Q / 2,
        ];
        out.push((
            lip_key(IVec3::new(x, y, z), 4),
            from,
            [0; 3],
            m.count_ones(),
            d,
        ));
    }
}

/// The pour of fill `d` that parent node `p` dropped into a child of cell
/// `cell` whose top is layer `top` (open mask `m` there): it leaves the
/// ledge's brink (the child's first open sub-column along the parent's
/// flow, on every row across it) with the parent's flow direction, at the
/// critical speed `∛(g q)` of the step's discharge per unit width `q` (the
/// parent drains through the child's top as it fills, so its level over the
/// ledge reads no head). None when the parent does not flow (the water
/// drops straight down, as before).
#[allow(clippy::too_many_arguments)] // a pour's parts
fn brink(
    flat: &Flat,
    work: &Work,
    p: usize,
    cell: (TKey, u8),
    top: i32,
    m: u16,
    d: i64,
    g: i64,
) -> Option<Pour> {
    let (mut fx, mut fz) = (0i64, 0i64);
    for &e in &flat.adj[flat.adj_start[p] as usize..flat.adj_start[p + 1] as usize] {
        let l = (e >> 1) as usize;
        match flat.links[l].kind {
            Kind::X => fx += work.flux[l],
            Kind::Z => fz += work.flux[l],
            _ => {}
        }
    }
    if fx == 0 && fz == 0 {
        return None;
    }
    let z_axis = fz.abs() > fx.abs();
    let plus = if z_axis { fz > 0 } else { fx > 0 };
    // Per row across the flow, the first open sub-column along it.
    let mut rows: [Option<i32>; 4] = [None; 4];
    for (r, row) in rows.iter_mut().enumerate() {
        let r = r as i32;
        let bit = |a: i32| if z_axis { r + 4 * a } else { a + 4 * r };
        let mut along = (0..4i32).filter(|&a| (m >> bit(a)) & 1 != 0);
        *row = if plus {
            along.next()
        } else {
            along.next_back()
        };
    }
    let width = rows.iter().flatten().count() as u32;
    let (r, a) = rows
        .iter()
        .enumerate()
        .filter_map(|(r, a)| a.map(|a| (r as i32, a)))
        .nth(width as usize / 2)?;
    let (sx, sz) = if z_axis { (r, a) } else { (a, r) };
    let (x0, z0) = origin(cell.0, cell.1);
    let v = IVec3::new(x0 + sx, top, z0 + sz);
    let u = critical(d, width, g);
    let c = [
        v.x as i64 * Q + Q / 2,
        v.y as i64 * Q + Q / 2,
        v.z as i64 * Q + Q / 2,
    ];
    let (from, vel, dir) = match (z_axis, plus) {
        (false, true) => ([v.x as i64 * Q, c[1], c[2]], [u, 0, 0], 0),
        (false, false) => ([v.x as i64 * Q + Q - 1, c[1], c[2]], [-u, 0, 0], 1),
        (true, true) => ([c[0], c[1], v.z as i64 * Q], [0, 0, u], 2),
        (true, false) => ([c[0], c[1], v.z as i64 * Q + Q - 1], [0, 0, -u], 3),
    };
    Some((lip_key(v, dir), from, vel, width, d))
}

/// Pour this step's lips (`pours`, from [`lips`]) into the streams at
/// water step `now`; a landing's water surface is read from the spans.
#[allow(clippy::too_many_arguments)] // the step's borrowed context
pub(super) fn pour(
    streams: &mut Streams,
    pours: &[Pour],
    tiles: &BTreeMap<TKey, Tile>,
    flat: &Flat,
    work: &Work,
    now: u64,
    g: i64,
) {
    let surface = |v: IVec3| node_at(tiles, flat, v).map(|i| work.level[i]);
    for &(key, from, vel, width, fill) in pours {
        streams.pour(None, key, from, vel, width, fill, now, g, &surface);
    }
}

/// Land the water the streams hold for step `now`: into the span holding
/// an open landing voxel (the stream's momentum on that span's face
/// ahead), into a body node of the flat form, or into `into` for a body
/// outside it (a sea's goes there too, for the ledger). A landing into a
/// finite body faster than the wake head per sub-row wakes it there
/// (`wakes`), with a splash for the sound (`splashes`, one per woken
/// tile and tick). What cannot land yet (no span built there, water gone
/// from the landing) waits in its stream.
#[allow(clippy::too_many_arguments)] // the step's borrowed context
pub(super) fn land(
    streams: &mut Streams,
    tiles: &BTreeMap<TKey, Tile>,
    flat: &Flat,
    work: &mut Work,
    view: &BodyView,
    p: &FluidParams,
    k: u32,
    now: u64,
    into: &mut BTreeMap<u32, i64>,
    wakes: &mut Vec<(u32, TKey)>,
    splashes: &mut Vec<Splash>,
) {
    let n = flat.spans();
    let head = p.wake_head as i64;
    let g = arc::gravity(p.steps_per_second);
    streams.land(now, &mut |l| match l.hit {
        Hit::Open(v) => {
            let Some(i) = node_at(tiles, flat, v) else {
                return false;
            };
            work.vol[i] += l.fill;
            // Water from a still sheet's lip (a sheet draining down
            // terraces) does not keep the sheet it lands in from settling;
            // any other landing does.
            let still_lip = (l.vel != [0, 0] || l.vy != 0)
                && node_at(tiles, flat, l.src).is_some_and(|d| d < n && work.quiet[d] > 0);
            if !still_lip && let Some(h) = work.hit.get_mut(i) {
                *h = true;
            }
            // Its horizontal momentum, on the face ahead along the faster
            // axis: Δq = fill u / (Δx k), at most the fill a substep.
            let (u, z_axis) = if l.vel[0].abs() >= l.vel[1].abs() {
                (l.vel[0], false)
            } else {
                (l.vel[1], true)
            };
            if u != 0 {
                let want = if z_axis { Kind::Z } else { Kind::X };
                let ahead = flat.adj[flat.adj_start[i] as usize..flat.adj_start[i + 1] as usize]
                    .iter()
                    .copied()
                    .find(|&e| {
                        let fl = &flat.links[(e >> 1) as usize];
                        fl.kind == want && ((e & 1 == 0) == (u > 0))
                    });
                if let Some(e) = ahead {
                    let k = k.max(1) as i128;
                    let cv = super::geom::CELL as i128;
                    let dq = (l.fill as i128 * u.abs() as i128 / (Q as i128 * cv * k))
                        .min(l.fill as i128 / k) as i64;
                    work.flux[(e >> 1) as usize] += dq * u.signum();
                }
            }
            true
        }
        Hit::Water(v) => {
            let Some((id, finite)) = view.owner(v) else {
                return false;
            };
            match flat.bodies.binary_search(&id) {
                Ok(j) => work.vol[n + j] += l.fill,
                Err(_) => *into.entry(id).or_default() += l.fill,
            }
            if head > 0 && l.fill > head * l.width.max(1) as i64 && finite {
                let w = (id, tile_of(v));
                if !wakes.contains(&w) {
                    splashes.push(Splash {
                        at: v,
                        fill: l.fill,
                        speed_mm_s: landing_speed(l.vel, l.vy, l.drop, g, p.steps_per_second),
                    });
                }
                wakes.push(w);
            }
            true
        }
    });
}
