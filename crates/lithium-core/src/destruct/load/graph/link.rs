//! The graph's edges and grounding (see the parent module's docs):
//! contact lines along the axes through at most two joint voxels, as mask
//! shifts per storage brick and per pair of components.

use super::{ABOVE, BELOW, Graph, HI_ON_LO, LO_ON_HI, MAX_JOINT_RUN, SIDE, Slot, X_LT};
use crate::destruct::mask::{self, Mask};

/// Bytes of a word with `x >= d` (index `d`, 0..=3).
const X_GE: [u64; 4] = [
    u64::MAX,
    0xFEFE_FEFE_FEFE_FEFE,
    0xFCFC_FCFC_FCFC_FCFC,
    0xF8F8_F8F8_F8F8_F8F8,
];

/// `m` moved `d` (1..=3) voxels along `+x`, `+y` or `+z` (face 1, 3 or
/// 5): the part still in the brick and the part in the next brick.
fn shift(m: &Mask, f: usize, d: usize) -> (Mask, Mask) {
    match f {
        1 => (
            std::array::from_fn(|z| (m[z] << d) & X_GE[d]),
            std::array::from_fn(|z| (m[z] >> (8 - d)) & X_LT[d]),
        ),
        3 => (
            std::array::from_fn(|z| m[z] << (8 * d)),
            std::array::from_fn(|z| m[z] >> (64 - 8 * d)),
        ),
        _ => (
            std::array::from_fn(|z| if z >= d { m[z - d] } else { 0 }),
            std::array::from_fn(|z| if z < d { m[z + 8 - d] } else { 0 }),
        ),
    }
}

impl Graph {
    /// Of read brick `b`, the voxels whose neighbour across face `f` is in
    /// `of` (a mask per slot).
    #[inline]
    fn beside(&self, b: usize, f: usize, of: impl Fn(Slot) -> Mask) -> Mask {
        let inner = mask::toward(&of(Slot::Read(b as u32)), f);
        let outer = mask::across(&of(self.near[b][f]), f ^ 1);
        mask::or(&inner, &outer)
    }

    /// Ground voxels of `slot`.
    fn ground_of(&self, s: Slot) -> Mask {
        match s {
            Slot::Read(i) => self.ground[i as usize],
            Slot::Outside(o) => self.outside[o as usize],
            Slot::Unloaded => mask::ALL,
        }
    }

    /// Edges and grounding (see the module docs).
    pub(super) fn link(&mut self) {
        let n = self.keys.len();
        let read = |v: &Vec<Mask>, s: Slot| match s {
            Slot::Read(i) => v[i as usize],
            _ => mask::NONE,
        };
        let mut edges: Vec<(u32, u32, u8)> = Vec::new();
        // Contacts along +x, +y, +z: `reach[d]` holds the voxels whose
        // line along f reaches a piece voxel d + 1 steps on, through
        // joint voxels only.
        for f in [1, 3, 5] {
            let mut reach: Vec<Vec<Mask>> = Vec::with_capacity(MAX_JOINT_RUN + 1);
            reach.push(
                (0..n)
                    .map(|b| self.beside(b, f, |s| read(&self.piece, s)))
                    .collect(),
            );
            for d in 1..=MAX_JOINT_RUN {
                let via: Vec<Mask> = (0..n)
                    .map(|b| mask::and(&self.joint[b], &reach[d - 1][b]))
                    .collect();
                reach.push(
                    (0..n)
                        .map(|b| self.beside(b, f, |s| read(&via, s)))
                        .collect(),
                );
            }
            for b in 0..n {
                let next = match self.near[b][f] {
                    Slot::Read(i) => Some(i),
                    _ => None,
                };
                for a in self.comp_range(b as u32) {
                    for (d, r) in reach.iter().enumerate() {
                        let from = mask::and(&self.comps[a].mask, &r[b]);
                        if mask::is_none(&from) {
                            continue;
                        }
                        let (here, there) = shift(&from, f, d + 1);
                        let pa = self.comps[a].link;
                        for c in self.comp_range(b as u32) {
                            if !mask::is_none(&mask::and(&here, &self.comps[c].mask)) {
                                push_edge(&mut edges, pa, self.comps[c].link, f);
                            }
                        }
                        if let Some(nb) = next {
                            for c in self.comp_range(nb) {
                                if !mask::is_none(&mask::and(&there, &self.comps[c].mask)) {
                                    push_edge(&mut edges, pa, self.comps[c].link, f);
                                }
                            }
                        }
                    }
                }
            }
        }
        // Ground along every direction, through up to two joint voxels.
        let mut touches = vec![mask::NONE; n];
        for f in 0..6 {
            let mut reach: Vec<Mask> = (0..n)
                .map(|b| self.beside(b, f, |s| self.ground_of(s)))
                .collect();
            for (t, r) in touches.iter_mut().zip(&reach) {
                *t = mask::or(t, r);
            }
            for _ in 0..MAX_JOINT_RUN {
                let via: Vec<Mask> = (0..n)
                    .map(|b| mask::and(&self.joint[b], &reach[b]))
                    .collect();
                reach = (0..n)
                    .map(|b| self.beside(b, f, |s| read(&via, s)))
                    .collect();
                for (t, r) in touches.iter_mut().zip(&reach) {
                    *t = mask::or(t, r);
                }
            }
        }
        for (b, t) in touches.iter().enumerate() {
            for a in self.comp_range(b as u32) {
                if !mask::is_none(&mask::and(&self.comps[a].mask, t)) {
                    let id = self.comps[a].link as usize;
                    self.pieces[id].grounded = true;
                }
            }
        }
        edges.sort_unstable();
        let mut merged: Vec<(u32, u32, u8)> = Vec::with_capacity(edges.len());
        for e in edges {
            match merged.last_mut() {
                Some(m) if m.0 == e.0 && m.1 == e.1 => m.2 |= e.2,
                _ => merged.push(e),
            }
        }
        // CSR, both directions, flags seen from each end.
        let np = self.pieces.len();
        let mut degree = vec![0u32; np];
        for &(lo, hi, _) in &merged {
            degree[lo as usize] += 1;
            degree[hi as usize] += 1;
        }
        self.start = Vec::with_capacity(np + 1);
        let mut acc = 0;
        for d in &degree {
            self.start.push(acc);
            acc += d;
        }
        self.start.push(acc);
        let mut fill = self.start.clone();
        self.adj = vec![(0, 0); acc as usize];
        for &(lo, hi, f) in &merged {
            let side = f & SIDE;
            let from_lo = side
                | if f & HI_ON_LO != 0 { ABOVE } else { 0 }
                | if f & LO_ON_HI != 0 { BELOW } else { 0 };
            let from_hi = side
                | if f & LO_ON_HI != 0 { ABOVE } else { 0 }
                | if f & HI_ON_LO != 0 { BELOW } else { 0 };
            self.adj[fill[lo as usize] as usize] = (hi, from_lo);
            fill[lo as usize] += 1;
            self.adj[fill[hi as usize] as usize] = (lo, from_hi);
            fill[hi as usize] += 1;
        }
    }
}

/// Record a contact from piece `a` to piece `b` along `+x`, `+y` or `+z`
/// (face `f`, from `a` toward `b`).
fn push_edge(edges: &mut Vec<(u32, u32, u8)>, a: u32, b: u32, f: usize) {
    if a == b {
        return;
    }
    // Along +y from a to b: b lies above a.
    let flags = if f != 3 {
        SIDE
    } else if a < b {
        HI_ON_LO
    } else {
        LO_ON_HI
    };
    edges.push((a.min(b), a.max(b), flags));
}
