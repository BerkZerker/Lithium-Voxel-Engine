//! Pieces joined at sockets (generation-math §13, the layout grammar):
//! a start piece, then breadth first, each open socket draws a piece
//! from its pool by weight, turned so the new piece's entry socket faces
//! back into it, kept if its box overlaps no placed piece and stays
//! within the structure's extent, else the next candidate or the pool's
//! fallback. The result is a list of pieces with their frames; a pure
//! function of the layout's random stream.

use glam::{Vec2, Vec3};

use super::layout::LayoutCx;
use super::shape::{Dir, Xf};

/// A socket of a piece: where another piece may join, facing out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Socket {
    /// Piece-local position (on the face it opens through), metres.
    pub at: Vec3,
    /// Outward direction.
    pub dir: Dir,
    /// The pool new pieces are drawn from.
    pub pool: usize,
}

/// A piece's shape for assembly: its local box (overlap test) and its
/// sockets (the first is its entry when it joins another piece).
#[derive(Debug, Clone, PartialEq)]
pub struct PieceDef {
    /// Local box, metres.
    pub lo: Vec3,
    /// Local box, metres.
    pub hi: Vec3,
    /// Sockets; `sockets[0]` is the entry.
    pub sockets: Vec<Socket>,
}

/// Weighted pieces a socket draws from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pool {
    /// `(piece, weight)`.
    pub entries: Vec<(usize, u32)>,
    /// The piece placed when no entry fits (a wall, a dead end).
    pub fallback: Option<usize>,
}

/// A piece placed by [`assemble`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    /// The piece.
    pub piece: usize,
    /// Its frame in the structure.
    pub xf: Xf,
    /// Its depth in the tree (0: the start).
    pub depth: u32,
}

/// Limits of an assembly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Limits {
    /// Deepest a piece may be from the start.
    pub depth: u32,
    /// Most pieces.
    pub pieces: usize,
    /// Farthest a piece's box may reach from the origin (x, z), metres.
    pub extent: f32,
}

/// Grow a layout from `start` (placed at `start_xf`) with `pieces` and
/// `pools`, drawing from `cx`'s random stream (see the module docs).
pub fn assemble(
    cx: &mut LayoutCx<'_>,
    pieces: &[PieceDef],
    pools: &[Pool],
    start: usize,
    start_xf: Xf,
    limits: Limits,
) -> Vec<Placed> {
    let mut placed = vec![Placed {
        piece: start,
        xf: start_xf,
        depth: 0,
    }];
    let mut boxes = vec![world_box(&pieces[start], &start_xf)];
    // Open sockets: (placed index, socket index); the entry of a joined
    // piece is closed.
    let mut open: std::collections::VecDeque<(usize, usize)> =
        (0..pieces[start].sockets.len()).map(|k| (0, k)).collect();
    while let Some((pi, si)) = open.pop_front() {
        if placed.len() >= limits.pieces {
            break;
        }
        let parent = placed[pi];
        if parent.depth >= limits.depth {
            continue;
        }
        let sock = pieces[parent.piece].sockets[si];
        let Some(pool) = pools.get(sock.pool) else {
            continue;
        };
        let at = parent.xf.apply(sock.at);
        let facing = sock.dir.turned(parent.xf.rot);
        let mut order = weighted_order(cx, &pool.entries);
        if let Some(f) = pool.fallback {
            order.push(f);
        }
        for cand in order {
            let def = &pieces[cand];
            let Some(entry) = def.sockets.first() else {
                continue;
            };
            // Turn the candidate so its entry faces back at the socket.
            let rot = (facing.back().0 + 4 - entry.dir.0) & 3;
            let t = at - Xf::turn(rot, entry.at);
            let xf = Xf::new(rot, t);
            let (lo, hi) = world_box(def, &xf);
            let inside = lo.x >= -limits.extent
                && hi.x <= limits.extent
                && lo.z >= -limits.extent
                && hi.z <= limits.extent;
            if !inside || boxes.iter().any(|b| overlaps(b, &(lo, hi))) {
                continue;
            }
            placed.push(Placed {
                piece: cand,
                xf,
                depth: parent.depth + 1,
            });
            boxes.push((lo, hi));
            let n = placed.len() - 1;
            open.extend((1..def.sockets.len()).map(|k| (n, k)));
            break;
        }
    }
    placed
}

/// The candidates of `entries` in a weighted random order (each draw
/// removes the drawn entry).
fn weighted_order(cx: &mut LayoutCx<'_>, entries: &[(usize, u32)]) -> Vec<usize> {
    let mut left: Vec<(usize, u32)> = entries.iter().copied().filter(|e| e.1 > 0).collect();
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let total: u32 = left.iter().map(|e| e.1).sum();
        let mut roll = (cx.unit() * total as f32) as u32;
        let mut k = left.len() - 1;
        for (i, e) in left.iter().enumerate() {
            if roll < e.1 {
                k = i;
                break;
            }
            roll -= e.1;
        }
        out.push(left.remove(k).0);
    }
    out
}

/// A piece's box in the structure frame, shrunk a little so pieces that
/// touch at a socket do not count as overlapping.
fn world_box(def: &PieceDef, xf: &Xf) -> (Vec3, Vec3) {
    let (lo, hi) = xf.bounds(def.lo, def.hi);
    (lo + 0.05, hi - 0.05)
}

fn overlaps(a: &(Vec3, Vec3), b: &(Vec3, Vec3)) -> bool {
    a.0.cmplt(b.1).all() && b.0.cmplt(a.1).all()
}

/// The xz footprint of a placed piece (structure frame).
pub fn footprint_of(def: &PieceDef, xf: &Xf) -> (Vec2, Vec2) {
    let (lo, hi) = xf.bounds(def.lo, def.hi);
    (Vec2::new(lo.x, lo.z), Vec2::new(hi.x, hi.z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_joined_piece_faces_back_into_its_socket() {
        // A 4 m corridor along x with an exit at +x, joined to itself.
        let corridor = PieceDef {
            lo: Vec3::new(0.0, 0.0, -1.0),
            hi: Vec3::new(4.0, 3.0, 1.0),
            sockets: vec![
                Socket {
                    at: Vec3::ZERO,
                    dir: Dir(2),
                    pool: 0,
                },
                Socket {
                    at: Vec3::new(4.0, 0.0, 0.0),
                    dir: Dir(0),
                    pool: 0,
                },
            ],
        };
        let pools = [Pool {
            entries: vec![(0, 1)],
            fallback: None,
        }];
        let t = crate::testutil::world_pipeline(1);
        let probe = super::super::site::Probe::new(t.terrain(), Vec2::ZERO, Vec2::ZERO);
        let params = Default::default();
        let mut cx = LayoutCx::new(Vec2::ZERO, 0.0, 0, 40.0, 9, &params, &[], &probe, "");
        let placed = assemble(
            &mut cx,
            std::slice::from_ref(&corridor),
            &pools,
            0,
            Xf::ID,
            Limits {
                depth: 10,
                pieces: 5,
                extent: 40.0,
            },
        );
        // The start's entry is open too: the corridor grows both ways,
        // each piece end to end with the last, turned to face it.
        assert_eq!(placed.len(), 5);
        let mut starts: Vec<f32> = placed
            .iter()
            .map(|p| {
                let (lo, hi) = p.xf.bounds(corridor.lo, corridor.hi);
                assert_eq!((lo.z, hi.z), (-1.0, 1.0));
                lo.x
            })
            .collect();
        starts.sort_by(f32::total_cmp);
        for w in starts.windows(2) {
            assert_eq!(w[1] - w[0], 4.0);
        }
    }
}
