//! The flat form of the columns the solver runs on (rebuilt in place when tiles
//! or body links change): nodes are the spans in tile, cell and span order, then
//! the bodies the columns touch in id order; links are the tiles' faces in tile
//! order, then the body links in key order. Every pass of the step reads the old
//! arrays and writes its own, so the result does not depend on the thread count.

use std::collections::BTreeMap;
use std::sync::Arc;

use rayon::prelude::*;

use super::by_cell::ByCell;
use super::faces::FaceTable;
use super::geom::{NONE, SpanGeom};
use super::tile::{SKey, TKey, Tile, origin, voxel};

/// What a link joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Two spans of neighbouring cells along x.
    X,
    /// Along z.
    Z,
    /// A body's water beside a span's open voxels (outlets, both ways).
    Side,
    /// A body's water over a span's open voxels (it falls in).
    Down,
}

/// Where a link's flux is kept between steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Src {
    /// Link `i` of tile `k`.
    Tile(TKey, u32),
    /// A body link, by its key's rank in the body links.
    Body(u32),
}

/// One link of the flat form.
#[derive(Debug, Clone)]
pub(crate) struct FLink {
    /// Low side (a span, or the body of a body link) and high side.
    pub(crate) a: u32,
    pub(crate) b: u32,
    pub(crate) kind: Kind,
    /// An X or Z link that is a covered neck between two spans of one cell
    /// (`b` on the plus side of `a`): the orifice law runs it, and it has
    /// no faces beside it.
    pub(crate) neck: bool,
    pub(crate) src: Src,
    /// First layer of its face table, the table (its tile's or body
    /// link's own, shared) and its length.
    pub(crate) y_lo: i32,
    pub(crate) faces: FaceTable,
    pub(crate) len: u32,
    /// Its lowest open layer: water on the far side standing below it
    /// takes an overfall.
    pub(crate) sill: i32,
    /// The parallel links beside it (minus and plus the other axis).
    pub(crate) beside: [u32; 2],
    /// A body link's lip: the open voxel water leaves the body through (the
    /// middle of its lowest row) and the direction it leaves in (0 +x, 1
    /// -x, 2 +z, 3 -z, 4 down); unused for the tiles' faces.
    pub(crate) at: glam::IVec3,
    pub(crate) dir: u8,
    /// A body link whose body's water reaches under its lip: water leaving
    /// over a sill, not a trough beside the body on its floor (the wake
    /// drop's; [`BLink::over_sill`]).
    pub(crate) over_sill: bool,
}

/// The flat form (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct Flat {
    /// Spans, by node: a column tile's `(tile, cell, span)`.
    pub(crate) keys: Vec<SKey>,
    pub(crate) geo: Vec<SpanGeom>,
    /// Per span: the column tile it stands in (wakes, regions).
    pub(crate) home: Vec<TKey>,
    /// Bodies, as nodes `keys.len()..`.
    pub(crate) bodies: Vec<u32>,
    /// Per span: its parent node, whether inflow is bounded by its room
    /// (closed above with no parent), the body node it rests on.
    pub(crate) parent: Vec<u32>,
    pub(crate) bounded: Vec<bool>,
    pub(crate) on_body: Vec<u32>,
    /// Spans with a parent, and cells with more than one span or a span
    /// on a body (their first and end node), for the in-cell settle.
    pub(crate) children: Vec<u32>,
    pub(crate) stacks: Vec<(u32, u32)>,
    /// Per span: whether it is some span's parent (its water stands on
    /// its children: never a film).
    pub(crate) is_parent: Vec<bool>,
    pub(crate) links: Vec<FLink>,
    /// The column tiles with faces in the form, in key order: key and
    /// the range of their faces in `links` (a tile's faces are
    /// consecutive), for the passes that copy the faces' state per tile.
    pub(crate) tile_links: Vec<(TKey, u32, u32)>,
    /// Per node, its links: `link << 1 | 1` where it is the high side.
    pub(crate) adj_start: Vec<u32>,
    pub(crate) adj: Vec<u32>,
    /// Some tile's spans changed since the last build (set by the tiles'
    /// rebuild): the next build must be a full one.
    pub(crate) reshaped: bool,
    /// The build's buffers, kept for the next build.
    scratch: Scratch,
}

impl Flat {
    /// Nodes: spans and bodies.
    pub(crate) fn nodes(&self) -> usize {
        self.keys.len() + self.bodies.len()
    }

    /// Spans.
    pub(crate) fn spans(&self) -> usize {
        self.keys.len()
    }

    /// Span nodes resting on a body, in node order. The body's part of
    /// the form rebuilds this sparse list with its owner probes, so a
    /// substep need not scan all the dry spans to adjust their levels.
    pub(crate) fn supported_spans(&self) -> impl Iterator<Item = usize> + '_ {
        self.scratch.rests.iter().map(|&(node, _)| node as usize)
    }

    /// The voxels the last build asked the owner of: those a
    /// [`relink`] asks again.
    pub(crate) fn probe_voxels(&self) -> impl Iterator<Item = glam::IVec3> + '_ {
        self.scratch.probes.iter().map(|&(_, v)| v)
    }

    /// Whether one of those voxels has another owner now (`owner`) than
    /// the last build or relink read.
    pub(crate) fn rests_moved(&self, owner: &dyn Fn(glam::IVec3) -> Option<u32>) -> bool {
        // The rests are the probes with an owner, in probe order.
        let mut rests = self.scratch.rests.iter().peekable();
        self.scratch.probes.iter().any(|&(node, v)| {
            let was = rests.next_if(|r| r.0 == node).map(|r| r.1);
            owner(v) != was
        })
    }

    /// Span `i`'s key and geometry, as one-element slices (the callers walk
    /// a span's voxels part by part; since the dynamic resolution was cut,
    /// every span is its own one part).
    pub(crate) fn parts(&self, i: usize) -> (&[SKey], &[SpanGeom]) {
        (
            std::slice::from_ref(&self.keys[i]),
            std::slice::from_ref(&self.geo[i]),
        )
    }

    /// The node of column tile span `s`, if it is in the form.
    pub(crate) fn node_of(&self, s: SKey) -> Option<usize> {
        self.keys.binary_search(&s).ok()
    }

    /// The voxel `(x, z)` of span `i`'s cell's first sub-column.
    pub(crate) fn origin(&self, i: usize) -> (i32, i32) {
        let (k, c) = (self.keys[i].0, self.keys[i].1);
        origin(k, c)
    }
}

/// The lowest open layer of a face table starting at layer `y_lo`.
fn sill(y_lo: i32, faces: &[u8]) -> i32 {
    y_lo + faces.iter().position(|&c| c > 0).unwrap_or(0) as i32
}

/// A body link's key: body id, span, kind (0 side, 1 down).
pub(crate) type BKey2 = (u32, SKey, u8);

/// A body link: its face table and flux, and its lip (see [`FLink::at`]).
#[derive(Debug, Clone, Default)]
pub(crate) struct BLink {
    pub(crate) y_lo: i32,
    pub(crate) faces: FaceTable,
    pub(crate) flux: i64,
    pub(crate) carry: i64,
    /// The open area and width the flux ran through (see `SLink::area`).
    pub(crate) area: (i64, u32),
    pub(crate) at: glam::IVec3,
    pub(crate) dir: u8,
    /// The body owns the voxel under its lip's outlet cell.
    pub(crate) over_sill: bool,
}

/// The build's own buffers, kept between builds with the form so a rebuild
/// allocates nothing once they have grown.
#[derive(Debug, Default)]
struct Scratch {
    /// (span node, voxel) for the spans whose voxel may rest on a body,
    /// in node order, and (span node, body id) for those that do.
    probes: Vec<(u32, glam::IVec3)>,
    rests: Vec<(u32, u32)>,
    /// The links before the body links.
    faces_end: usize,
    /// The column tiles, in key order: key and the range of their cells'
    /// first nodes (and the end) in `cb`.
    base: Vec<(TKey, u32, u32)>,
    cb: Vec<u32>,
    at: ByCell,
    /// The body ids the form holds (they become [`Flat::bodies`]).
    ids: Vec<u32>,
    /// Per node, its degree, then the next free slot of its adjacency.
    fill: Vec<u32>,
}

impl Scratch {
    fn clear(&mut self) {
        self.probes.clear();
        self.rests.clear();
        self.base.clear();
        self.cb.clear();
        self.at.clear();
        self.ids.clear();
        self.fill.clear();
    }
}

impl Flat {
    /// Every array emptied, their room kept (the span copies and the
    /// links are overwritten in place, see [`put_into`] and [`build`]).
    fn clear(&mut self) {
        self.keys.clear();
        self.home.clear();
        self.bodies.clear();
        self.parent.clear();
        self.bounded.clear();
        self.on_body.clear();
        self.children.clear();
        self.stacks.clear();
        self.is_parent.clear();
        self.tile_links.clear();
        self.adj_start.clear();
        self.adj.clear();
    }
}

/// Make `g` a copy of `s`, keeping its shared tables when they are
/// already `s`'s (the last build's copy of the same span: no reference
/// counts move).
fn put_into(g: &mut SpanGeom, s: &SpanGeom) {
    let SpanGeom {
        floor,
        masks,
        cum,
        above,
        parent,
        open_above,
        open_below,
        on_body,
        volume,
        level,
        quiet,
        anchor,
        fed,
        soak,
        dry,
    } = s;
    if !Arc::ptr_eq(&g.masks, masks) {
        g.masks = Arc::clone(masks);
    }
    if !Arc::ptr_eq(&g.cum, cum) {
        g.cum = Arc::clone(cum);
    }
    (g.floor, g.above, g.parent, g.open_above, g.open_below) =
        (*floor, *above, *parent, *open_above, *open_below);
    (
        g.on_body, g.volume, g.level, g.quiet, g.anchor, g.fed, g.soak, g.dry,
    ) = (
        *on_body, *volume, *level, *quiet, *anchor, *fed, *soak, *dry,
    );
}

/// The span nodes of the form, appended by [`build`].
struct Nodes<'a, 't> {
    f: &'a mut Flat,
    s: &'a mut Scratch,
    /// Per node, the span it copies (copied after, on the pool).
    src: Vec<&'t SpanGeom>,
}

impl<'t> Nodes<'_, 't> {
    /// Column tile `k`'s spans; their cells' first nodes (and the end)
    /// into the base.
    fn tile(&mut self, k: TKey, t: &'t Tile) {
        let (f, s) = (&mut *self.f, &mut *self.s);
        let start = s.cb.len() as u32;
        for (c, spans) in t.cells.iter().enumerate() {
            let first = f.keys.len() as u32;
            s.cb.push(first);
            for (i, sp) in spans.iter().enumerate() {
                let node = f.keys.len() as u32;
                f.keys.push((k, c as u8, i as u8));
                f.home.push(k);
                f.parent.push(sp.parent.map_or(NONE, |p| first + p as u32));
                f.bounded.push(sp.parent.is_none() && !sp.open_above);
                f.on_body.push(NONE);
                if let Some((y, bit)) = sp.on_body {
                    s.probes.push((node, voxel(k, c as u8, bit as u32, y - 1)));
                }
                self.src.push(sp);
            }
            let end = f.keys.len() as u32;
            if end - first > 1 || spans.iter().any(|sp| sp.on_body.is_some()) {
                f.stacks.push((first, end));
            }
        }
        s.cb.push(f.keys.len() as u32);
        s.base.push((k, start, s.cb.len() as u32));
    }
}

/// Fewest spans a pool task copies.
const GRAIN: usize = 512;

/// One face to add: its ends, kind, source, table and the cell (origin)
/// its low side is in, for the faces beside it.
struct Face<'a> {
    a: u32,
    b: u32,
    z_axis: bool,
    neck: bool,
    src: Src,
    y_lo: i32,
    faces: &'a FaceTable,
    cell: (i32, i32),
}

/// Face `e`'s link.
fn link(e: &Face<'_>) -> FLink {
    FLink {
        a: e.a,
        b: e.b,
        kind: if e.z_axis { Kind::Z } else { Kind::X },
        neck: e.neck,
        src: e.src,
        y_lo: e.y_lo,
        faces: e.faces.clone(),
        len: e.faces.len() as u32,
        sill: sill(e.y_lo, e.faces),
        beside: [NONE; 2],
        at: glam::IVec3::ZERO,
        dir: 0,
        over_sill: false,
    }
}

/// Face `e`'s link written over `d` (a last build's link in place): its
/// table's reference and sill kept when it is the same table at the same
/// height, so the build neither counts the shared table up and down nor
/// reads it again (the reference counts' cache line bounced between cores,
/// most of the copy's time).
fn put_link(d: &mut FLink, e: &Face<'_>) {
    if !(d.faces.same(e.faces) && d.y_lo == e.y_lo) {
        d.faces = e.faces.clone();
        d.sill = sill(e.y_lo, e.faces);
    }
    d.a = e.a;
    d.b = e.b;
    d.kind = if e.z_axis { Kind::Z } else { Kind::X };
    d.neck = e.neck;
    d.src = e.src;
    d.y_lo = e.y_lo;
    d.len = e.faces.len() as u32;
    d.beside = [NONE; 2];
    d.at = glam::IVec3::ZERO;
    d.dir = 0;
    d.over_sill = false;
}

/// The voxels [`build`] of `tiles` asks the owner of, in the order it
/// asks, into `out`: what the tick copies of the bodies when the build
/// runs in the step off the frame (`form.rs`).
pub(crate) fn probe_voxels(tiles: &BTreeMap<TKey, Tile>, out: &mut Vec<glam::IVec3>) {
    for (k, t) in tiles.iter().filter(|(_, t)| !t.frozen) {
        for (c, spans) in t.cells.iter().enumerate() {
            for sp in spans {
                if let Some((y, bit)) = sp.on_body {
                    out.push(voxel(*k, c as u8, bit as u32, y - 1));
                }
            }
        }
    }
}

/// Build into `f` the flat form of `tiles` and `blinks`; `rest` gives the body a
/// span's voxel rests on (`None`: no body there). `f`'s arrays are reused: the
/// form is the same as one built fresh.
pub(crate) fn build(
    f: &mut Flat,
    tiles: &BTreeMap<TKey, Tile>,
    blinks: &BTreeMap<BKey2, BLink>,
    rest: &dyn Fn(glam::IVec3) -> Option<u32>,
) {
    let mut s = std::mem::take(&mut f.scratch);
    f.clear();
    s.clear();
    let mut nodes = Nodes {
        f: &mut *f,
        s: &mut s,
        src: Vec::new(),
    };
    for (k, t) in tiles.iter().filter(|(_, t)| !t.frozen) {
        nodes.tile(*k, t);
    }
    // The spans' copies on the pool, over the last build's (66, 000 spans
    // took 3.7 ms of each step's build on one thread).
    let src = nodes.src;
    let n = src.len();
    f.geo.truncate(n);
    let old = f.geo.len();
    f.geo.extend(src[old..].iter().map(|&sp| sp.clone()));
    f.geo[..old]
        .par_iter_mut()
        .zip(&src[..old])
        .with_min_len(GRAIN)
        .for_each(|(g, sp)| put_into(g, sp));
    f.is_parent.resize(f.keys.len(), false);
    for (node, p) in f.parent.iter().enumerate() {
        if *p != NONE {
            f.children.push(node as u32);
            f.is_parent[*p as usize] = true;
        }
    }
    let (base, cb) = (&s.base, &s.cb);
    // A column tile's range in `cb`, if it is in the base.
    let range = |k: TKey| {
        base.binary_search_by_key(&k, |e| e.0)
            .ok()
            .map(|j| (base[j].1 as usize, base[j].2 as usize))
    };
    let node_in = |f: &Flat, r: Option<(usize, usize)>, k: &SKey| match r {
        Some((lo, hi)) => Some(cb[lo..hi][k.1 as usize] + k.2 as u32),
        None => f.node_of(*k).map(|i| i as u32),
    };
    let node_of = |f: &Flat, k: &SKey| node_in(f, range(k.0), k);
    // Links: the tiles' faces, then the body links; each tile's found on
    // the pool, added in tile order (129, 000 faces took 5.4 ms of each
    // step's build on one thread).
    #[cfg(test)]
    for (k, t) in tiles.iter().filter(|(_, t)| t.frozen) {
        // Frozen tiles contributed no span nodes above. Every face they
        // own would fail its first node lookup, so their faces are left.
        for l in &t.links {
            assert!(
                node_of(f, &(*k, l.a.0, l.a.1)).is_none(),
                "a frozen face owner must be absent from the form"
            );
        }
    }
    let with: Vec<(&TKey, &Tile)> = tiles
        .iter()
        .filter(|(_, t)| !t.frozen && !t.links.is_empty())
        .collect();
    let flat = &*f;
    let mut found: Vec<Vec<((i32, i32), Face<'_>)>> = with
        .par_iter()
        .map(|&(k, t)| {
            // A face's ends are in this tile or the next along +x or +z.
            let near = [*k, (k.0, k.1 + 1), (k.0 + 1, k.1)].map(|q| (q, range(q)));
            let node = |s: &SKey| match near.iter().find(|e| e.0 == s.0) {
                Some(e) => node_in(flat, e.1, s),
                None => node_of(flat, s),
            };
            let mut out = Vec::with_capacity(t.links.len());
            for (i, l) in t.links.iter().enumerate() {
                let (Some(a), Some(b)) = (node(&(*k, l.a.0, l.a.1)), node(&l.b)) else {
                    continue;
                };
                let e = Face {
                    a,
                    b,
                    z_axis: l.z_axis,
                    neck: l.neck,
                    src: Src::Tile(*k, i as u32),
                    y_lo: l.y_lo,
                    faces: &l.faces,
                    cell: origin(*k, l.a.0),
                };
                out.push((e.cell, e));
            }
            out
        })
        .collect();
    // Into the last build's links in place on the pool (their drops too),
    // what is past them pushed after (clearing and pushing 129, 000 faces
    // took 3 ms of each build on one thread).
    let mut at = 0u32;
    for ((k, _), v) in with.iter().zip(&found) {
        for (j, (cell, l)) in v.iter().enumerate() {
            if !l.neck {
                s.at.push(*cell, l.z_axis, at + j as u32);
            }
        }
        if !v.is_empty() {
            f.tile_links.push((**k, at, at + v.len() as u32));
        }
        at += v.len() as u32;
    }
    f.links.truncate(at as usize);
    let mut slots: Vec<&mut [FLink]> = Vec::with_capacity(found.len());
    let mut free = &mut f.links[..];
    for v in &found {
        let (head, tail) = free.split_at_mut(v.len().min(free.len()));
        slots.push(head);
        free = tail;
    }
    found
        .par_iter_mut()
        .zip(slots)
        .with_min_len(8)
        .for_each(|(v, slot)| {
            let n = slot.len();
            for (d, (_, e)) in slot.iter_mut().zip(v.drain(..n)) {
                put_link(d, &e);
            }
        });
    f.links
        .extend(found.into_iter().flatten().map(|(_, e)| link(&e)));
    debug_assert_eq!(f.links.len(), at as usize);
    // Parallel faces use the sorted cell slots directly.
    s.at.sort();
    let verify = cfg!(test) || std::env::var_os("LITHIUM_VERIFY_WATER_CACHE").is_some();
    s.at.fine_besides(&mut f.links, verify);
    s.faces_end = f.links.len();
    bodies(f, &mut s, blinks, rest);
    f.reshaped = false;
    f.scratch = s;
}

/// Form `f`'s body part again: its body nodes, the spans resting on them
/// and the body links, with the adjacency; the spans and faces stay. Only
/// for a form whose tiles' spans have not changed since it was built (the
/// body links and the bodies may have): the form is the one [`build`] would
/// make.
pub(crate) fn relink(
    f: &mut Flat,
    blinks: &BTreeMap<BKey2, BLink>,
    rest: &dyn Fn(glam::IVec3) -> Option<u32>,
) {
    debug_assert!(!f.reshaped, "a relink of a reshaped form");
    let mut s = std::mem::take(&mut f.scratch);
    let links = s.faces_end;
    f.links.truncate(links);
    for &(node, _) in &s.rests {
        f.on_body[node as usize] = NONE;
    }
    f.adj_start.clear();
    f.adj.clear();
    bodies(f, &mut s, blinks, rest);
    f.scratch = s;
}

/// The body part of form `f` (its spans and faces in): the bodies the
/// spans rest on and the body links reach, as nodes in id order, then
/// the body links and the adjacency.
fn bodies(
    f: &mut Flat,
    s: &mut Scratch,
    blinks: &BTreeMap<BKey2, BLink>,
    rest: &dyn Fn(glam::IVec3) -> Option<u32>,
) {
    s.rests.clear();
    s.ids.clear();
    s.fill.clear();
    for &(node, v) in &s.probes {
        if let Some(id) = rest(v) {
            s.rests.push((node, id));
        }
    }
    // Body nodes: those a span rests on or a body link reaches.
    s.ids.extend(s.rests.iter().map(|r| r.1));
    s.ids.extend(blinks.keys().map(|k| k.0));
    s.ids.sort_unstable();
    s.ids.dedup();
    let n = f.keys.len() as u32;
    let ids = &s.ids;
    let body_node = |id: u32| n + ids.binary_search(&id).unwrap_or(0) as u32;
    for (node, id) in &s.rests {
        f.on_body[*node as usize] = body_node(*id);
    }
    let (base, cb) = (&s.base, &s.cb);
    #[cfg(test)]
    let node_of = |f: &Flat, k: &SKey| match base.binary_search_by_key(&k.0, |e| e.0) {
        Ok(j) => Some(cb[base[j].1 as usize..base[j].2 as usize][k.1 as usize] + k.2 as u32),
        Err(_) => f.node_of(*k).map(|i| i as u32),
    };
    // Links are ordered by body, then tile. Reuse scalar lookups within
    // each run; these local values never survive a build or relink.
    let mut at_body: Option<(u32, u32)> = None;
    let mut at_tile: Option<(TKey, Option<(usize, usize)>)> = None;
    for (rank, (key, bl)) in blinks.iter().enumerate() {
        if at_tile.is_none_or(|a| a.0 != key.1.0) {
            let range = base
                .binary_search_by_key(&key.1.0, |e| e.0)
                .ok()
                .map(|j| (base[j].1 as usize, base[j].2 as usize));
            at_tile = Some((key.1.0, range));
        }
        let b = match at_tile.and_then(|a| a.1) {
            Some((lo, hi)) => Some(cb[lo..hi][key.1.1 as usize] + key.1.2 as u32),
            None => f.node_of(key.1).map(|i| i as u32),
        };
        #[cfg(test)]
        assert_eq!(b, node_of(f, &key.1), "cached body-link span lookup");
        let Some(b) = b else {
            continue;
        };
        if at_body.is_none_or(|a| a.0 != key.0) {
            at_body = Some((key.0, body_node(key.0)));
        }
        let a = at_body.expect("body-node lookup above").1;
        #[cfg(test)]
        assert_eq!(a, body_node(key.0), "cached body-node lookup");
        f.links.push(FLink {
            a,
            b,
            kind: if key.2 == 0 { Kind::Side } else { Kind::Down },
            neck: false,
            src: Src::Body(rank as u32),
            y_lo: bl.y_lo,
            faces: bl.faces.clone(),
            len: bl.faces.len() as u32,
            sill: sill(bl.y_lo, &bl.faces),
            beside: [NONE; 2],
            at: bl.at,
            dir: bl.dir,
            over_sill: bl.over_sill,
        });
    }
    std::mem::swap(&mut f.bodies, &mut s.ids);
    // Adjacency.
    let nodes = f.nodes();
    s.fill.resize(nodes + 1, 0);
    for l in &f.links {
        s.fill[l.a as usize] += 1;
        s.fill[l.b as usize] += 1;
    }
    let mut acc = 0u32;
    for d in s.fill.iter().take(nodes) {
        f.adj_start.push(acc);
        acc += d;
    }
    f.adj_start.push(acc);
    f.adj.resize(acc as usize, 0);
    s.fill.clear();
    s.fill.extend_from_slice(&f.adj_start);
    for (i, l) in f.links.iter().enumerate() {
        f.adj[s.fill[l.a as usize] as usize] = (i as u32) << 1;
        s.fill[l.a as usize] += 1;
        f.adj[s.fill[l.b as usize] as usize] = (i as u32) << 1 | 1;
        s.fill[l.b as usize] += 1;
    }
}

/// The form's arrays (its scratch aside), to compare two builds (tests).
#[cfg(test)]
pub(crate) fn form(f: &Flat) -> String {
    assert_eq!(
        f.supported_spans().collect::<Vec<_>>(),
        f.on_body
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| (b != NONE).then_some(i))
            .collect::<Vec<_>>(),
        "sparse supported spans differ from the dense ownership table"
    );
    // The span copies are read for their shape only (their water is the
    // solver's arrays').
    let shape = |g: &[SpanGeom]| -> Vec<_> {
        g.iter()
            .map(|s| {
                (
                    s.floor,
                    s.masks.clone(),
                    s.cum.clone(),
                    s.above,
                    s.parent,
                    s.open_above,
                    s.open_below,
                    s.on_body,
                    s.soak,
                    s.dry,
                )
            })
            .collect()
    };
    format!(
        "{:?} {:?}",
        (&f.keys, shape(&f.geo), &f.home, &f.bodies,),
        (
            &f.parent,
            &f.bounded,
            &f.on_body,
            &f.children,
            &f.stacks,
            &f.is_parent,
            &f.links,
            &f.tile_links,
            &f.adj_start,
            &f.adj,
        )
    )
}

/// A relinked form `f` is the one [`build`] makes of the same inputs
/// (tests: every relink of the unit tests runs it).
#[cfg(test)]
pub(crate) fn check_relink(
    f: &Flat,
    tiles: &BTreeMap<TKey, Tile>,
    blinks: &BTreeMap<BKey2, BLink>,
    rest: &dyn Fn(glam::IVec3) -> Option<u32>,
) {
    let mut full = Flat::default();
    build(&mut full, tiles, blinks, rest);
    assert_eq!(form(f), form(&full), "a relink differs from the full build");
}

#[cfg(test)]
#[path = "layout_beside_tests.rs"]
mod beside_tests;

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
