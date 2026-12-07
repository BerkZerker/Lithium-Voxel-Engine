//! Thin sheets settling into voxels: sheets up to 1/4 voxel settle into
//! whole voxels rather than evaporating. A snapping group whose lake level
//! stands no more than the settle depth into its top layer gathers its
//! water, mass exact, into whole voxels at its deepest spots. A group too
//! small to show as a voxel of its own (less than half a voxel: a fringe
//! stranded at the holding depth beside the sheet it ran from) joins the
//! nearest gathering sheet of the same pass no higher than it, else the
//! nearest body, within [`REACH`] voxels; only with neither does it stand
//! as a voxel of its own.

use std::collections::BTreeMap;

use super::geom::{NONE, SpanGeom};
use super::layout::{Flat, Kind};
use super::snap::{Snap, add_cell};
use super::solve::Work;
use super::tile::{origin, voxel};
use crate::water::FILL;
use crate::water::Ledger;
use crate::water::core::body::flood::{Cells, Reader};
use crate::water::core::body::{Bodies, Body};

const F: i64 = FILL as i64;
/// Under this a gathering group joins water near it.
pub(super) const TINY: i64 = F / 2;
/// How far across a tiny group looks for a gathering sheet or a body to
/// join, voxels (a sheet's fringe, stranded at the holding depth, can
/// lie metres from the puddles the sheet gathered into: with no holding
/// depth a sheet spreads until it is fill units deep).
const REACH: i32 = 64;
/// How many layers down a sheet it joins may stand.
const DROP: i32 = 8;
/// The nearest owned voxels the body search probes, in tuple order.
const NEAR_POINTS: usize = 4096;

/// A sheet's cell in the tiny groups' search: (sheet, x, z).
type SheetCell = (usize, i32, i32);

/// A group the snap gathers: its members in node order, the layer its lake
/// level stands in, its fill and the fill under that layer.
pub(super) struct Pending {
    pub(super) members: Vec<u32>,
    pub(super) yt: i32,
    pub(super) fill: i64,
    pub(super) kept: i64,
}

/// The cell origins of `members` (every part of a coarse span).
fn origins(f: &Flat, members: &[u32]) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    for &i in members {
        let (keys, _) = f.parts(i as usize);
        out.extend(keys.iter().map(|k| origin(k.0, k.1)));
    }
    out
}

/// The body to take a group's `fill` with no voxel written: the one it
/// touches when that has room for it in its voxels, else the nearest with
/// room ([`near_body`]). A brim-full body would spill it again at once, and
/// the spill can land on the group's own spans.
pub(super) fn with_room(
    f: &Flat,
    bodies: &Bodies,
    members: &[u32],
    yt: i32,
    fill: i64,
) -> Option<u32> {
    touched_body(f, members)
        .filter(|&id| {
            bodies
                .get(id)
                .is_some_and(|b| b.volume() + fill <= b.voxels() as i64 * F)
        })
        .or_else(|| near_body(bodies, &origins(f, members), yt, fill))
}

/// The nearest body owning water within [`REACH`] of `cells` at
/// layers `yt` and `yt - 1` (distance, layer, z, x; found brick by brick
/// from the bodies' owned voxels) with room for `fill` in its voxels: a
/// full puddle given more would spill it, and the spill gather again.
fn near_body(bodies: &Bodies, cells: &[(i32, i32)], yt: i32, fill: i64) -> Option<u32> {
    let mut seen: Vec<u32> = Vec::new();
    let mut found = None;
    nearest(
        cells,
        yt,
        |gb| bodies.owned_in(gb),
        |v| {
            let Some(id) = bodies.owner(v) else {
                return false;
            };
            if seen.contains(&id) {
                return false;
            }
            seen.push(id);
            let room = bodies
                .get(id)
                .is_some_and(|b| b.volume() + fill <= b.voxels() as i64 * F);
            if room {
                found = Some(id);
            }
            room
        },
    );
    found
}

/// Visit the owned voxels (`owned`, per brick) within [`REACH`] of
/// `cells` at layers `yt` and `yt - 1` in (distance, layer, z, x) order,
/// the first [`NEAR_POINTS`] at most, until `visit` says stop. Bricks are
/// read nearest first and a voxel is visited once no unread brick can
/// hold a nearer one, so a body beside the group is found without
/// reading the whole square around it (hundreds of tiny groups a look on
/// a slope's terraces).
fn nearest(
    cells: &[(i32, i32)],
    yt: i32,
    owned: impl Fn(glam::IVec3) -> [u64; 8],
    mut visit: impl FnMut(glam::IVec3) -> bool,
) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let r = REACH;
    let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &(x, z) in cells {
        (x0, z0, x1, z1) = (x0.min(x), z0.min(z), x1.max(x + 3), z1.max(z + 3));
    }
    let dist = |x: i32, z: i32| {
        cells
            .iter()
            .map(|&(cx, cz)| (cx - x).max(x - cx - 3).max(cz - z).max(z - cz - 3).max(0))
            .min()
            .unwrap_or(i32::MAX)
    };
    // The least distance a voxel of brick column (bx, bz) stands at.
    let reach = |bx: i32, bz: i32| {
        let (ax, az) = (bx * 8, bz * 8);
        cells
            .iter()
            .map(|&(cx, cz)| {
                let gx = (cx - ax - 7).max(ax - cx - 3);
                let gz = (cz - az - 7).max(az - cz - 3);
                gx.max(gz).max(0)
            })
            .min()
            .unwrap_or(i32::MAX)
    };
    // Brick rings around the cells' bricks: ring `q` stands at least
    // `8 (q - 1) + 1` voxels off, so it is read only once that is near.
    let (bx0, bz0, bx1, bz1) = (
        x0.div_euclid(8),
        z0.div_euclid(8),
        x1.div_euclid(8),
        z1.div_euclid(8),
    );
    let ring_reach = |q: i32| if q == 0 { 0 } else { 8 * (q - 1) + 1 };
    let mut q = 0;
    let mut bricks: BinaryHeap<Reverse<(i32, i32, i32)>> = BinaryHeap::new();
    let mut near: BinaryHeap<Reverse<(i32, i32, i32, i32)>> = BinaryHeap::new();
    let mut visited = 0;
    loop {
        let next_ring = if ring_reach(q) <= r {
            ring_reach(q)
        } else {
            i32::MAX
        };
        let next_brick = bricks.peek().map_or(i32::MAX, |b| b.0.0);
        // Every voxel nearer than the unread bricks is in `near`.
        let upto = next_ring.min(next_brick).min(r + 1);
        while let Some(&Reverse((d, dy, z, x))) = near.peek() {
            if d >= upto {
                break;
            }
            near.pop();
            if visited == NEAR_POINTS || visit(glam::IVec3::new(x, yt - dy, z)) {
                return;
            }
            visited += 1;
        }
        if upto > r {
            return;
        }
        if next_ring <= next_brick {
            for bz in bz0 - q..=bz1 + q {
                for bx in bx0 - q..=bx1 + q {
                    let edge =
                        q == 0 || bz == bz0 - q || bz == bz1 + q || bx == bx0 - q || bx == bx1 + q;
                    let d = reach(bx, bz);
                    if edge && d <= r {
                        bricks.push(Reverse((d, bz, bx)));
                    }
                }
            }
            q += 1;
            continue;
        }
        while let Some(&Reverse((d, bz, bx))) = bricks.peek()
            && d == next_brick
        {
            bricks.pop();
            for y in [yt, yt - 1] {
                let (ly, by) = (y.rem_euclid(8), y.div_euclid(8));
                let m = owned(glam::IVec3::new(bx, by, bz));
                for (lz, row) in m.iter().enumerate() {
                    let mut bits = (row >> (8 * ly)) & 0xff;
                    while bits != 0 {
                        let lx = bits.trailing_zeros() as i32;
                        bits &= bits - 1;
                        let (x, z) = (bx * 8 + lx, bz * 8 + lz as i32);
                        let d = dist(x, z);
                        if d <= r {
                            near.push(Reverse((d, yt - y, z, x)));
                        }
                    }
                }
            }
        }
    }
}

/// Gather every pending group (in order, so the result is the same on every
/// thread count): tiny groups first join their nearest sheet or body, then
/// each sheet gathers its fill with what joined it. A sheet with too few
/// open spots there stands alone with the tiny groups that joined it: in
/// every open voxel under its layer and every free spot of it, the rest the
/// new body's excess (a pocket under grass held 3 voxels in one for good);
/// with no voxel at all it joins the nearest body with room, and a group
/// under a voxel with neither evaporates, the one loss left (provisional).
#[allow(clippy::too_many_arguments)] // the snap's context
pub(super) fn settle(
    rd: &mut Reader<'_>,
    f: &Flat,
    w: &Work,
    bodies: &Bodies,
    pending: &[Pending],
    ledger: &mut Ledger,
    snapped: &mut [bool],
    out: &mut Vec<Snap>,
) {
    let m = pending.len();
    let tiny: Vec<bool> = pending.iter().map(|p| p.fill < TINY).collect();
    let cells: Vec<Vec<(i32, i32)>> = pending.iter().map(|p| origins(f, &p.members)).collect();
    // Per group: the sheet it joins (`m`: none), and per sheet the fill
    // joining it.
    let mut joins = vec![m; m];
    let mut extra = vec![0i64; m];
    let mut into = vec![None; m];
    // The sheets' cells by square of `REACH` (every tiny group measured
    // against every sheet cost seconds over thousands of puddles): a cell
    // within `REACH` of another lies in its square or one beside it.
    let square = |x: i32, z: i32| (x.div_euclid(REACH), z.div_euclid(REACH));
    let mut grid: BTreeMap<(i32, i32), Vec<SheetCell>> = BTreeMap::new();
    for j in (0..m).filter(|&j| !tiny[j]) {
        for &(x, z) in &cells[j] {
            grid.entry(square(x, z)).or_default().push((j, x, z));
        }
    }
    for i in (0..m).filter(|&i| tiny[i]) {
        let p = &pending[i];
        let mut best: Option<(i32, usize)> = None;
        for &(ax, az) in &cells[i] {
            let (sx, sz) = square(ax, az);
            for gz in sz - 1..=sz + 1 {
                for gx in sx - 1..=sx + 1 {
                    for &(j, bx, bz) in grid.get(&(gx, gz)).map_or(&[][..], |v| &v[..]) {
                        let q = &pending[j];
                        if q.yt > p.yt || p.yt - q.yt > DROP {
                            continue;
                        }
                        let d = (ax - bx).abs().max((az - bz).abs());
                        if d <= REACH && best.is_none_or(|b| (d, j) < b) {
                            best = Some((d, j));
                        }
                    }
                }
            }
        }
        match best {
            Some((_, j)) => {
                joins[i] = j;
                extra[j] += p.fill;
            }
            None => into[i] = near_body(bodies, &cells[i], p.yt, p.fill),
        }
    }
    // Per sheet, the tiny groups joining it, in order.
    let mut by = vec![Vec::new(); m];
    for (i, &j) in joins.iter().enumerate() {
        if j < m {
            by[j].push(i);
        }
    }
    let take = |members: &[u32], snapped: &mut [bool]| {
        for &i in members {
            snapped[i as usize] = true;
        }
    };
    let mut alone = vec![false; m];
    for j in 0..m {
        if tiny[j] {
            if let Some(id) = into[j] {
                take(&pending[j].members, snapped);
                out.push(Snap {
                    cells: Cells::new(),
                    fill: pending[j].fill,
                    into: Some(id),
                });
            } else if joins[j] == m {
                alone[j] = true;
            }
            continue;
        }
        let p = &pending[j];
        if let Some(c) = gather(rd, f, w, &p.members, p.yt, p.fill + extra[j], false) {
            take(&p.members, snapped);
            for &i in &by[j] {
                take(&pending[i].members, snapped);
            }
            out.push(Snap {
                cells: c,
                fill: p.fill + extra[j],
                into: None,
            });
            continue;
        }
        for &i in &by[j] {
            alone[i] = true;
        }
        // Its own fill, else it stands with the tiny groups left alone.
        if extra[j] > 0
            && let Some(c) = gather(rd, f, w, &p.members, p.yt, p.fill, false)
        {
            take(&p.members, snapped);
            out.push(Snap {
                cells: c,
                fill: p.fill,
                into: None,
            });
        } else {
            alone[j] = true;
        }
    }
    for j in (0..m).filter(|&j| alone[j]) {
        let p = &pending[j];
        if let Some(c) = gather(rd, f, w, &p.members, p.yt, p.fill, false)
            .or_else(|| gather(rd, f, w, &p.members, p.yt, p.fill, true))
        {
            take(&p.members, snapped);
            out.push(Snap {
                cells: c,
                fill: p.fill,
                into: None,
            });
        } else if let Some(id) = near_body(bodies, &cells[j], p.yt, p.fill) {
            take(&p.members, snapped);
            out.push(Snap {
                cells: Cells::new(),
                fill: p.fill,
                into: Some(id),
            });
        } else if p.fill < F && p.kept == 0 {
            ledger.evaporated += p.fill;
            take(&p.members, snapped);
        }
    }
}

/// The body a member of `members` rests on or opens into, by id (the
/// first in member and link order).
pub(super) fn touched_body(f: &Flat, members: &[u32]) -> Option<u32> {
    let n = f.spans();
    members.iter().find_map(|&i| {
        let i = i as usize;
        let node = (f.on_body[i] != NONE).then_some(f.on_body[i]).or_else(|| {
            f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                .iter()
                .map(|&e| &f.links[(e >> 1) as usize])
                .filter(|l| matches!(l.kind, Kind::Side | Kind::Down))
                .map(|l| if (l.a as usize) >= n { l.a } else { l.b })
                .find(|&j| j as usize >= n)
        })?;
        f.bodies.get(node as usize - n).copied()
    })
}

/// Whether body `b` pours a sheet-thin top layer (its level no more than
/// `settle` over the outlet's floor) through a side outlet into an open
/// voxel of `members`: the sheet joining it back would be poured out again,
/// for good.
pub(super) fn fed_by(f: &Flat, b: &Body, settle: i64, members: &[u32]) -> bool {
    b.outlets().iter().any(|o| {
        o.open.y == o.cell.y
            && b.level() - o.open.y as i64 * F <= settle
            && members.iter().any(|&i| {
                let (keys, geos) = f.parts(i as usize);
                keys.iter().zip(geos).any(|(k, s)| {
                    let m = row_at(s, o.open.y);
                    (0..16u32).any(|c| (m >> c) & 1 != 0 && voxel(k.0, k.1, c, o.open.y) == o.open)
                })
            })
    })
}

/// The open sub-columns of span part `s` at layer `y`.
pub(super) fn row_at(s: &SpanGeom, y: i32) -> u16 {
    if y < s.floor {
        return 0;
    }
    match s.masks.get((y - s.floor) as usize) {
        Some(&m) => m,
        None if s.open_above => *s.masks.last().unwrap_or(&0),
        None => 0,
    }
}

/// Thin sheets (up to 1/4 voxel) settle into whole voxels: the voxels a
/// group's `fill` takes when its lake level stands inside layer `yt`:
/// every open voxel of its members under that layer, and of that layer
/// as few as hold the rest whole (the last one partial, as a body's top
/// layer is), at its deepest spots: the members standing highest before
/// the snap (a drained sheet's water stands where it was deepest), then
/// node order and sub-column, so the choice is the same on every thread
/// count. `None` when the layer has too few open voxels for the rest.
fn gather(
    rd: &mut Reader<'_>,
    f: &Flat,
    w: &Work,
    members: &[u32],
    yt: i32,
    fill: i64,
    any: bool,
) -> Option<Cells> {
    let mut cells = Cells::new();
    let mut below = 0i64;
    // (no air over it or water under it, pours over a lip, level,
    // member order, part, sub-column) of the top layer's air voxels: a
    // voxel under an overhang is held water (it wakes), one at a lip
    // drains over it.
    let mut spots: Vec<(bool, bool, i64, u32, u32, u8)> = Vec::new();
    for (o, &i) in members.iter().enumerate() {
        let pours = f.adj[f.adj_start[i as usize] as usize..f.adj_start[i as usize + 1] as usize]
            .iter()
            .any(|&e| {
                let j = (e >> 1) as usize;
                w.falls[j] || w.fallen[j] != 0
            });
        let (keys, geos) = f.parts(i as usize);
        for (pi, (k, s)) in keys.iter().zip(geos).enumerate() {
            let rows = (s.floor..yt).map(|y| (y, row_at(s, y)));
            below += rows
                .clone()
                .map(|(_, m)| m.count_ones() as i64)
                .sum::<i64>()
                * F;
            add_cell(&mut cells, k.0, k.1, rows);
            let m = row_at(s, yt);
            for b in (0..16u8).filter(|b| (m >> b) & 1 != 0) {
                // A plant there takes no water.
                let v = voxel(k.0, k.1, b as u32, yt);
                if !rd.is_air(v) {
                    continue;
                }
                // Nor a voxel on a body's water (a sheet over a brim-full
                // pool gathered there joined the pool, whose top layer then
                // spread over the plain).
                let taken = !rd.is_air(v + glam::IVec3::Y) || rd.is_water(v - glam::IVec3::Y);
                spots.push((taken, pours, -w.level[i as usize], o as u32, pi as u32, b));
            }
        }
    }
    let rest = fill - below;
    let mut need = ((rest + F - 1) / F).max(0) as usize;
    spots.sort_unstable();
    if any {
        // Every free spot there is; what they cannot hold is the new body's
        // excess, which leaves at its spill point.
        need = need.min(spots.iter().take_while(|s| !s.0).count());
        if need == 0 && cells.is_empty() {
            return None;
        }
    } else if need == 0 || need > spots.len() || spots[need - 1].0 {
        // No open spot to hold it (plants, an overhang): it waits.
        return None;
    }
    let mut top: BTreeMap<(u32, u32), u16> = BTreeMap::new();
    for &(_, _, _, o, pi, b) in &spots[..need] {
        *top.entry((o, pi)).or_insert(0) |= 1 << b;
    }
    for ((o, pi), m) in top {
        let (keys, _) = f.parts(members[o as usize] as usize);
        let k = keys[pi as usize];
        add_cell(&mut cells, k.0, k.1, std::iter::once((yt, m)));
    }
    Some(cells)
}

#[cfg(test)]
mod tests {
    use super::{NEAR_POINTS, REACH, nearest};
    use glam::IVec3;

    /// The search before nearest-first bricks: every owned voxel within
    /// reach, sorted, the first `NEAR_POINTS`.
    fn full(cells: &[(i32, i32)], yt: i32, owned: &dyn Fn(IVec3) -> [u64; 8]) -> Vec<IVec3> {
        let r = REACH;
        let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for &(x, z) in cells {
            (x0, z0, x1, z1) = (x0.min(x), z0.min(z), x1.max(x + 3), z1.max(z + 3));
        }
        let dist = |x: i32, z: i32| {
            cells
                .iter()
                .map(|&(cx, cz)| (cx - x).max(x - cx - 3).max(cz - z).max(z - cz - 3).max(0))
                .min()
                .unwrap_or(i32::MAX)
        };
        let mut near = Vec::new();
        for y in [yt, yt - 1] {
            let (ly, by) = (y.rem_euclid(8), y.div_euclid(8));
            for bz in (z0 - r).div_euclid(8)..=(z1 + r).div_euclid(8) {
                for bx in (x0 - r).div_euclid(8)..=(x1 + r).div_euclid(8) {
                    let m = owned(IVec3::new(bx, by, bz));
                    for (lz, row) in m.iter().enumerate() {
                        for lx in 0..8 {
                            if (row >> (8 * ly + lx)) & 1 != 0 {
                                let (x, z) = (bx * 8 + lx, bz * 8 + lz as i32);
                                let d = dist(x, z);
                                if d <= r {
                                    near.push((d, yt - y, z, x));
                                }
                            }
                        }
                    }
                }
            }
        }
        near.sort_unstable();
        near.truncate(NEAR_POINTS);
        near.into_iter()
            .map(|(_, dy, z, x)| IVec3::new(x, yt - dy, z))
            .collect()
    }

    /// The nearest-first search visits exactly the full search's points
    /// in its order, stopped anywhere, sparse and dense (past the cap).
    #[test]
    fn nearest_first_matches_full_sort() {
        let mut random = 0x8550_4096_1234_5678u64;
        let mut next = move || {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            random >> 16
        };
        for case in 0..60 {
            let density = [0u64, 1, 8, 64, 255][case % 5];
            let seed = next();
            let owned = move |gb: IVec3| {
                let mut h = seed ^ (gb.x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                h ^= (gb.y as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
                h ^= (gb.z as u64).wrapping_mul(0x1656_67b1_9e37_79f9);
                let mut m = [0u64; 8];
                for row in &mut m {
                    for b in 0..64 {
                        h = h
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        if (h >> 56) < density {
                            *row |= 1 << b;
                        }
                    }
                }
                m
            };
            let n = 1 + (next() % 4) as usize;
            let cells: Vec<(i32, i32)> = (0..n)
                .map(|_| ((next() % 40) as i32 - 20, (next() % 40) as i32 - 20))
                .collect();
            let yt = (next() % 24) as i32 - 8;
            let want = full(&cells, yt, &owned);
            for stop in [0, 1, 7, 300, usize::MAX] {
                let mut got = Vec::new();
                nearest(&cells, yt, owned, |v| {
                    got.push(v);
                    got.len() > stop
                });
                let k = want.len().min(stop.saturating_add(1));
                assert_eq!(got, want[..k], "case {case} stop {stop}");
            }
        }
    }
}
