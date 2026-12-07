//! Fine-face neighbour batching against an independent full-link scan.

use super::*;
use crate::water::core::column::geom::CELL;
use crate::water::core::column::tile::{CELLS, tile_of};

fn indexed_face(
    f: &mut Flat,
    at: &mut ByCell,
    cells: &mut Vec<(i32, i32)>,
    cell: (i32, i32),
    z_axis: bool,
    neck: bool,
    y: (i32, i32),
) -> u32 {
    let i = f.links.len() as u32;
    let faces = FaceTable::new(vec![1; (y.1 - y.0) as usize]);
    cells.push(cell);
    let e = Face {
        a: 0,
        b: 1,
        z_axis,
        neck,
        src: Src::Tile(tile_of(glam::IVec3::new(cell.0, 0, cell.1)), i),
        y_lo: y.0,
        faces: &faces,
        cell,
    };
    if !neck {
        at.push(cell, z_axis, i);
    }
    f.links.push(link(&e));
    i
}

/// Independent full-link scan in original link order, including the
/// axis requirement.
fn scanned_besides(f: &Flat, cells: &[(i32, i32)], i: usize) -> [u32; 2] {
    let l = &f.links[i];
    if l.neck {
        return [NONE; 2];
    }
    let (x, z) = cells[i];
    let near = if l.kind == Kind::Z {
        [(x - CELL, z), (x + CELL, z)]
    } else {
        [(x, z - CELL), (x, z + CELL)]
    };
    near.map(|cell| {
        f.links
            .iter()
            .enumerate()
            .find(|(j, other)| {
                !other.neck
                    && other.kind == l.kind
                    && cells[*j] == cell
                    && other.y_lo < l.y_lo + l.len as i32
                    && l.y_lo < other.y_lo + other.len as i32
            })
            .map_or(NONE, |(j, _)| j as u32)
    })
}

fn check_indexed_besides(f: &mut Flat, at: &mut ByCell, cells: &[(i32, i32)]) {
    let expected: Vec<_> = (0..f.links.len())
        .map(|i| scanned_besides(f, cells, i))
        .collect();
    at.sort();
    at.fine_besides(&mut f.links, true);
    for (i, (link, expected)) in f.links.iter().zip(expected).enumerate() {
        assert_eq!(link.beside, expected, "link {i} cell {:?}", cells[i]);
    }
}

#[test]
fn batched_fine_besides_cross_tile_edges_and_negative_coordinates() {
    let mut f = Flat::default();
    let mut at = ByCell::default();
    let mut cells = Vec::new();
    // A four-tile negative-coordinate square and an isolated tile:
    // internal edges, missing neighbours and all four corners.
    for k in [(-2, -2), (-2, -1), (-1, -2), (-1, -1), (0, 0)] {
        for c in 0..CELLS as u8 {
            let (x, z) = origin(k, c);
            for z_axis in [false, true] {
                for y in [(0, 3), (3, 7), (9, 11)] {
                    indexed_face(&mut f, &mut at, &mut cells, (x, z), z_axis, false, y);
                }
            }
        }
    }
    check_indexed_besides(&mut f, &mut at, &cells);
}

#[test]
fn batched_fine_besides_keep_the_first_overlapping_link() {
    let mut f = Flat::default();
    let mut at = ByCell::default();
    let mut cells = Vec::new();
    let source = indexed_face(&mut f, &mut at, &mut cells, (0, 0), false, false, (0, 4));
    // Necks are absent from the index. Merely touching an endpoint
    // does not overlap; among the final two, the first link wins.
    indexed_face(&mut f, &mut at, &mut cells, (0, -CELL), false, true, (0, 4));
    indexed_face(
        &mut f,
        &mut at,
        &mut cells,
        (0, -CELL),
        false,
        false,
        (-5, 0),
    );
    indexed_face(
        &mut f,
        &mut at,
        &mut cells,
        (0, -CELL),
        false,
        false,
        (4, 8),
    );
    let first = indexed_face(
        &mut f,
        &mut at,
        &mut cells,
        (0, -CELL),
        false,
        false,
        (1, 3),
    );
    indexed_face(
        &mut f,
        &mut at,
        &mut cells,
        (0, -CELL),
        false,
        false,
        (0, 4),
    );
    check_indexed_besides(&mut f, &mut at, &cells);
    assert_eq!(f.links[source as usize].beside, [first, NONE]);
}
