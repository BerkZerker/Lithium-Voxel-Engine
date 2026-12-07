//! Splitting loose material into pieces (`destruction.md`,
//! "Pieces, seams and fracture"; `destruction-math.md` §11.2).
//!
//! A component the event cut loose is one rigid body only if it is one
//! piece. Before it gets a fate it is split:
//!
//! - **Mortar.** In a component that holds a piece voxel (non-zero
//!   colour), voxels of a joint material ([`PostTables::mortar`]) leave
//!   it and fall as particles (remnants), which land as voxels where they
//!   rest (the particles' deposit table). A component without pieces
//!   keeps its mortar, as before.
//! - **Seams.** The rest splits into 6-connected regions of one key: the
//!   piece colour, or for natural voxels (colour 0) of a fracture
//!   material ([`PostTables::fracture_cell`]) the fracture cell they lie
//!   in, so loose rock breaks into cells. Placed pieces never split along
//!   cells: a piece is one unit.
//!
//! A component without pieces and without fracture material is returned
//! whole, so a world without either gives the same plans as before.
//! [`fracture_chunks`] does the same for the brittle chunks of a fracture
//! material's broken volume. Everything is ordered by voxel coordinates,
//! never by hash maps.

use glam::IVec3;

use super::DestroyJob;
use super::connect::Component;
use super::debris::{Broken, DebrisKind, ORPHAN_VOXELS, Piece};
use super::fracture::CellCache;
use super::post::PostScratch;
use super::props::PostTables;
use super::region::Region;
use crate::consts::brick_index_v;
use crate::hash::hash3;

const CHUNK_SALT: u32 = 0xF2AC_0C11;

/// What a voxel splits by: piece colour, fracture cell edge and cell
/// (colour 0 and edge 0: plain material).
type Key = (u8, u16, i32, i32, i32);

/// `(z, y, x)`: the order everything here is sorted in.
#[inline]
fn zyx(v: IVec3) -> (i32, i32, i32) {
    (v.z, v.y, v.x)
}

/// The fracture key of global voxel `g` of a material with cell edge `s`
/// (the cache recomputes a whole storage brick when `g` leaves it, so
/// callers visit voxels brick by brick).
#[inline]
fn cell_key(cells: &mut CellCache, seed: u32, s: u16, g: IVec3) -> Key {
    cells.prepare(seed, s, (g >> 3) * 8);
    let c = cells.at(g).cell;
    (0, s, c.x, c.y, c.z)
}

/// The indices of `voxels` grouped by storage brick (then voxel order),
/// so [`cell_key`] builds each brick's cells once.
fn by_brick(voxels: &[(IVec3, u8)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..voxels.len()).collect();
    order.sort_unstable_by_key(|&i| {
        let v: IVec3 = voxels[i].0;
        let b = v >> 3i32;
        (b.z, b.y, b.x, v.z, v.y, v.x)
    });
    order
}

/// Split `piece` (region-local voxels and their materials) along its
/// seams, mortar and fracture cells into `out`; mortar voxels go to
/// `remnants` as `(voxel, material)`. `seed` is the world's
/// fracture seed. Returns the mortar voxels removed.
pub(crate) fn split_piece(
    piece: Piece,
    region: &Region,
    t: &PostTables,
    seed: u32,
    cells: &mut CellCache,
    out: &mut Vec<Piece>,
    remnants: &mut Vec<(IVec3, u8)>,
) -> u32 {
    let colour = |v: IVec3| region.colour(v);
    let pieces = region.has_structure() && piece.voxels.iter().any(|&(v, _)| colour(v) != 0);
    let fractured = piece
        .voxels
        .iter()
        .any(|&(v, m)| t.fracture_cell[m as usize] > 0 && colour(v) == 0);
    if !pieces && !fractured {
        out.push(piece);
        return 0;
    }
    let base = region.voxel_min();
    let mut mortar = 0;
    let mut vox: Vec<((i32, i32, i32), Key, u8)> = Vec::with_capacity(piece.voxels.len());
    for i in by_brick(&piece.voxels) {
        let (v, m) = piece.voxels[i];
        if pieces && t.mortar[m as usize] {
            remnants.push((v, m));
            mortar += 1;
            continue;
        }
        let c = colour(v);
        let s = t.fracture_cell[m as usize];
        let key = if c != 0 {
            (c, 0, 0, 0, 0)
        } else if s > 0 {
            cell_key(cells, seed, s, base + v)
        } else {
            (0, 0, 0, 0, 0)
        };
        vox.push((zyx(v), key, m));
    }
    vox.sort_unstable_by_key(|e| e.0);
    for region_voxels in components(&vox) {
        let first = region_voxels[0].0;
        out.push(Piece {
            key: voxel_id(region, first),
            voxels: region_voxels,
            kind: piece.kind,
        });
    }
    mortar
}

/// Take component `c` out of the work copy as a piece of `kind`
/// ([`super::post::take_piece`]) and split it into `out`
/// ([`split_piece`]); returns the mortar voxels it dropped.
pub(crate) fn take_split(
    post: &mut PostScratch,
    region: &Region,
    c: &Component,
    kind: DebrisKind,
    t: &PostTables,
    seed: u32,
    out: &mut Vec<Piece>,
) -> u32 {
    let p = super::post::take_piece(post, region, c, kind);
    split_piece(p, region, t, seed, &mut post.cells, out, &mut post.remnants)
}

/// The voxel id (`slot << 9 | index`) of local voxel `v`.
fn voxel_id(region: &Region, v: IVec3) -> u32 {
    ((region.slot_of(v >> 3) as u32) << 9) | brick_index_v((v & 7).as_uvec3()) as u32
}

/// The 6-connected regions of equal key of `vox` (sorted by `(z, y, x)`),
/// in the order of their first voxel; each region's voxels ascending.
fn components(vox: &[((i32, i32, i32), Key, u8)]) -> Vec<Vec<(IVec3, u8)>> {
    let find = |p: (i32, i32, i32)| vox.binary_search_by_key(&p, |e| e.0).ok();
    let mut seen = vec![false; vox.len()];
    let mut stack = Vec::new();
    let mut out = Vec::new();
    for start in 0..vox.len() {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let mut members = Vec::new();
        while let Some(i) = stack.pop() {
            members.push(i);
            let (z, y, x) = vox[i].0;
            for n in [
                (z - 1, y, x),
                (z + 1, y, x),
                (z, y - 1, x),
                (z, y + 1, x),
                (z, y, x - 1),
                (z, y, x + 1),
            ] {
                if let Some(j) = find(n)
                    && !seen[j]
                    && vox[j].1 == vox[i].1
                {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        members.sort_unstable();
        out.push(
            members
                .into_iter()
                .map(|i| {
                    let (z, y, x) = vox[i].0;
                    (IVec3::new(x, y, z), vox[i].2)
                })
                .collect(),
        );
    }
    out
}

/// The brittle chunks of `b` for `job`: whole fracture cells for a
/// fracture material ([`fracture_chunks`]), else the Rosin-Rammler cells
/// of [`super::debris::chunks`].
pub(crate) fn chunks_of(
    b: &Broken,
    job: &DestroyJob,
    t: &PostTables,
    cells: &mut CellCache,
    budget: usize,
) -> Vec<Piece> {
    let seed = job.command.seed;
    match t.fracture_cell[b.material as usize] {
        0 => super::debris::chunks(b, job.tables.origin, seed, t, budget),
        s => {
            let (fseed, min) = (job.tables.fracture_seed, job.region.voxel_min());
            fracture_chunks(b, s, fseed, min, seed, t, cells, budget)
        }
    }
}

/// Brittle chunks of a fracture material's broken voxels: the
/// broken voxels grouped by fracture cell (edge `s`, world seed
/// `fracture_seed`; `region_min` is the global voxel of local zero), each
/// cell's 6-connected parts of at least [`ORPHAN_VOXELS`] voxels as
/// candidates, taken in hashed order (event `seed`) until they cover the
/// material's chunk fraction of the broken volume or `budget` runs out.
/// Rubble chunks are whole cells, so their faces are cell walls.
#[allow(clippy::too_many_arguments)] // one call site, plain values
pub(crate) fn fracture_chunks(
    b: &Broken,
    s: u16,
    fracture_seed: u32,
    region_min: IVec3,
    seed: u32,
    t: &PostTables,
    cells: &mut CellCache,
    budget: usize,
) -> Vec<Piece> {
    let fraction = t.chunk[b.material as usize].2;
    if budget == 0 || fraction <= 0.0 || b.voxels.is_empty() {
        return Vec::new();
    }
    let mut vox: Vec<((i32, i32, i32), Key, u8)> = by_brick(b.voxels)
        .into_iter()
        .map(|i| {
            let (v, m) = b.voxels[i];
            (zyx(v), cell_key(cells, fracture_seed, s, region_min + v), m)
        })
        .collect();
    vox.sort_unstable_by_key(|e| e.0);
    let mut cand: Vec<(u32, Vec<(IVec3, u8)>)> = components(&vox)
        .into_iter()
        .filter(|c| c.len() as u32 >= ORPHAN_VOXELS)
        .map(|c| {
            let f = c[0].0;
            (hash3(seed ^ CHUNK_SALT, f.x, f.y, f.z), c)
        })
        .collect();
    cand.sort_unstable_by(|a, b| (a.0, zyx(a.1[0].0)).cmp(&(b.0, zyx(b.1[0].0))));
    let want = fraction as f64 * b.voxels.len() as f64;
    let mut covered = 0.0;
    let mut out = Vec::new();
    for (i, (_, voxels)) in cand.into_iter().enumerate() {
        if covered >= want || out.len() >= budget {
            break;
        }
        covered += voxels.len() as f64;
        out.push(Piece {
            voxels,
            key: i as u32,
            kind: DebrisKind::Chunk,
        });
    }
    out
}
