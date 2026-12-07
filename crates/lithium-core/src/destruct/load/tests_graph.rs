//! The mask-based seam graph against a voxel-by-voxel reference on
//! random structures: the same pieces in the same order, the same
//! grounded pieces, the same edges.

use std::collections::HashMap;

use glam::IVec3;

use super::graph::{ABOVE, BELOW, Graph, SIDE};
use super::{Limits, tests};
use crate::command::CommandKind;
use crate::consts::{VOXELS_PER_METER, brick_coord};
use crate::edit::Edit;
use crate::place::{Overlap, PlacePose};
use crate::testutil::Rng;
use crate::testutil::mat::STONE;
use crate::{FixedEdit, World};

/// What a voxel is, read voxel by voxel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Piece(u8),
    Joint,
    Ground,
    Open,
}

fn kind(w: &World, l: &Limits, v: IVec3) -> K {
    let b = w.structure(v);
    let m = w.get_voxel(0, v);
    if b.is_built() && b.colour() != 0 {
        K::Piece(b.colour())
    } else if b.is_built() && l.mortar[m as usize] {
        K::Joint
    } else if l.supports[m as usize] {
        K::Ground
    } else {
        K::Open
    }
}

/// Pieces (by the graph's numbering rule), grounded flags and edges.
type Reference = (Vec<bool>, Vec<(u32, u32, u8)>);

fn reference(w: &World, l: &Limits) -> Reference {
    let mut keys: Vec<IVec3> = w.structure_layer.iter().map(|(k, _)| k).collect();
    keys.sort_unstable_by_key(|v| (v.z, v.y, v.x));
    let mut id: HashMap<IVec3, u32> = HashMap::new();
    let mut voxels: Vec<Vec<IVec3>> = Vec::new();
    for k in &keys {
        for vi in 0..512 {
            let v = *k * 8 + brick_coord(vi).as_ivec3();
            let K::Piece(c) = kind(w, l, v) else {
                continue;
            };
            if id.contains_key(&v) {
                continue;
            }
            let n = voxels.len() as u32;
            let mut stack = vec![v];
            let mut list = Vec::new();
            id.insert(v, n);
            while let Some(u) = stack.pop() {
                list.push(u);
                for d in super::graph::FACES {
                    let x = u + d;
                    if !id.contains_key(&x) && kind(w, l, x) == K::Piece(c) {
                        id.insert(x, n);
                        stack.push(x);
                    }
                }
            }
            voxels.push(list);
        }
    }
    let mut grounded = vec![false; voxels.len()];
    let mut edges = Vec::new();
    for (p, list) in voxels.iter().enumerate() {
        for &v in list {
            for (f, d) in super::graph::FACES.iter().enumerate() {
                let mut u = v;
                for step in 0..3 {
                    u += *d;
                    match kind(w, l, u) {
                        K::Ground => {
                            grounded[p] = true;
                            break;
                        }
                        K::Piece(_) => {
                            let q = id[&u];
                            if f % 2 == 1 && q != p as u32 {
                                let (lo, hi) = (p.min(q as usize) as u32, p.max(q as usize) as u32);
                                let flags = if f != 3 {
                                    SIDE
                                } else if (p as u32) < q {
                                    ABOVE
                                } else {
                                    BELOW
                                };
                                edges.push((lo, hi, flags));
                            }
                            break;
                        }
                        K::Joint if step < 2 => {}
                        K::Joint | K::Open => break,
                    }
                }
            }
        }
    }
    edges.sort_unstable();
    let mut merged: Vec<(u32, u32, u8)> = Vec::new();
    for e in edges {
        match merged.last_mut() {
            Some(m) if m.0 == e.0 && m.1 == e.1 => m.2 |= e.2,
            _ => merged.push(e),
        }
    }
    (grounded, merged)
}

#[test]
fn the_graph_matches_a_voxel_by_voxel_reference() {
    for seed in 0..12u64 {
        let mut w = tests::world();
        let mut rng = Rng(seed);
        let m = VOXELS_PER_METER as f64;
        for i in 0..14 {
            let at = IVec3::new(
                (rng.next_u64() % 80) as i32 - 40,
                (rng.next_u64() % 24) as i32,
                (rng.next_u64() % 80) as i32 - 40,
            );
            if i % 5 == 4 {
                // A brush: ground in the air, or a cut through pieces.
                let size = IVec3::new(6, 6, 6);
                let material = if rng.next_u64().is_multiple_of(2) {
                    STONE
                } else {
                    0
                };
                let e = Edit::Box {
                    min: at.as_dvec3() / m,
                    max: (at + size).as_dvec3() / m,
                    material,
                };
                w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)))
                    .expect("brush");
                continue;
            }
            let (name, extent) = if rng.next_u64().is_multiple_of(3) {
                ("floor", [16 + (rng.next_u64() % 24) as i32, 3, 0])
            } else {
                (
                    "wall",
                    [
                        1 + (rng.next_u64() % 4) as i32,
                        1 + (rng.next_u64() % 3) as i32,
                        0,
                    ],
                )
            };
            let yaw = match rng.next_u64() % 3 {
                0 => 0,
                1 => 16384,
                _ => (rng.next_u64() & 0xFFFF) as u16,
            };
            let pose = PlacePose {
                anchor: at.as_i64vec3() * 256,
                yaw,
            };
            let mut c = w.patterns.command(name, pose, extent).expect("pattern");
            c.serial = w.allocate_placement_serial();
            c.overlap = Overlap::FillAir;
            // Colour exhaustion refuses some; that is fine.
            let _ = w.issue(CommandKind::Place(c));
        }
        let l = Limits::new(&w.materials);
        let mut keys: Vec<IVec3> = w.structure_layer.iter().map(|(k, _)| k).collect();
        keys.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        let g = Graph::build(super::Source::of(&w), &keys, &l).expect("small enough");
        let (grounded, edges) = reference(&w, &l);
        assert_eq!(g.pieces.len(), grounded.len(), "seed {seed}");
        assert!(
            g.pieces.len() > 10,
            "seed {seed}: {} pieces",
            g.pieces.len()
        );
        let got: Vec<bool> = g.pieces.iter().map(|p| p.grounded).collect();
        assert_eq!(got, grounded, "seed {seed}");
        assert_eq!(g.edges(), edges, "seed {seed}");
    }
}

/// The page-by-page seed search finds a seed in exactly the boxes the
/// brick-by-brick scan does: around a placed wall and floor, boxes
/// anywhere from inside to beside to far from them.
#[test]
fn a_seed_is_found_where_the_brick_scan_finds_one() {
    use super::graph::{any_seed, seed_bricks};
    use super::source::Source;
    let mut w = tests::world();
    let mut h = crate::EditHistory::new(1 << 20);
    let c = tests::command(&mut w, "wall", IVec3::new(3, 0, 5), [2, 2, 0]);
    h.place(&mut w, &c, &[]).expect("wall");
    let c = tests::command(&mut w, "floor", IVec3::new(40, 0, 30), [3, 1, 0]);
    h.place(&mut w, &c, &[]).expect("floor");
    // A natural page (not built) near the wall: a page without a seed.
    w.set_structure(IVec3::new(60, -2, 60), crate::attr::StructureByte(3))
        .expect("a page");
    let limits = Limits::new(&w.materials);
    let src = Source::of(&w);
    let mut rng = Rng(11);
    let (mut found, mut none) = (0, 0);
    for _ in 0..400 {
        let mut at = || (rng.next_u64() % 16) as i32 - 4;
        let lo = IVec3::new(at(), at() / 2, at());
        let size = IVec3::new(at().abs(), at().abs(), at().abs());
        let hi = lo + size;
        let want = !seed_bricks(src, lo, hi, &limits).is_empty();
        assert_eq!(any_seed(src, lo, hi, &limits), want, "box {lo}..={hi}");
        if want {
            found += 1;
        } else {
            none += 1;
        }
    }
    assert!(
        found > 20 && none > 20,
        "{found} boxes with a seed, {none} without"
    );
}

/// The grid of a box's pages keeps the keys the page lookups keep, close
/// together or scattered.
#[test]
fn near_pages_by_grid_match_the_page_lookups() {
    use super::graph::{near_page, retain_near_pages};
    let mut w = tests::world();
    let mut h = crate::EditHistory::new(1 << 20);
    let c = tests::command(&mut w, "wall", IVec3::new(3, 0, 5), [2, 2, 0]);
    h.place(&mut w, &c, &[]).expect("wall");
    let mut rng = Rng(5);
    for spread in [6u64, 40] {
        let mut keys: Vec<IVec3> = (0..300)
            .map(|_| {
                let mut at = || (rng.next_u64() % spread) as i32 - 2;
                IVec3::new(at(), at() / 4, at())
            })
            .collect();
        keys.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        keys.dedup();
        let want: Vec<IVec3> = keys.iter().copied().filter(|&k| near_page(&w, k)).collect();
        retain_near_pages(&w, &mut keys);
        assert_eq!(keys, want, "spread {spread}");
        assert!(!want.is_empty());
    }
}

/// A brick holds structure by the word-wise tests exactly when a voxel's
/// byte and material make it a piece or a joint, on a wall's bricks and
/// on bricks with random bytes over stone, mortar and air.
#[test]
fn holding_structure_by_words_matches_the_voxel_rule() {
    use super::graph::{brick_materials, holds};
    use super::source::Source;
    use crate::attr::StructureByte;
    use crate::testutil::mat::MORTAR;
    let mut w = tests::world();
    let mut h = crate::EditHistory::new(1 << 20);
    let c = tests::command(&mut w, "wall", IVec3::new(3, 0, 5), [2, 2, 0]);
    h.place(&mut w, &c, &[]).expect("wall");
    let mut rng = Rng(3);
    for _ in 0..3000 {
        let v = IVec3::new(
            (rng.next_u64() % 64) as i32 + 64,
            (rng.next_u64() % 16) as i32 - 8,
            (rng.next_u64() % 64) as i32,
        );
        // Mortar in every other column of bricks; bytes by brick: natural,
        // built without a colour, or anything.
        if (v.z >> 3) % 2 == 0 && rng.next_u64().is_multiple_of(4) && w.get_voxel(0, v) != 0 {
            w.set_voxel(0, v, MORTAR).expect("mortar");
        }
        let r = rng.next_u64() as u8;
        let byte = match (v.x >> 3) % 3 {
            0 => r & 0x0f,
            1 => StructureByte::BUILT | (r & 0x0f),
            _ => r,
        };
        let _ = w.set_structure(v, StructureByte(byte));
    }
    let limits = Limits::new(&w.materials);
    let src = Source::of(&w);
    let (mut yes, mut no) = (0, 0);
    let pages: Vec<IVec3> = w.structure_layer.iter().map(|(k, _)| k).collect();
    for gb in pages {
        let page = *w.structure_layer.page(gb).expect("a page");
        let mats = brick_materials(&w, gb);
        let want = page.iter().zip(&mats).any(|(&b, &m)| {
            let b = StructureByte(b);
            b.is_built() && (b.colour() != 0 || limits.mortar[m as usize])
        });
        assert_eq!(src.holds_structure(gb, &limits), want, "brick {gb}");
        assert_eq!(holds(&page, &mats, &limits), want, "brick {gb}");
        if want {
            yes += 1;
        } else {
            no += 1;
        }
    }
    assert!(yes > 5 && no > 0, "{yes} holding, {no} not");
}
