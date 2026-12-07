//! Drawing structures into a chunk (generation-math §13): the ground
//! edits of their footprints on the chunk's columns, and their weathered
//! primitives as voxels, each tested at its voxel centre in metres.

use std::sync::Arc;

use glam::{IVec2, IVec3, Vec3};
use lithium_core::materials::AIR;

use super::StructureSet;
use super::decay::{ColumnDecay, Decay};
use super::place::Structure;
use super::shape::{Class, LUMP, Shape};
use crate::builder::ChunkBuilder;
use crate::hash::{hash3, unit};
use crate::terrain::columns::{ColumnGrid, MARGIN, SIDE};

/// Apply the footprints' ground edits of `structures` to `cols` (the
/// columns of a box at voxel size `vs`), and thin the grass inside their
/// footprints by age (weeds in the floors of the old ones).
pub fn edit_columns(structures: &[Arc<Structure>], cols: &mut ColumnGrid, vs: f32) {
    for s in structures {
        let (a, b) = (s.clear_lo, s.clear_hi);
        if !a.is_finite() {
            continue;
        }
        let i0 = ((a / vs).floor().as_ivec2() - cols.origin).max(IVec2::ZERO);
        let i1 = ((b / vs).floor().as_ivec2() - cols.origin).min(IVec2::splat(SIDE - 1));
        for iz in i0.y..=i1.y {
            for ix in i0.x..=i1.x {
                let g = cols.origin + IVec2::new(ix, iz);
                let (x, z) = ((g.x as f32 + 0.5) * vs, (g.y as f32 + 0.5) * vs);
                let c = cols.at_mut(ix - MARGIN, iz - MARGIN);
                c.h = s.edit(x, z, c.h);
                let p = glam::Vec2::new(x, z);
                if s.footprints.iter().any(|f| f.distance(p) <= 0.0) {
                    let a = s.decay.age;
                    c.grass *= 0.2 + 0.4 * a;
                    c.flora.flowers *= 0.3 + 0.7 * a;
                    // A floor that still stands lets only weeds through
                    // its cracks.
                    let col = s.decay.column(x, z);
                    let paved = s.prims.iter().any(|q| {
                        q.class == Class::Floor && {
                            let (lo, hi) = q.bounds();
                            x >= lo.x
                                && x < hi.x
                                && z >= lo.z
                                && z < hi.z
                                && !Decay::floor_hole(s.age(q.member), &col)
                        }
                    });
                    if paved {
                        c.grass *= 0.06;
                        c.flora.flowers = 0.0;
                    }
                }
            }
        }
    }
}

/// The ground at `(x, z)` with the edits of the structures near it
/// applied to the natural ground `h` (the point query behind
/// `GeneratorPipeline::height_at`).
pub fn edit_point(set: &StructureSet, t: &crate::terrain::Terrain, x: f32, z: f32, h: f32) -> f32 {
    let mut near = Vec::new();
    let p = Vec3::new(x, f32::NEG_INFINITY, z);
    let q = Vec3::new(x, f32::INFINITY, z);
    set.structures_in_box(t, p, q, 0.0, &mut near);
    near.iter().fold(h, |h, s| s.edit(x, z, h))
}

/// Per-chunk scratch of the structures' fill.
#[derive(Debug, Default)]
pub struct FillScratch {
    cols: Vec<ColumnDecay>,
    /// The box's natural cave air (one bit a voxel), taken before any
    /// structure draws, so buried parts leave caves open but not their
    /// own carved rooms.
    caves: Vec<u64>,
}

/// What [`fill`] draws with.
pub struct FillCx<'a> {
    /// The set (palettes).
    pub set: &'a StructureSet,
    /// The box's columns (the ground, for buried walls).
    pub cols: &'a ColumnGrid,
    /// The box's minimum voxel.
    pub base: IVec3,
    /// Voxel edge, metres.
    pub vs: f32,
}

/// Draw `structures` into the box.
pub fn fill(
    cx: &FillCx<'_>,
    structures: &[Arc<Structure>],
    scratch: &mut FillScratch,
    out: &mut ChunkBuilder,
) {
    let (base, vs) = (cx.base, cx.vs);
    let box_lo = base.as_vec3() * vs;
    let box_hi = (base + 64).as_vec3() * vs;
    let breach = structures.iter().any(|s| {
        s.lo.cmple(box_hi).all() && s.hi.cmpge(box_lo).all() && s.prims.iter().any(|p| p.breach)
    });
    scratch.caves.clear();
    if breach {
        scratch.caves.resize(64 * 64 * 64 / 64, 0);
        for z in 0..64u32 {
            for x in 0..64u32 {
                let ground = cx.cols.at(x as i32, z as i32).h;
                for y in 0..64u32 {
                    if ((base.y + y as i32) as f32 + 0.5) * vs >= ground {
                        break;
                    }
                    if out.get(x, y, z) == AIR {
                        let i = (x + y * 64 + z * 4096) as usize;
                        scratch.caves[i / 64] |= 1 << (i % 64);
                    }
                }
            }
        }
    }
    for s in structures {
        if s.lo.cmpgt(box_hi).any() || s.hi.cmplt(box_lo).any() {
            continue;
        }
        // The structure's columns in the box.
        let v0 = ((s.lo / vs).floor().as_ivec3() - base).max(IVec3::ZERO);
        let v1 = ((s.hi / vs).floor().as_ivec3() - base).min(IVec3::splat(63));
        let w = (v1.x - v0.x + 1) as usize;
        scratch.cols.clear();
        for lz in v0.z..=v1.z {
            for lx in v0.x..=v1.x {
                let x = ((base.x + lx) as f32 + 0.5) * vs;
                let z = ((base.z + lz) as f32 + 0.5) * vs;
                scratch.cols.push(s.decay.column(x, z));
            }
        }
        let set = &cx.set.sets[s.set as usize];
        let rubble_role = set.role_index("rubble");
        let moss = set.role_index("moss");
        let vine = set.role_index("vine");
        for p in &s.prims {
            let (a, b) = p.bounds();
            let p0 = ((a / vs).floor().as_ivec3() - base).max(v0);
            let p1 = ((b / vs).floor().as_ivec3() - base).min(v1);
            if p0.cmpgt(p1).any() {
                continue;
            }
            let m = &s.members[p.member as usize];
            let chain: &[u8] = if p.class == Class::Carve {
                &[]
            } else {
                &set.chains[p.role as usize]
            };
            for lz in p0.z..=p1.z {
                for lx in p0.x..=p1.x {
                    let col = &scratch.cols[(lz - v0.z) as usize * w + (lx - v0.x) as usize];
                    let x = ((base.x + lx) as f32 + 0.5) * vs;
                    let z = ((base.z + lz) as f32 + 0.5) * vs;
                    let top = Decay::keep_top(m.age, m.h0, m.h1, col);
                    let gone = match p.class {
                        Class::Roof => Decay::skyline(m.age, col) < 0.97,
                        Class::Floor => Decay::floor_hole(m.age, col),
                        _ => false,
                    };
                    if gone {
                        continue;
                    }
                    let y0 = p0.y.max(0);
                    let y1 = if matches!(p.class, Class::Wall | Class::Thin) {
                        p1.y.min(((top / vs).ceil() as i32 - base.y - 1).max(-1))
                    } else {
                        p1.y
                    };
                    for ly in y0..=y1 {
                        let y = ((base.y + ly) as f32 + 0.5) * vs;
                        let wp = Vec3::new(x, y, z);
                        let q = p.xf.inverse(wp);
                        if !p.contains_local(q, wp)
                            || (matches!(p.class, Class::Wall | Class::Thin) && y >= top)
                        {
                            continue;
                        }
                        let (ux, uy, uz) = (lx as u32, ly as u32, lz as u32);
                        if p.class == Class::Carve {
                            out.set(ux, uy, uz, AIR);
                            continue;
                        }
                        let i = (ux + uy * 64 + uz * 4096) as usize;
                        if p.breach && scratch.caves[i / 64] & (1 << (i % 64)) != 0 {
                            continue;
                        }
                        let mat = match p.class {
                            Class::Wall => {
                                let edges = matches!(p.shape, Shape::Box | Shape::Arcade { .. });
                                let (dx, dz) = if edges {
                                    p.face_distances(q)
                                } else {
                                    (1.0, 1.0)
                                };
                                let dt = top - y;
                                if edges {
                                    let edge = second_least(dx, dz, dt);
                                    if s.decay.chipped(m.age, wp, edge) {
                                        continue;
                                    }
                                }
                                let skin = vs.max(0.07);
                                if let Some(mi) = moss
                                    && dt < vs.max(0.125)
                                    && s.decay.mossy(m.age, x, z)
                                {
                                    set.chains[mi][0]
                                } else if let Some(vi) = vine
                                    && edges
                                    && (dx < skin || dz < skin)
                                    && vine_at(s, m.age, p.member, dx < skin, q, top, m.h0, y)
                                {
                                    set.chains[vi][0]
                                } else {
                                    chain[s.decay.age_step(m.age, wp, chain.len())]
                                }
                            }
                            Class::Thin => {
                                if s.decay.thin_failed(m.age, wp) {
                                    continue;
                                }
                                chain[s.decay.age_step(m.age, wp, chain.len())]
                            }
                            Class::Rubble => {
                                let c = (wp / LUMP).floor().as_ivec3();
                                let u = unit(hash3(s.decay.seed ^ 0x9B, c.x, c.y, c.z));
                                match rubble_role {
                                    Some(r) if u < 0.3 => {
                                        let rc = &set.chains[r];
                                        rc[s.decay.age_step(m.age, wp, rc.len())]
                                    }
                                    // Mostly the wall's own stone.
                                    _ => {
                                        let k = (u - 0.3) / 0.7;
                                        chain[((k * k * chain.len() as f32) as usize)
                                            .min(chain.len() - 1)]
                                    }
                                }
                            }
                            _ => chain[s.decay.age_step(m.age, wp, chain.len())],
                        };
                        out.set(ux, uy, uz, mat);
                    }
                }
            }
        }
    }
}

/// The middle of three distances: how far a point is from the nearer of
/// the two faces that do not hold it (small at an edge).
#[inline]
fn second_least(a: f32, b: f32, c: f32) -> f32 {
    a.max(b).min(a.max(c)).min(b.max(c))
}

/// Whether a wall voxel on a face (an x face when `x_face`) at local `q`
/// is part of a vine strand hanging from the member's top.
#[inline]
#[allow(clippy::too_many_arguments)] // one voxel's inputs, all scalars
fn vine_at(
    s: &Structure,
    a: f32,
    member: u16,
    x_face: bool,
    q: Vec3,
    top: f32,
    h0: f32,
    y: f32,
) -> bool {
    let (face, u) = if x_face {
        (member as u32 * 2, q.z)
    } else {
        (member as u32 * 2 + 1, q.x)
    };
    let share = s.decay.vine(a, face, u);
    share > 0.0 && y > top - share * (top - h0).max(0.5)
}
