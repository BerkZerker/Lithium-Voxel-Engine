//! The seam graph of placed pieces (`destruction-math.md` §13.2),
//! read from the world's storage bricks and structure pages.
//!
//! A *piece* is a 6-connected region of built voxels of one non-zero
//! colour. A *joint* voxel is a built voxel of colour 0 of a joint
//! material (mortar). Two pieces are joined when a straight line along
//! an axis goes from one to the other through at most two joint voxels
//! (they touch, or mortar one or two voxels thick lies between them); a
//! vertical line means the upper one rests on the lower. A piece is
//! *grounded* when such a line, in any of the six directions, reaches a
//! supporting voxel that is neither a piece nor a joint (natural terrain,
//! a brush's solid) or a chunk that is not loaded (unknown counts as
//! held, as in the support pass). Residue of a piece (a burnt plank's
//! embers and charcoal, [`StructureByte::RESIDUE_BYTE`]) is neither: the
//! graph sees it as air, and the voxel support pass judges it as any
//! solid.
//!
//! Only storage bricks holding piece or joint voxels are read, found by a
//! flood over face-adjacent bricks from the bricks a command touched, so
//! the whole connected structure is seen and nothing else. Each brick
//! becomes bit masks (pieces, joints, ground, and per piece colour its
//! 6-connected components), and every step after that is a mask operation
//! per brick and per pair of components, never per voxel. Everything is
//! visited in sorted brick order and component order; the hash map and
//! set are only looked up, never iterated.

use std::collections::{HashMap, HashSet, VecDeque};

use glam::IVec3;

use super::Limits;
use crate::attr::StructureByte;
use crate::command::restore::loaded;
use crate::consts::{BRICK_VOXELS, brick_coord, brick_index_v};
use crate::destruct::mask::{self, Mask};
use crate::refs::BrickRefKind;
use crate::world::World;

pub(super) use super::source::Source;

mod link;
mod seek;

#[cfg(test)]
pub(super) use seek::near_page;
pub(super) use seek::{any_seed, retain_near_pages, seed_bricks};

/// Edge flag: the higher-numbered piece rests on the lower (it lies
/// directly above it).
const HI_ON_LO: u8 = 1;
/// Edge flag: the lower-numbered piece rests on the higher.
const LO_ON_HI: u8 = 2;
/// Edge (and adjacency) flag: the pieces touch side by side.
pub(super) const SIDE: u8 = 4;
/// Adjacency flag seen from a piece: the neighbour rests on it.
pub(super) const ABOVE: u8 = 1;
/// Adjacency flag seen from a piece: it rests on the neighbour.
pub(super) const BELOW: u8 = 2;
/// Joint voxels a contact line may cross at most.
const MAX_JOINT_RUN: usize = 2;

/// The six face steps ([`mask::FACES`]; `f ^ 1` is the opposite face).
pub(super) const FACES: [IVec3; 6] = mask::FACES;

/// What a voxel is to the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A voxel of piece `id`.
    Piece(u32),
    /// A joint (mortar) voxel.
    Joint,
    /// Supporting solid that is no piece and no joint, or unknown.
    Ground,
    /// Air, liquid, foliage.
    Open,
}

/// Where a storage brick's data is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// A brick read for the structure (index into the graph's bricks).
    Read(u32),
    /// A face neighbour without pieces (index into its ground masks).
    Outside(u32),
    /// A brick of a chunk that is not loaded.
    Unloaded,
}

/// One 6-connected region of one colour inside one storage brick.
#[derive(Debug, Clone)]
struct Comp {
    mask: Mask,
    colour: u8,
    /// Union-find parent, then the piece id.
    link: u32,
}

/// One piece (its id, the order its first voxel was found in, sorted
/// brick then voxel index order, is its key).
#[derive(Debug, Clone)]
pub(super) struct PieceInfo {
    /// Base material of its first voxel.
    pub material: u8,
    /// Voxel count.
    pub count: u32,
    /// Sum of its voxel coordinates (x and z): the centroid times count.
    pub sum_xz: (i64, i64),
    /// Touches ground (see the module docs).
    pub grounded: bool,
}

/// Why a graph could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TooBig {
    /// More storage bricks than [`super::MAX_LOAD_BRICKS`].
    Bricks,
    /// More pieces than [`super::MAX_LOAD_PIECES`].
    Pieces,
}

/// The bricks read, the pieces and the edges between them.
#[derive(Debug, Default)]
pub(super) struct Graph {
    /// Storage brick keys, sorted `(z, y, x)`.
    keys: Vec<IVec3>,
    index: HashMap<IVec3, u32>,
    /// Per read brick, its face neighbours ([`FACES`] order).
    near: Vec<[Slot; 6]>,
    /// Per read brick: piece voxels, joint voxels, ground voxels.
    piece: Vec<Mask>,
    joint: Vec<Mask>,
    ground: Vec<Mask>,
    /// Supporting voxels of the face neighbours that were not read.
    outside: Vec<Mask>,
    /// Components, brick by brick (`comp_start[b]..comp_start[b + 1]`),
    /// each brick's by first voxel.
    comps: Vec<Comp>,
    comp_start: Vec<u32>,
    pub pieces: Vec<PieceInfo>,
    /// Adjacency, CSR: neighbours of piece `p` are
    /// `adj[start[p]..start[p + 1]]`, `(neighbour, flags)`, the flags seen
    /// from `p` ([`ABOVE`], [`BELOW`], [`SIDE`]).
    start: Vec<u32>,
    adj: Vec<(u32, u8)>,
}

/// Whether structure byte `b` is a piece voxel's.
#[inline]
fn is_piece(b: StructureByte) -> bool {
    b.is_built() && b.colour() != 0
}

/// Whether structure byte `b` of material `m` is a joint voxel's.
#[inline]
fn is_joint(b: StructureByte, m: u8, limits: &Limits) -> bool {
    b.is_built() && b.colour() == 0 && limits.mortar[m as usize]
}

/// The materials of level 0 storage brick `gb` (it must be loaded).
pub(super) fn brick_materials(world: &World, gb: IVec3) -> [u8; BRICK_VOXELS] {
    match world
        .brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()))
        .kind()
    {
        BrickRefKind::Empty => [0; BRICK_VOXELS],
        BrickRefKind::Uniform(m) => [m; BRICK_VOXELS],
        BrickRefKind::Pool(i) => world.brick_data(i).voxels,
    }
}

/// Whether level 0 storage brick `gb` (loaded) may hold a joint material:
/// its palette, without reading its voxels.
pub(super) fn may_hold_mortar(world: &World, gb: IVec3, limits: &Limits) -> bool {
    match world
        .brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()))
        .kind()
    {
        BrickRefKind::Empty => false,
        BrickRefKind::Uniform(m) => limits.mortar[m as usize],
        BrickRefKind::Pool(i) => match world.bricks.materials()[i as usize].ids() {
            Some(ids) => ids.iter().any(|&m| limits.mortar[m as usize]),
            None => true,
        },
    }
}

/// The supporting voxels of brick `gb` (loaded).
pub(super) fn supporting(world: &World, gb: IVec3, limits: &Limits) -> Mask {
    match world
        .brick_ref(0, gb >> 3, brick_index_v((gb & 7).as_uvec3()))
        .kind()
    {
        BrickRefKind::Empty => mask::NONE,
        BrickRefKind::Uniform(m) if limits.supports[m as usize] => mask::ALL,
        BrickRefKind::Uniform(_) => mask::NONE,
        BrickRefKind::Pool(i) => supporting_of(&world.brick_data(i).voxels, limits),
    }
}

/// `m` without the residue voxels of structure page `page`.
pub(super) fn without_residue(mut m: Mask, page: &[u8; BRICK_VOXELS]) -> Mask {
    for (vi, &b) in page.iter().enumerate() {
        if StructureByte(b).is_residue() {
            mask::clear(&mut m, vi);
        }
    }
    m
}

/// The supporting voxels among materials `mats`.
pub(super) fn supporting_of(mats: &[u8; BRICK_VOXELS], limits: &Limits) -> Mask {
    let mut m = mask::NONE;
    for (vi, &id) in mats.iter().enumerate() {
        if limits.supports[id as usize] {
            mask::set(&mut m, vi);
        }
    }
    m
}

/// Whether a brick with structure page `page` and materials `mats`
/// holds a piece or joint voxel.
pub(super) fn holds(page: &[u8; BRICK_VOXELS], mats: &[u8; BRICK_VOXELS], limits: &Limits) -> bool {
    let Some((ids, n)) = limits.mortar_ids else {
        return page
            .iter()
            .zip(mats.iter())
            .any(|(&b, &m)| is_piece(StructureByte(b)) || is_joint(StructureByte(b), m, limits));
    };
    // Eight voxels at a time (a brushed fire bed's bricks are built in
    // every voxel): a built byte with a colour is a piece, a built one
    // without on a joint material a joint.
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    let zero = |x: u64| !(((x & LOW) + LOW) | x | LOW);
    page.as_chunks::<8>()
        .0
        .iter()
        .zip(mats.as_chunks::<8>().0)
        .any(|(p, m)| {
            let (p, m) = (u64::from_ne_bytes(*p), u64::from_ne_bytes(*m));
            let built = p & BUILT_BITS;
            if built == 0 {
                return false;
            }
            let coloured = ((p & COLOUR_BITS) + COLOUR_BITS) & BUILT_BITS;
            built & coloured != 0
                || ids[..n]
                    .iter()
                    .any(|&id| zero(m ^ (id as u64 * 0x0101_0101_0101_0101)) & built != 0)
        })
}

/// [`StructureByte::BUILT`] in each byte of a word.
pub(super) const BUILT_BITS: u64 = 0x8080_8080_8080_8080;
/// The colour bits (4-6) in each byte of a word.
pub(super) const COLOUR_BITS: u64 = 0x7070_7070_7070_7070;

/// Bytes of a word with `x < d` (index `d`, 0..=3).
const X_LT: [u64; 4] = [
    0,
    0x0101_0101_0101_0101,
    0x0303_0303_0303_0303,
    0x0707_0707_0707_0707,
];

/// The lowest voxel index of `m`.
#[inline]
fn first_voxel(m: &Mask) -> Option<usize> {
    m.iter()
        .enumerate()
        .find(|(_, w)| **w != 0)
        .map(|(z, w)| z * 64 + w.trailing_zeros() as usize)
}

/// Sum of the x coordinates (within the brick) of the voxels of `m`.
fn sum_x(m: &Mask) -> i64 {
    let mut s = 0;
    for &w in m {
        for x in 0..8 {
            s += x as i64 * (w & (X_LT[1] << x)).count_ones() as i64;
        }
    }
    s
}

impl Graph {
    /// The graph of the structure reached from `seeds` (bricks holding
    /// piece or joint voxels).
    pub(super) fn build(src: Source, seeds: &[IVec3], limits: &Limits) -> Result<Graph, TooBig> {
        let mut g = Graph::default();
        // The bricks: a flood over face neighbours holding structure.
        let mut seen: HashSet<IVec3> = HashSet::new();
        let mut queue: VecDeque<IVec3> = VecDeque::new();
        for &s in seeds {
            if seen.insert(s) {
                queue.push_back(s);
            }
        }
        let mut keys = Vec::new();
        while let Some(b) = queue.pop_front() {
            keys.push(b);
            if keys.len() > super::MAX_LOAD_BRICKS {
                return Err(TooBig::Bricks);
            }
            for d in FACES {
                let n = b + d;
                if seen.insert(n) && src.holds_structure(n, limits) {
                    queue.push_back(n);
                }
            }
        }
        keys.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        for (i, &k) in keys.iter().enumerate() {
            g.index.insert(k, i as u32);
        }
        // Face neighbours, the unread ones' supporting voxels copied once.
        let mut outside: HashMap<IVec3, u32> = HashMap::new();
        for &k in &keys {
            let mut near = [Slot::Unloaded; 6];
            for (f, d) in FACES.iter().enumerate() {
                let n = k + *d;
                near[f] = if let Some(&i) = g.index.get(&n) {
                    Slot::Read(i)
                } else if !src.loaded(n) {
                    Slot::Unloaded
                } else {
                    let next = g.outside.len() as u32;
                    let i = *outside.entry(n).or_insert(next);
                    if i == next {
                        g.outside.push(src.supporting(n, limits));
                    }
                    Slot::Outside(i)
                };
            }
            g.near.push(near);
        }
        g.keys = keys;
        g.read_bricks(src, limits)?;
        g.link();
        Ok(g)
    }

    /// Masks and components of every read brick, the pieces numbered.
    fn read_bricks(&mut self, src: Source, limits: &Limits) -> Result<(), TooBig> {
        // Per component: its first voxel's material.
        let mut first: Vec<u8> = Vec::new();
        for &k in &self.keys {
            let page = src.page(k);
            let mats = src.materials(k);
            let (mut p, mut j, mut gr) = (mask::NONE, mask::NONE, mask::NONE);
            let mut colours = [mask::NONE; 8];
            for vi in 0..BRICK_VOXELS {
                let b = StructureByte(page[vi]);
                let m = mats[vi];
                if is_piece(b) {
                    mask::set(&mut p, vi);
                    mask::set(&mut colours[b.colour() as usize], vi);
                } else if is_joint(b, m, limits) {
                    mask::set(&mut j, vi);
                } else if limits.supports[m as usize] && !b.is_residue() {
                    mask::set(&mut gr, vi);
                }
            }
            self.comp_start.push(self.comps.len() as u32);
            // This brick's components, by first voxel.
            let mut found: Vec<(usize, Comp)> = Vec::new();
            for (c, cm) in colours.iter().enumerate().skip(1) {
                let mut left = *cm;
                while let Some(vi) = first_voxel(&left) {
                    let mut seed = mask::NONE;
                    mask::set(&mut seed, vi);
                    let comp = mask::flood(&seed, cm);
                    left = mask::and_not(&left, &comp);
                    found.push((
                        vi,
                        Comp {
                            mask: comp,
                            colour: c as u8,
                            link: 0,
                        },
                    ));
                }
            }
            found.sort_unstable_by_key(|e| e.0);
            for (vi, mut c) in found {
                c.link = self.comps.len() as u32;
                self.comps.push(c);
                first.push(mats[vi]);
            }
            self.piece.push(p);
            self.joint.push(j);
            self.ground.push(gr);
        }
        self.comp_start.push(self.comps.len() as u32);
        // Join components of one colour across brick faces.
        for b in 0..self.keys.len() {
            for f in [1, 3, 5] {
                let Slot::Read(n) = self.near[b][f] else {
                    continue;
                };
                for a in self.comp_range(b as u32) {
                    let face = mask::across(&self.comps[a].mask, f);
                    if mask::is_none(&face) {
                        continue;
                    }
                    for c in self.comp_range(n) {
                        if self.comps[c].colour == self.comps[a].colour
                            && !mask::is_none(&mask::and(&face, &self.comps[c].mask))
                        {
                            self.union(a, c);
                        }
                    }
                }
            }
        }
        // Piece ids in order of first component; then counts and sums.
        let mut id_of_root: Vec<u32> = vec![u32::MAX; self.comps.len()];
        let mut ids = Vec::with_capacity(self.comps.len());
        for (i, &material) in first.iter().enumerate() {
            let r = self.find(i);
            if id_of_root[r] == u32::MAX {
                if self.pieces.len() >= super::MAX_LOAD_PIECES {
                    return Err(TooBig::Pieces);
                }
                id_of_root[r] = self.pieces.len() as u32;
                self.pieces.push(PieceInfo {
                    material,
                    count: 0,
                    sum_xz: (0, 0),
                    grounded: false,
                });
            }
            ids.push(id_of_root[r]);
        }
        for b in 0..self.keys.len() {
            let base = self.keys[b] * 8;
            for i in self.comp_range(b as u32) {
                let m = &self.comps[i].mask;
                let n = mask::count(m) as i64;
                let z: i64 = m
                    .iter()
                    .enumerate()
                    .map(|(z, w)| (base.z as i64 + z as i64) * w.count_ones() as i64)
                    .sum();
                let p = &mut self.pieces[ids[i] as usize];
                p.count += n as u32;
                p.sum_xz.0 += base.x as i64 * n + sum_x(m);
                p.sum_xz.1 += z;
            }
        }
        for (c, id) in self.comps.iter_mut().zip(ids) {
            c.link = id;
        }
        Ok(())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.comps[i].link as usize != i {
            let up = self.comps[i].link as usize;
            self.comps[i].link = self.comps[up].link;
            i = up;
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        // The earlier component stays the root (either way the ids
        // follow first components).
        if ra < rb {
            self.comps[rb].link = ra as u32;
        } else if rb < ra {
            self.comps[ra].link = rb as u32;
        }
    }

    /// Component indices of read brick `b`.
    #[inline]
    fn comp_range(&self, b: u32) -> std::ops::Range<usize> {
        self.comp_start[b as usize] as usize..self.comp_start[b as usize + 1] as usize
    }

    /// What global voxel `v` is (`world` for voxels outside the bricks
    /// read).
    pub(super) fn kind(&self, world: &World, v: IVec3, limits: &Limits) -> Kind {
        let vi = brick_index_v((v & 7).as_uvec3());
        if let Some(&b) = self.index.get(&(v >> 3)) {
            if mask::has(&self.piece[b as usize], vi) {
                let c = self
                    .comp_range(b)
                    .find(|&c| mask::has(&self.comps[c].mask, vi))
                    .expect("graph invariant: a piece voxel lies in a component");
                return Kind::Piece(self.comps[c].link);
            }
            if mask::has(&self.joint[b as usize], vi) {
                return Kind::Joint;
            }
            return if mask::has(&self.ground[b as usize], vi) {
                Kind::Ground
            } else {
                Kind::Open
            };
        }
        if !loaded(world, 0, v >> 6) {
            return Kind::Ground;
        }
        if limits.supports[world.get_voxel(0, v) as usize] && !world.structure(v).is_residue() {
            Kind::Ground
        } else {
            Kind::Open
        }
    }

    /// The voxels of the pieces `want` names (`want[id]` is the output
    /// list, or `u32::MAX`), with their materials, ascending
    /// `(z, y, x)` in each list.
    pub(super) fn piece_voxels(
        &self,
        world: &World,
        want: &[u32],
        lists: usize,
    ) -> Vec<Vec<(IVec3, u8)>> {
        let mut out: Vec<Vec<(IVec3, u8)>> = vec![Vec::new(); lists];
        for (b, &key) in self.keys.iter().enumerate() {
            let mut mats = None;
            for c in self.comp_range(b as u32) {
                let list = want[self.comps[c].link as usize];
                if list == u32::MAX {
                    continue;
                }
                let mats = mats.get_or_insert_with(|| brick_materials(world, key));
                for vi in mask::indices(&self.comps[c].mask) {
                    let v = key * 8 + brick_coord(vi).as_ivec3();
                    out[list as usize].push((v, mats[vi]));
                }
            }
        }
        for l in &mut out {
            l.sort_unstable_by_key(|(v, _)| (v.z, v.y, v.x));
        }
        out
    }

    /// Every edge once, `(lo, hi, flags seen from lo)`, sorted.
    #[cfg(test)]
    pub(super) fn edges(&self) -> Vec<(u32, u32, u8)> {
        let mut out = Vec::new();
        for p in 0..self.pieces.len() as u32 {
            for &(q, f) in self.neighbours(p) {
                if p < q {
                    out.push((p, q, f));
                }
            }
        }
        out
    }

    /// Neighbours of piece `p`.
    #[inline]
    pub(super) fn neighbours(&self, p: u32) -> &[(u32, u8)] {
        &self.adj[self.start[p as usize] as usize..self.start[p as usize + 1] as usize]
    }
}
