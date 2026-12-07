//! Column geometry (water-math §23): the spans of a water cell and their
//! subgrid tables, built from the world's voxels.
//!
//! A water cell is 4 x 4 voxel columns (0.25 m); bit `sx + 4 sz` of a
//! `u16` is sub-column `(sx, sz)`. A *span* is a part of the cell's open
//! voxels (not solid, not a body's water) that holds one level: the
//! cell's open voxels are joined bottom up, layer by layer, and two
//! parts that were never connected below stay separate spans until a
//! layer joins them (a thin wall standing on a floor inside the cell
//! keeps its two sides apart). Where they join, a new span starts with
//! the joined ones as its children; parts that join only below (a pillar
//! standing in a pool) are one span, since their water shares a level
//! through the cell beneath. Per layer a span keeps its open mask, so
//! `V(η)` and the face tables `A(η)` follow exactly from the voxels.

use std::sync::Arc;

use crate::water::FILL;

pub(crate) use super::faces::{area, face, face_floor, neck};

const F: i64 = FILL as i64;

/// Voxels per cell edge (columns run at the finest level only).
pub(crate) const CELL: i32 = 4;
/// Cells per tile edge.
pub(crate) const TILE: i32 = 8;
/// Voxels per tile edge.
pub(crate) const TILE_VOX: i32 = CELL * TILE;
/// Bits of a cell mask whose `sx` is 0.
pub(super) const SX0: u16 = 0x1111;
/// Bits whose `sx` is 3.
pub(super) const SX3: u16 = 0x8888;
/// Bits whose `sz` is 0.
pub(super) const SZ0: u16 = 0x000F;

/// No index.
pub(crate) const NONE: u32 = u32::MAX;

/// Layers a floor inside a cell stands over the floor of the span below it
/// before it starts a span of its own over that span: 4 m, a fall whose
/// time matters (the fallpit's 9 m is 1.35 s). Lower drops stay one span,
/// as before: at 8 layers the parent's lips off the grid (a ledge 2.5 m
/// high, the reservoir's pit, the siphon's) ran jets of 8 voxels a step
/// that left the world and never landed, and those scenes stopped resting.
const LEDGE_DROP: i32 = 64;
/// Spans of a cell past which no ledge starts one (a span index is a
/// `u8`).
const MAX_SPANS: usize = 200;

/// One span of a water cell (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpanGeom {
    /// Its lowest layer.
    pub(crate) floor: i32,
    /// Open sub-columns per layer from `floor` (never 0); shared, so the
    /// flat form's copy of a span costs nothing. Level 0 only: a coarse
    /// span (`lod`) has none, its voxels are its members'.
    pub(crate) masks: Arc<[u16]>,
    /// Fill under each layer from `floor`: `cum[i]` is the volume of the
    /// layers below `floor + i` (one entry per layer and one more). The
    /// tables read only this and `above`, so they hold at any level.
    pub(crate) cum: Arc<[i64]>,
    /// Open sub-columns above its top when open above (level 0: its top
    /// layer's), else 0.
    pub(crate) above: u32,
    /// The span of the same cell it joins at its top, if any.
    pub(crate) parent: Option<u8>,
    /// It reaches the top of the window (open sky, or more of it above).
    pub(crate) open_above: bool,
    /// It starts at the bottom of the window with open voxels below.
    pub(crate) open_below: bool,
    /// The lowest layer where one of its voxels rests on a body's water,
    /// and that voxel's sub-column bit (the water there joins the body).
    pub(crate) on_body: Option<(i32, u8)>,
    /// Fill it holds.
    pub(crate) volume: i64,
    /// Its level after the last step (fill units above `y = 0`, `FILL`
    /// per voxel), for the queries.
    pub(crate) level: i64,
    /// Water steps it has been quiet (the snap's clock), and its level
    /// when that time began.
    pub(crate) quiet: u32,
    pub(crate) anchor: i64,
    /// Its inflow came from a body over the last water step, directly or
    /// through spans so fed (a body's sheet: its thin front keeps its
    /// water; a puddle spreading on its own does not).
    pub(crate) fed: bool,
    /// Fill its water soaks into porous ground per clock step: the porous
    /// rate of the voxel under each open sub-column of its floor layer,
    /// summed (0 on sealed ground or without ground water).
    pub(crate) soak: u32,
    /// Open sub-columns of its floor layer over sealed ground, where its
    /// water dries when it is stray (0 unless the fluid dries).
    pub(crate) dry: u32,
}

impl SpanGeom {
    /// A span from `floor` with `masks` per layer.
    fn new(floor: i32, masks: Vec<u16>) -> Self {
        let mut cum = Vec::with_capacity(masks.len() + 1);
        cum.push(0);
        for m in &masks {
            let last = *cum.last().unwrap_or(&0);
            cum.push(last + m.count_ones() as i64 * F);
        }
        Self {
            floor,
            masks: masks.into(),
            cum: cum.into(),
            above: 0,
            parent: None,
            open_above: false,
            open_below: false,
            on_body: None,
            volume: 0,
            level: floor as i64 * F,
            quiet: 0,
            anchor: floor as i64 * F,
            fed: false,
            soak: 0,
            dry: 0,
        }
    }

    /// A span with table `cum` and no voxel masks, `above` the open
    /// sub-columns over its top (0: closed above): the solver's tests
    /// build their spans from tables alone.
    #[cfg(test)]
    pub(crate) fn coarse(floor: i32, cum: Arc<[i64]>, above: u32) -> Self {
        Self {
            floor,
            masks: Arc::from(Vec::new()),
            cum,
            above,
            parent: None,
            open_above: above > 0,
            open_below: false,
            on_body: None,
            volume: 0,
            level: floor as i64 * F,
            quiet: 0,
            anchor: floor as i64 * F,
            fed: false,
            soak: 0,
            dry: 0,
        }
    }

    /// Layers it spans.
    pub(crate) fn layers(&self) -> usize {
        self.cum.len() - 1
    }

    /// Open sub-columns of its layer `i` (from `floor`, under `layers`).
    fn layer(&self, i: usize) -> i64 {
        (self.cum[i + 1] - self.cum[i]) / F
    }

    /// The first layer above it.
    pub(crate) fn top(&self) -> i32 {
        self.floor + self.layers() as i32
    }

    /// Fill it holds when full (unbounded when open above).
    pub(crate) fn capacity(&self) -> i64 {
        if self.open_above {
            i64::MAX
        } else {
            *self.cum.last().unwrap_or(&0)
        }
    }

    /// Open sub-columns of layer `y` (an open-above span's top layer
    /// continues upward).
    pub(crate) fn count_at(&self, y: i32) -> u32 {
        let i = y - self.floor;
        if i < 0 {
            return 0;
        }
        let i = i as usize;
        if i < self.layers() {
            self.layer(i) as u32
        } else if self.open_above {
            self.above
        } else {
            0
        }
    }

    /// Whether sub-column bit `bit` of layer `y` is one of its voxels.
    pub(crate) fn has(&self, bit: u32, y: i32) -> bool {
        let i = y - self.floor;
        i >= 0
            && self
                .masks
                .get(i as usize)
                .is_some_and(|m| (m >> bit) & 1 != 0)
    }

    /// The level `volume` fill stands at (the inverse of
    /// [`SpanGeom::volume_at`], rounded down): `floor * FILL` when dry,
    /// its top when full and closed above.
    pub(crate) fn level_of(&self, volume: i64) -> i64 {
        self.level_near(volume, 0)
    }

    /// [`SpanGeom::level_of`], searching its table outward from layer
    /// `near` (where the water stood last): a level that moved a few
    /// layers reads a few cache lines of a tall span's table instead of
    /// a binary search across all of it.
    pub(crate) fn level_near(&self, volume: i64, near: usize) -> i64 {
        let fl = self.floor as i64 * F;
        if volume <= 0 {
            return fl;
        }
        let n = self.layers();
        let p = gallop(&self.cum, volume, near.min(n));
        if p > n || (p == n && volume >= self.cum[n]) {
            if !self.open_above {
                return self.top() as i64 * F;
            }
            let c = self.above.max(1) as i64;
            return self.top() as i64 * F + (volume - self.cum[n]) / c;
        }
        // The layer i with cum[i] < volume <= cum[i + 1].
        let i = p - 1;
        let c = self.layer(i).max(1);
        fl + i as i64 * F + (volume - self.cum[i]) / c
    }

    /// Whether water standing at level `l` has open room directly over one
    /// of its wet voxels, a free surface: not when it fills each sub-column
    /// it reaches to a ceiling.
    pub(crate) fn free_at(&self, l: i64) -> bool {
        let rel = l - self.floor as i64 * F;
        if rel <= 0 {
            return false;
        }
        // Its highest wet layer.
        let top = ((rel + F - 1) / F - 1) as usize;
        match (self.masks.get(top), self.masks.get(top + 1)) {
            (Some(&m), Some(&up)) => m & up != 0,
            _ => self.open_above,
        }
    }

    /// The fill under level `l` (exact: per layer, its open sub-columns
    /// times the part of the layer under `l`).
    pub(crate) fn volume_at(&self, l: i64) -> i64 {
        let rel = l - self.floor as i64 * F;
        if rel <= 0 {
            return 0;
        }
        let n = self.layers() as i64;
        let i = rel.div_euclid(F);
        if i >= n {
            let full = self.cum[n as usize];
            if !self.open_above {
                return full;
            }
            return full + self.above as i64 * (rel - n * F);
        }
        self.cum[i as usize] + self.layer(i as usize) * rel.rem_euclid(F)
    }
}

/// The first index of non-decreasing `cum` whose entry is at least `v`
/// (`cum.len()` if none; `cum[0] < v`), the slice's `partition_point`,
/// found by doubling steps from index `h` and then halving.
fn gallop(cum: &[i64], v: i64, h: usize) -> usize {
    let (mut lo, mut hi);
    if cum[h] < v {
        lo = h;
        let mut step = 1;
        loop {
            let j = lo + step;
            if j >= cum.len() {
                hi = cum.len();
                break;
            }
            if cum[j] >= v {
                hi = j;
                break;
            }
            lo = j;
            step *= 2;
        }
    } else {
        hi = h;
        let mut step = 1;
        loop {
            let j = hi.saturating_sub(step);
            if cum[j] < v {
                lo = j;
                break;
            }
            hi = j;
            step *= 2;
        }
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if cum[mid] < v {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// The 4-connected parts of cell mask `m`, into `out`; how many.
fn parts(m: u16, out: &mut [u16; 16]) -> usize {
    let mut rest = m;
    let mut n = 0;
    while rest != 0 {
        let mut c = rest & rest.wrapping_neg();
        loop {
            let g = (c | ((c << 1) & !SX0) | ((c >> 1) & !SX3) | (c << 4) | (c >> 4)) & m;
            if g == c {
                break;
            }
            c = g;
        }
        out[n] = c;
        n += 1;
        rest &= !c;
    }
    n
}

/// The 4-neighbours of mask `m` in a cell, and `m`.
pub(crate) fn grow(m: u16) -> u16 {
    m | ((m << 1) & !SX0) | ((m >> 1) & !SX3) | (m << 4) | (m >> 4)
}

/// The parts of every layer `i >= 1` of a cell's open masks for [`spans`]:
/// a layer's 4-connected components, top down, each split where it is a
/// *covered neck*: a component under two or more parts of the layer above,
/// which it joins only through voxels closed above (a hole at a thin wall's
/// foot, the gap under a baffle). The split's sides are the voxels under
/// each part above, the covered ones going to the nearest side (the first
/// part above on a tie), so a side lies under one part only and the split
/// carries down to the floor. Parts of layer `i` are `flat[r.0..r.0 +
/// r.1]`, `r = range[i]`.
fn layer_parts(open: &[u16], flat: &mut Vec<u16>, range: &mut Vec<(u32, u32)>) {
    flat.clear();
    range.clear();
    range.resize(open.len(), (0, 0));
    let mut comps = [0u16; 16];
    let mut necks = 0;
    // Whether the layer above's parts are its components unsplit: a
    // layer alike under it has the same parts (most of a tall band).
    let mut whole = false;
    for i in (1..open.len()).rev() {
        if whole && open[i] == open[i + 1] {
            range[i] = range[i + 1];
            continue;
        }
        whole = true;
        let off = flat.len();
        let (ao, an) = range
            .get(i + 1)
            .map_or((0, 0), |r| (r.0 as usize, r.1 as usize));
        let above_open = open.get(i + 1).copied().unwrap_or(0);
        let nc = parts(open[i], &mut comps);
        for &c in &comps[..nc] {
            let mut sides = [0u16; 16];
            let mut ns = 0;
            for &p in &flat[ao..ao + an] {
                if p & c != 0 {
                    sides[ns] = p & c;
                    ns += 1;
                }
            }
            if ns < 2 || necks >= MAX_NECKS {
                flat.push(c);
                continue;
            }
            necks += 1;
            whole = false;
            let mut rest = c & !above_open;
            while rest != 0 {
                let was = rest;
                for s in sides.iter_mut().take(ns) {
                    let g = grow(*s) & rest;
                    *s |= g;
                    rest &= !g;
                }
                if rest == was {
                    sides[0] |= rest;
                    break;
                }
            }
            flat.extend_from_slice(&sides[..ns]);
        }
        range[i] = (off as u32, (flat.len() - off) as u32);
    }
}

/// Covered necks a cell splits at most (each adds spans; a span index
/// is a `u8`): past them a neck joins its sides as before.
const MAX_NECKS: usize = 16;

/// The spans of one cell from its open masks: `open[i]` is layer
/// `y0 - 1 + i` (the layer under the window first), `body[i]` the
/// voxels of that layer holding a body's water. In floor order, then
/// mask order, so a parent always comes after its children. Parts of a
/// cell that meet only through a covered neck stay separate spans
/// ([`layer_parts`]); [`neck`] gives the faces between them.
pub(crate) fn spans(open: &[u16], body: &[u16], y0: i32) -> Vec<SpanGeom> {
    /// A span being built.
    struct Grow {
        floor: i32,
        masks: Vec<u16>,
        parent: Option<u8>,
        open_below: bool,
        open_above: bool,
        on_body: Option<(i32, u8)>,
    }
    let mut out: Vec<Grow> = Vec::new();
    // Spans still growing: (index in out, mask of the last layer).
    let mut active: Vec<(usize, u16)> = Vec::new();
    let mut next: Vec<(usize, u16)> = Vec::new();
    let mut comps = [0u16; 16];
    let (mut flat, mut range) = (Vec::new(), Vec::new());
    layer_parts(open, &mut flat, &mut range);
    let mut i = 0;
    while i + 1 < open.len() {
        i += 1;
        let y = y0 + i as i32 - 1;
        let (po, pn) = (range[i].0 as usize, range[i].1 as usize);
        comps[..pn].copy_from_slice(&flat[po..po + pn]);
        let n = pn;
        // A layer whose parts are the spans' last masks, one each in
        // order, continues every span as it is, and so does each layer
        // over it with the same parts (most of a tall band: air over
        // air, solid under solid).
        if n == active.len() && active.iter().zip(&comps[..n]).all(|(a, &c)| a.1 == c) {
            let mut end = i + 1;
            while end < open.len() && range[end] == range[i] {
                end += 1;
            }
            for &(s, mask) in &active {
                let g = &mut out[s];
                g.masks.extend(std::iter::repeat_n(mask, end - i));
                if g.on_body.is_none()
                    && let Some(l) = (i..end).find(|&l| body[l - 1] & mask != 0)
                {
                    let rest = body[l - 1] & mask;
                    g.on_body = Some((y0 + l as i32 - 1, rest.trailing_zeros() as u8));
                }
            }
            i = end - 1;
            continue;
        }
        // Group the parts that one span below touches (they share its
        // level through it).
        let mut group: [usize; 16] = std::array::from_fn(|k| k);
        for &(_, prev) in &active {
            let mut first = None;
            for k in 0..n {
                if comps[k] & prev != 0 {
                    match first {
                        None => first = Some(group[k]),
                        Some(g) => {
                            let old = group[k];
                            for gk in group.iter_mut().take(n) {
                                if *gk == old {
                                    *gk = g;
                                }
                            }
                        }
                    }
                }
            }
        }
        next.clear();
        for g in 0..n {
            let mask = (0..n)
                .filter(|&k| group[k] == g)
                .fold(0u16, |a, k| a | comps[k]);
            if mask == 0 {
                continue;
            }
            // At most one span below per part of the layer under (16).
            let (mut under, mut nb) = ([0usize; 16], 0);
            for &(s, prev) in &active {
                if prev & mask != 0 {
                    under[nb] = s;
                    nb += 1;
                }
            }
            let below = &under[..nb];
            // Sub-columns whose floor stands more than a fall over the one
            // span below (a ledge or an opening inside a cell cut by a tall
            // face) start a span of their own over it, so water entering
            // them falls into it instead of standing at its level at once.
            // A span open below the window has its floor further down than
            // any ledge.
            let ledge = |s: usize| {
                mask & !open[i - 1] & !body[i - 1] != 0
                    && (y - out[s].floor > LEDGE_DROP || out[s].open_below)
                    && out.len() < MAX_SPANS
            };
            let idx = match below {
                [s] if !ledge(*s) => {
                    out[*s].masks.push(mask);
                    *s
                }
                _ => {
                    let id = out.len();
                    for &c in below {
                        out[c].parent = Some(id as u8);
                    }
                    out.push(Grow {
                        floor: y,
                        masks: vec![mask],
                        parent: None,
                        open_below: i == 1 && open[0] & mask != 0,
                        open_above: false,
                        on_body: None,
                    });
                    id
                }
            };
            let rest = body[i - 1] & mask;
            if out[idx].on_body.is_none() && rest != 0 {
                out[idx].on_body = Some((y, rest.trailing_zeros() as u8));
            }
            next.push((idx, mask));
        }
        std::mem::swap(&mut active, &mut next);
    }
    for &(s, _) in &active {
        out[s].open_above = true;
    }
    out.into_iter()
        .map(|g| {
            let above = if g.open_above {
                g.masks.last().map_or(0, |m| m.count_ones())
            } else {
                0
            };
            SpanGeom {
                parent: g.parent,
                open_above: g.open_above,
                above,
                open_below: g.open_below,
                on_body: g.on_body,
                ..SpanGeom::new(g.floor, g.masks)
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "geom_tests.rs"]
mod tests;
