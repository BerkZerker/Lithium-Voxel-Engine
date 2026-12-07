//! Incremental links from still bodies to column spans.
//!
//! A body's unchanged outlets keep their links and momentum. Rebuild only
//! after its outlet list changes or a tile containing an outlet changes.

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::Columns;
use super::layout::{BKey2, BLink};
use super::tile::{TKey, Tile, cell_of, sub_of, tile_of};
use crate::water::core::body::{Bodies, Body, Outlet};

/// Derived dependencies of one body's outlet-to-span mapping. Missing
/// outlets are included too, so building their tiles invalidates the map.
#[derive(Debug, Default)]
pub(super) struct Dependencies {
    revision: u64,
    tiles: BTreeSet<TKey>,
    unmapped: bool,
}

impl Dependencies {
    fn changed(&self, body: &Body, dirty: &BTreeSet<TKey>) -> bool {
        self.revision != body.outlets_revision()
            || (!dirty.is_empty() && self.tiles.iter().any(|k| dirty.contains(k)))
    }
}

impl Columns {
    /// Whether the outlet reach pass must examine this body again. A
    /// failed mapping keeps probing until a future build can place it.
    pub(super) fn outlets_need_reach(&self, body: &Body) -> bool {
        if body.outlets().is_empty() {
            return false;
        }
        self.body_links.get(&body.id()).is_none_or(|deps| {
            deps.unmapped
                || deps.changed(body, &self.link_tiles)
                || (!self.pending.is_empty() && deps.tiles.iter().any(|k| self.pending.contains(k)))
        })
    }

    /// Body links in stable key order; unchanged bodies keep their maps.
    pub(super) fn link_bodies(&mut self, bodies: &Bodies) {
        #[cfg(test)]
        let expected = super::body_links_tests::reference(&self.tiles, bodies, &self.blinks);

        // Restored links precede the derived cache. Discard saved bodies
        // that did not survive restoration before building dependencies.
        if self.body_links.is_empty() {
            let before = self.blinks.len();
            self.blinks.retain(|(id, _, _), _| {
                bodies.list.get(id).is_some_and(|b| !b.outlets().is_empty())
            });
            self.stale |= before != self.blinks.len();
        }
        let gone: Vec<u32> = self
            .body_links
            .keys()
            .filter(|id| !bodies.list.contains_key(id))
            .copied()
            .collect();
        for id in gone {
            self.body_links.remove(&id);
            self.stale |= !self.take_body_links(id).is_empty();
        }
        for body in bodies.list.values() {
            // Closed pools and rested puddles have no links. Keep no
            // cache allocation or persistent dependencies for them.
            if body.outlets().is_empty() {
                if self.body_links.remove(&body.id()).is_some() {
                    self.stale |= !self.take_body_links(body.id()).is_empty();
                }
                continue;
            }
            if self
                .body_links
                .get(&body.id())
                .is_some_and(|deps| !deps.changed(body, &self.link_tiles))
            {
                continue;
            }
            #[cfg(test)]
            {
                self.link_outlets += body.outlets().len();
            }
            let old = self.take_body_links(body.id());
            let (links, deps) = build(&self.tiles, body, &old);
            self.stale |= links.len() != old.len()
                || links
                    .iter()
                    .zip(&old)
                    .any(|((ka, a), (kb, b))| ka != kb || a.y_lo != b.y_lo || a.faces != b.faces);
            self.blinks.extend(links);
            self.body_links.insert(body.id(), deps);
        }
        self.link_tiles.clear();
        #[cfg(test)]
        super::body_links_tests::assert_links(&self.blinks, &expected);
    }

    /// Remove just this body's links, including keys remapped by rebuild.
    fn take_body_links(&mut self, id: u32) -> BTreeMap<BKey2, BLink> {
        let lo = (id, ((i32::MIN, i32::MIN), 0, 0), 0);
        let hi = (id, ((i32::MAX, i32::MAX), u8::MAX, u8::MAX), u8::MAX);
        let keys: Vec<BKey2> = self.blinks.range(lo..=hi).map(|(&k, _)| k).collect();
        keys.into_iter()
            .filter_map(|k| self.blinks.remove(&k).map(|link| (k, link)))
            .collect()
    }
}

/// The original outlet order sets the lowest-row median lip, even when
/// multiple runs contribute to one span. Keep it exactly when rebuilding.
fn build(
    tiles: &BTreeMap<TKey, Tile>,
    b: &Body,
    old: &BTreeMap<BKey2, BLink>,
) -> (BTreeMap<BKey2, BLink>, Dependencies) {
    let mut deps = Dependencies {
        revision: b.outlets_revision(),
        ..Dependencies::default()
    };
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
    {
        let mut run: Option<Run<'_>> = None;
        for o in b.outlets() {
            let k = tile_of(o.open);
            deps.tiles.insert(k);
            if at.is_none_or(|a| a.0 != k) {
                at = Some((k, tiles.get(&k)));
            }
            let (c, bit) = (cell_of(o.open), sub_of(o.open));
            let Some(i) = at
                .and_then(|a| a.1)
                .and_then(|t| t.cells.get(c as usize))
                .and_then(|s| s.iter().position(|s| s.has(bit, o.open.y)))
            else {
                deps.unmapped = true;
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
        let faces = super::faces::FaceTable::new(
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
                (o.open, dir, b.owns(o.cell - IVec3::Y))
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
    (links, deps)
}
