//! The pre-cache full relink oracle and cache invalidation regressions.

use super::layout::{BKey2, BLink};
use super::tile::{TKey, Tile, cell_of, sub_of, tile_of};
use crate::water::core::body::{Bodies, Outlet};
use glam::IVec3;
use std::collections::BTreeMap;

pub(super) fn reference(
    tiles: &BTreeMap<TKey, Tile>,
    bodies: &Bodies,
    old: &BTreeMap<BKey2, BLink>,
) -> BTreeMap<BKey2, BLink> {
    let mut tables: BTreeMap<BKey2, BTreeMap<i32, u8>> = BTreeMap::new();
    // Per link, the outlets of its lowest row (its lip).
    let mut lips: BTreeMap<BKey2, (i32, Vec<&Outlet>)> = BTreeMap::new();
    // The outlets of a run with one key (a cell's span: a flood's film
    // bodies list 100,000 outlets, in key order) are gathered first and go
    // into the maps together: the counts and each key's lowest row in the
    // order found are what one outlet at a time gives.
    type Run<'o> = (BKey2, Vec<(i32, u8)>, (i32, Vec<&'o Outlet>));
    fn flush<'o>(
        run: Option<Run<'o>>,
        tables: &mut BTreeMap<BKey2, BTreeMap<i32, u8>>,
        lips: &mut BTreeMap<BKey2, (i32, Vec<&'o Outlet>)>,
    ) {
        let Some((key, rows, (y, outs))) = run else {
            return;
        };
        let t = tables.entry(key).or_default();
        for (y, n) in rows {
            *t.entry(y).or_default() += n;
        }
        let lip = lips.entry(key).or_insert((y, Vec::new()));
        if y < lip.0 {
            *lip = (y, Vec::new());
        }
        if y == lip.0 {
            lip.1.extend(outs);
        }
    }
    let mut at: Option<(TKey, Option<&super::tile::Tile>)> = None;
    for b in bodies.list.values() {
        let mut run: Option<Run<'_>> = None;
        for o in b.outlets() {
            let k = tile_of(o.open);
            if at.is_none_or(|a| a.0 != k) {
                at = Some((k, tiles.get(&k)));
            }
            let (c, bit) = (cell_of(o.open), sub_of(o.open));
            let Some(i) = at
                .and_then(|a| a.1)
                .and_then(|t| t.cells.get(c as usize))
                .and_then(|s| s.iter().position(|s| s.has(bit, o.open.y)))
            else {
                continue;
            };
            let (kind, y) = if o.open.y == o.cell.y {
                (0, o.open.y)
            } else {
                (1, o.cell.y)
            };
            let key = (b.id(), (k, c, i as u8), kind);
            if run.as_ref().is_none_or(|r| r.0 != key) {
                flush(run.take(), &mut tables, &mut lips);
                run = Some((key, Vec::new(), (y, Vec::new())));
            }
            if let Some((_, rows, lip)) = run.as_mut() {
                match rows.iter_mut().find(|r| r.0 == y) {
                    Some(r) => r.1 += 1,
                    None => rows.push((y, 1)),
                }
                if y < lip.0 {
                    *lip = (y, Vec::new());
                }
                if y == lip.0 {
                    lip.1.push(o);
                }
            }
        }
        flush(run, &mut tables, &mut lips);
    }
    let mut links = BTreeMap::new();
    for (key, rows) in tables {
        let (Some(&lo), Some(&hi)) = (rows.keys().next(), rows.keys().next_back()) else {
            continue;
        };
        let faces = crate::water::core::column::faces::FaceTable::new(
            (lo..=hi)
                .map(|y| rows.get(&y).copied().unwrap_or(0))
                .collect(),
        );
        let (flux, carry, area) = old
            .get(&key)
            .map_or((0, 0, (0, 0)), |l| (l.flux, l.carry, l.area));
        let (at, dir, over_sill) = lips
            .get(&key)
            .and_then(|(_, row)| row.get(row.len() / 2))
            .map_or((IVec3::ZERO, 4, false), |o| {
                let d = o.open - o.cell;
                let dir = match (d.x, d.z) {
                    (1, _) => 0,
                    (-1, _) => 1,
                    (_, 1) => 2,
                    (_, -1) => 3,
                    _ => 4,
                };
                let under = bodies.get(key.0).is_some_and(|b| b.owns(o.cell - IVec3::Y));
                (o.open, dir, under)
            });
        links.insert(
            key,
            BLink {
                y_lo: lo,
                faces,
                flux,
                carry,
                area,
                at,
                dir,
                over_sill,
            },
        );
    }
    links
}

pub(super) fn assert_links(actual: &BTreeMap<BKey2, BLink>, expected: &BTreeMap<BKey2, BLink>) {
    let actual: Vec<_> = actual
        .iter()
        .map(|(k, l)| {
            (
                k,
                l.y_lo,
                &l.faces,
                l.flux,
                l.carry,
                l.area,
                l.at,
                l.dir,
                l.over_sill,
            )
        })
        .collect();
    let expected: Vec<_> = expected
        .iter()
        .map(|(k, l)| {
            (
                k,
                l.y_lo,
                &l.faces,
                l.flux,
                l.carry,
                l.area,
                l.at,
                l.dir,
                l.over_sill,
            )
        })
        .collect();
    assert_eq!(
        actual, expected,
        "cached body links differ from the full relink"
    );
}

/// Stable bodies cost no outlet visits. A tile elsewhere leaves their
/// maps alone; rebuilt, removed and restored dependencies are revisited,
/// with carried momentum and lip selection checked by the full oracle.
#[test]
fn unchanged_body_links_skip_outlets_and_invalidate_locally() {
    use crate::water::core::tests::{T, v, water};
    use lithium_core::materials::AIR;

    let mut t = T::new(
        &[
            (v(-80, -16, -12), v(0, 0, 12), AIR),
            (v(-80, -16, -12), v(0, -4, 12), water()),
            (v(1, -24, -12), v(25, 0, 12), AIR),
        ],
        2,
    );
    // Keep the far lake still while only its edge tile is woken.
    t.core
        .fluids_mut()
        .of_mut(water())
        .expect("water")
        .params
        .wake_tiles = 0;
    t.tick();
    t.edit(v(0, -16, -4), v(1, -15, 4), AIR);
    for _ in 0..3 {
        t.tick();
    }
    let c = &mut t.core.columns;
    let bodies = &t.core.bodies;
    // Tick completion may refresh the body after the prepared solver's
    // links; perform the next preparation's geometry pass before testing.
    let mut rd = super::Reader::new(&t.w, water());
    for body in bodies.list.values() {
        for outlet in body.outlets() {
            if c.span_at(outlet.open).is_none() {
                c.reach(&mut rd, outlet.open);
            }
        }
    }
    c.rebuild(&t.w, water(), bodies, &mut t.core.ledger);
    c.link_bodies(bodies);
    let id = *c
        .blinks
        .keys()
        .next()
        .expect("the opened lake has body links");
    let id = id.0;
    let body = &bodies.list[&id];
    let outlet_count = body.outlets().len();
    assert!(outlet_count > 0);
    let count = c.link_outlets;
    c.link_bodies(bodies);
    assert_eq!(c.link_outlets, count, "unchanged outlets are not visited");
    assert!(
        !c.outlets_need_reach(body),
        "mapped outlets need no reach walk"
    );

    let unrelated = (10_000, -10_000);
    c.link_tiles.insert(unrelated);
    c.pending.insert(unrelated);
    assert!(!c.outlets_need_reach(body));
    c.link_bodies(bodies);
    assert_eq!(
        c.link_outlets, count,
        "an unrelated rebuild does not invalidate this body"
    );
    c.pending.remove(&unrelated);

    let tile = tile_of(body.outlets()[0].open);
    c.pending.insert(tile);
    assert!(
        c.outlets_need_reach(body),
        "pending geometry must be checked before rebuild"
    );
    c.pending.remove(&tile);
    c.link_tiles.insert(tile);
    for link in c.blinks.values_mut() {
        link.flux = -97;
        link.carry = 471;
        link.area = (61, 7);
    }
    c.link_bodies(bodies);
    assert!(c.link_outlets >= count + outlet_count);
    assert!(
        c.blinks
            .values()
            .all(|l| l.flux == -97 && l.carry == 471 && l.area == (61, 7))
    );

    let saved_tile = c.tiles.remove(&tile).expect("an outlet tile");
    c.link_tiles.insert(tile);
    assert!(
        c.outlets_need_reach(body),
        "a dropped tile must be reached again"
    );
    c.link_bodies(bodies);
    assert!(c.outlets_need_reach(body), "unmapped outlets keep probing");
    c.tiles.insert(tile, saved_tile);
    c.link_tiles.insert(tile);
    c.link_bodies(bodies);
    assert!(!c.outlets_need_reach(body));

    // The derived cache is empty after a load; saved momentum survives.
    c.body_links.clear();
    c.link_bodies(bodies);
    assert!(!c.blinks.is_empty());

    // Removal also clears links when the cache was discarded by a load.
    c.body_links.clear();
    t.core.bodies.list.clear();
    t.core.columns.link_bodies(&t.core.bodies);
    assert!(t.core.columns.blinks.is_empty());
}

#[test]
fn closed_pools_keep_no_link_cache_or_reach_work() {
    use crate::water::core::tests::{T, v, water};
    use lithium_core::materials::AIR;
    let mut t = T::new(
        &[
            (v(-12, -8, -12), v(12, 0, 12), AIR),
            (v(-12, -8, -12), v(12, -4, 12), water()),
        ],
        1,
    );
    t.tick();
    assert!(!t.core.bodies.list.is_empty());
    assert!(t.core.bodies.list.values().all(|b| b.outlets().is_empty()));
    t.core.columns.link_bodies(&t.core.bodies);
    assert!(t.core.columns.body_links.is_empty());
    assert_eq!(t.core.columns.link_outlets, 0);
    assert!(
        t.core
            .bodies
            .list
            .values()
            .all(|b| !t.core.columns.outlets_need_reach(b))
    );
}
