//! Span builds against the layer-by-layer reference, and the geometry's
//! tables, faces and necks on small cells.

use super::*;

/// Reference layer-by-layer span build that the
/// shared parts and bulk runs must match.
fn layer_parts_ref(open: &[u16], flat: &mut Vec<u16>, range: &mut Vec<(u32, u32)>) {
    flat.clear();
    range.clear();
    range.resize(open.len(), (0, 0));
    let mut comps = [0u16; 16];
    let mut necks = 0;
    for i in (1..open.len()).rev() {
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

fn spans_ref(open: &[u16], body: &[u16], y0: i32) -> Vec<SpanGeom> {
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
    layer_parts_ref(open, &mut flat, &mut range);
    for i in 1..open.len() {
        let y = y0 + i as i32 - 1;
        let (po, pn) = (range[i].0 as usize, range[i].1 as usize);
        comps[..pn].copy_from_slice(&flat[po..po + pn]);
        let n = pn;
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

/// Shared parts of alike layers and runs extended in bulk build the same
/// spans as the layer-by-layer build, over random cells of tall runs,
/// ledges, necks and owned water.
#[test]
fn runs_build_the_same_spans() {
    let mut random = 0x2190_0000_dead_beefu64;
    let mut next = move || {
        random = random
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (random >> 33) as u32
    };
    for case in 0..4000 {
        let len = 2 + (next() % 120) as usize;
        let mut open = Vec::with_capacity(len);
        let mut body = Vec::with_capacity(len);
        let pool: Vec<u16> = (0..1 + next() % 4)
            .map(|_| match next() % 5 {
                0 => 0,
                1 => u16::MAX,
                _ => next() as u16 & next() as u16 | next() as u16 & 0x0ff0,
            })
            .collect();
        while open.len() < len {
            let m = pool[(next() as usize) % pool.len()];
            let b = if next() % 6 == 0 {
                !m & next() as u16
            } else {
                0
            };
            for _ in 0..1 + next() % 12 {
                open.push(m);
                body.push(b);
            }
        }
        open.truncate(len);
        body.truncate(len);
        let y0 = (next() % 64) as i32 - 32;
        assert!(
            spans(&open, &body, y0) == spans_ref(&open, &body, y0),
            "case {case}: {open:?} {body:?}"
        );
    }
}

/// Masks for layers `y0 - 1 ..`: `rows[i]` per layer.
fn build(rows: &[u16]) -> Vec<SpanGeom> {
    let body = vec![0u16; rows.len()];
    spans(rows, &body, 0)
}

/// The search from any start finds the slice's partition point.
#[test]
fn a_search_from_any_layer_finds_the_partition_point() {
    let mut seed = 7u64;
    let mut next = |m: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % m
    };
    for _ in 0..200 {
        let n = 1 + next(40) as usize;
        let mut cum = vec![0i64];
        for _ in 0..n {
            let last = *cum.last().unwrap();
            cum.push(last + next(3) as i64 * 5);
        }
        for v in 1..=cum[n] + 6 {
            let want = cum.partition_point(|&c| c < v);
            for h in 0..=n {
                assert_eq!(gallop(&cum, v, h), want, "{cum:?} {v} {h}");
            }
        }
    }
}

#[test]
fn an_open_cell_on_a_floor_is_one_span_with_exact_tables() {
    let mut rows = vec![0u16];
    rows.extend([0xFFFF; 8]);
    let s = build(&rows);
    assert_eq!(s.len(), 1);
    assert_eq!((s[0].floor, s[0].top(), s[0].open_above), (0, 8, true));
    for v in [0, 1, 15, 16, 17, 16 * F, 16 * F + 5, 100 * F] {
        let l = s[0].level_of(v);
        assert!(s[0].volume_at(l) <= v && v - s[0].volume_at(l) < 16, "{v}");
    }
    assert_eq!(s[0].level_of(16 * F * 3), 3 * F);
}

#[test]
fn water_under_a_lid_has_a_free_surface_until_it_reaches_it() {
    // Two layers under a lid over half the cell's top layer.
    let s = build(&[0, 0xFFFF, 0x00FF, 0]);
    assert_eq!(s.len(), 1);
    assert!(!s[0].open_above);
    assert!(!s[0].free_at(0), "dry");
    assert!(s[0].free_at(F / 2) && s[0].free_at(F), "room over layer 0");
    assert!(!s[0].free_at(F + 1) && !s[0].free_at(2 * F), "at the lid");
    let open = build(&[0, 0xFFFF, 0xFFFF]);
    assert!(open[0].open_above && open[0].free_at(5 * F));
}

#[test]
fn a_wall_standing_on_the_floor_splits_the_cell_until_its_top() {
    // sx 1 is a wall for layers 0..4, open above.
    let wall: u16 = !0x2222;
    let mut rows = vec![0u16];
    rows.extend([wall; 4]);
    rows.extend([0xFFFF; 4]);
    let s = build(&rows);
    assert_eq!(s.len(), 3);
    assert_eq!((s[0].floor, s[0].top()), (0, 4));
    assert_eq!((s[1].floor, s[1].top()), (0, 4));
    assert_eq!(s[0].parent, Some(2));
    assert_eq!(s[1].parent, Some(2));
    assert_eq!((s[2].floor, s[2].open_above), (4, true));
    assert_eq!(s[0].capacity() + s[1].capacity(), 12 * 4 * F);
}

#[test]
fn a_hole_through_a_thin_wall_is_a_neck_between_two_spans() {
    // A wall at sx 2 standing on a floor, a hole through it at sz 0 of
    // layer 0; sx 3 open down through the window's bottom (a pit beside the
    // wall).
    let wall: u16 = !0x4444;
    let mut rows = vec![0x8888u16];
    rows.push(wall | 0x0004);
    rows.extend([wall; 6]);
    let s = build(&rows);
    assert_eq!(s.len(), 2, "{s:?}");
    let pool = s.iter().position(|g| g.has(0, 0)).expect("the pool side");
    let out = 1 - pool;
    assert!(s[out].open_below && !s[pool].open_below);
    assert_eq!(s[pool].count_at(0) + s[out].count_at(0), 13);
    assert_eq!((s[pool].parent, s[out].parent), (None, None));
    let (y, faces, z_axis, plus) = neck(&s[pool], &s[out]).expect("a neck");
    assert_eq!((y, faces, z_axis, plus), (0, vec![1], false, true));
    // Without the hole the wall keeps the sides apart: no neck.
    let mut rows = vec![0x8888u16];
    rows.extend([wall; 7]);
    let s = build(&rows);
    assert_eq!(s.len(), 2);
    assert_eq!(neck(&s[0], &s[1]), None);
    // A wall hanging over a gap the full cell wide (a baffle): the
    // gap is the neck, four faces a layer down to the floor.
    let mut rows = vec![0u16];
    rows.extend([0xFFFF; 2]);
    rows.extend([wall; 4]);
    let s = build(&rows);
    assert_eq!(s.len(), 2);
    let (y, faces, z_axis, _) = neck(&s[0], &s[1]).expect("a neck");
    assert_eq!((y, faces, z_axis), (0, vec![4, 4], false));
}

#[test]
fn a_pillar_in_a_pool_keeps_one_span() {
    let ring: u16 = !0x0660;
    let mut rows = vec![0u16, 0xFFFF];
    rows.extend([ring; 4]);
    let s = build(&rows);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].count_at(1), 12);
}

#[test]
fn a_ledge_high_over_the_span_below_starts_a_span_over_it() {
    // A tower's face cuts the cell at sx 0: the pit (sx 1-3) is open from
    // layer 0, the opening in the tower (sx 0) from layer 144 (9 m).
    let pit: u16 = !0x1111;
    let mut rows = vec![0u16];
    rows.extend([pit; 144]);
    rows.extend([0xFFFF; 4]);
    let s = build(&rows);
    assert_eq!(s.len(), 2);
    assert_eq!((s[0].floor, s[0].top(), s[0].open_above), (0, 144, false));
    assert_eq!(s[0].parent, Some(1));
    assert_eq!((s[1].floor, s[1].open_above), (144, true));
    assert_eq!(s[1].count_at(144), 16);
    // A step of a few voxels stays one span.
    let mut rows = vec![0u16];
    rows.extend([pit; LEDGE_DROP as usize]);
    rows.extend([0xFFFF; 4]);
    assert_eq!(build(&rows).len(), 1);
}

#[test]
fn faces_count_the_shared_open_faces_per_layer() {
    let mut rows = vec![0u16];
    rows.extend([0xFFFF; 4]);
    let a = build(&rows);
    // b: only sz 2 open on its low-x side at layers 1 and 2.
    let mut rb = vec![0u16, 0];
    rb.extend([0x0100 | 0x0EEE; 2]);
    rb.push(0x0EEE);
    let b = build(&rb);
    let (y, c) = face(&a[0], &b[0], false).expect("a face");
    assert_eq!((y, c.clone()), (1, vec![1, 1]));
    for (p, q) in [(&a[0], &b[0]), (&b[0], &a[0])] {
        for z_axis in [false, true] {
            assert_eq!(face_floor(p, q, z_axis), face(p, q, z_axis).map(|f| f.0));
        }
    }
    assert_eq!(
        area(
            y,
            &crate::water::core::column::faces::FaceTable::new(c),
            2 * F + 512
        ),
        (F + 512, 1)
    );
}
