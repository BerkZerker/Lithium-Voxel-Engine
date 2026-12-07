//! Original full endpoint lookup oracle for snapshot scan optimizations.

use super::*;

pub(super) fn reference(columns: &Columns, sps: u32) -> Vec<SpanFlow> {
    let mut spans = Vec::new();
    let mut scratch_acc = Vec::new();
    let mut scratch_base = Vec::new();
    let (out, acc, base) = (&mut spans, &mut scratch_acc, &mut scratch_base);
    out.clear();
    acc.clear();
    base.clear();
    if columns.tiles.is_empty() {
        return spans;
    }
    // The first span of every cell, tile by tile in key order.
    let keys: Vec<TKey> = columns.tiles.keys().copied().collect();
    let mut n = 0u32;
    for t in columns.tiles.values() {
        for c in 0..tile::CELLS {
            base.push(n);
            n += t.cells.get(c).map_or(0, Vec::len) as u32;
        }
        base.push(n);
    }
    acc.resize(n as usize, [0; 4]);
    let index = |k: TKey, c: u8, i: u8| -> Option<usize> {
        let ti = keys.binary_search(&k).ok()?;
        Some((base[ti * 65 + c as usize] + i as u32) as usize)
    };
    for (ti, t) in columns.tiles.values().enumerate() {
        for l in &t.links {
            let Some(sa) = t
                .cells
                .get(l.a.0 as usize)
                .and_then(|c| c.get(l.a.1 as usize))
            else {
                continue;
            };
            let Some(sb) = columns
                .tiles
                .get(&l.b.0)
                .and_then(|o| o.cells.get(l.b.1 as usize))
                .and_then(|c| c.get(l.b.2 as usize))
            else {
                continue;
            };
            // A neck's jet is not its sides' surface flow.
            if l.neck || l.flux == 0 || (sa.volume == 0 && sb.volume == 0) {
                continue;
            }
            let (a, _) = super::super::geom::area(l.y_lo, &l.faces, sa.level.max(sb.level));
            if a <= 0 {
                continue;
            }
            let ia = (base[ti * 65 + l.a.0 as usize] + l.a.1 as u32) as usize;
            let Some(ib) = index(l.b.0, l.b.1, l.b.2) else {
                continue;
            };
            let o = if l.z_axis { 2 } else { 0 };
            for i in [ia, ib] {
                acc[i][o] += l.flux;
                acc[i][o + 1] += a;
            }
        }
    }
    // Voxels a substep to m/s: the substeps of a step, the steps of a
    // second, 16 voxels a metre.
    let scale = columns.work.substeps.max(1) as f32 * sps as f32 / 16.0;
    let mut i = 0usize;
    for (k, t) in &columns.tiles {
        for (c, spans) in t.cells.iter().enumerate() {
            for s in spans {
                let a = acc[i];
                i += 1;
                if s.volume <= 0 {
                    continue;
                }
                let u = |q: i64, area: i64| {
                    if area > 0 {
                        q as f32 / area as f32 * scale
                    } else {
                        0.0
                    }
                };
                out.push(SpanFlow {
                    tile: *k,
                    cell: c as u8,
                    floor: s.floor,
                    masks: s.masks.clone(),
                    level: s.level,
                    vel: super::capped([u(a[0], a[1]), u(a[2], a[3])], s.floor, s.level),
                });
            }
        }
    }
    spans
}

pub(super) fn assert_spans(actual: &[SpanFlow], expected: &[SpanFlow]) {
    assert_eq!(actual.len(), expected.len(), "snapshot span count");
    for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            (
                a.tile,
                a.cell,
                a.floor,
                &a.masks,
                a.level,
                a.vel.map(f32::to_bits)
            ),
            (
                b.tile,
                b.cell,
                b.floor,
                &b.masks,
                b.level,
                b.vel.map(f32::to_bits)
            ),
            "flow snapshot differs from full endpoint lookup at span {i}"
        );
    }
}

#[test]
fn snapshot_velocities_match_across_local_and_tile_boundary_faces() {
    use crate::water::core::column::tests::{T, stone, v};
    use crate::water::core::fluid::FluidParams;
    use lithium_core::materials::AIR;
    let params = FluidParams {
        rest_reach: 0,
        ..FluidParams::default()
    };
    let mut t = T::new(
        &[
            (v(-33, -32, -15), v(35, 0, 17), AIR),
            (v(1, -32, -15), v(2, 0, 17), stone()),
            (v(1, -32, 2), v(2, -31, 3), AIR),
        ],
        2,
        params,
    );
    t.pour(v(-33, -32, -15), v(1, -8, 17));
    let (mut local, mut boundary, mut neck) = (0, 0, 0);
    for round in 0..4 {
        t.run(2 + round * 4);
        for (&key, tile) in &t.c.tiles {
            for link in &tile.links {
                if link.neck {
                    neck += 1;
                } else if link.flux != 0 {
                    if link.b.0 == key {
                        local += 1;
                    } else {
                        boundary += 1;
                    }
                }
            }
        }
        for sps in [1, 30, 60] {
            let (mut spans, mut acc, mut base) = (Vec::new(), Vec::new(), Vec::new());
            // The production call compares every field and velocity bit
            // against the original lookup implementation under cfg(test).
            t.c.flow_into(sps, &mut spans, &mut acc, &mut base);
            assert!(!spans.is_empty());
        }
    }
    assert!(
        local > 0 && boundary > 0 && neck > 0,
        "local {local}, tile boundary {boundary}, neck {neck}"
    );
}
