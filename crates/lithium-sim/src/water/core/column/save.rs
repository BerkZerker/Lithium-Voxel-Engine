//! The columns in a save (format 25): every tile's water, fluxes (with the
//! open area each ran through) and clocks, the body links and the solver's
//! carried counters, so a save does not snap moving water to bodies. A
//! load builds each tile again from the world over the saved window and
//! lays the state on in order.

use std::collections::BTreeSet;

use lithium_core::World;

use super::geom::SpanGeom;
use super::layout::BLink;
use super::tile::{self, TKey};
use super::{Columns, Reader};
use crate::water::Ledger;
use crate::water::core::body::Bodies;

/// A span's state as a save keeps it.
fn span_record(s: &SpanGeom) -> lithium_core::SpanRecord {
    lithium_core::SpanRecord {
        volume: s.volume,
        level: s.level,
        quiet: s.quiet,
        anchor: s.anchor,
        fed: s.fed,
    }
}

/// A save's span state onto `s`.
fn lay_span(s: &mut SpanGeom, sr: &lithium_core::SpanRecord) {
    s.volume = sr.volume;
    s.level = sr.level;
    s.quiet = sr.quiet;
    s.anchor = sr.anchor;
    s.fed = sr.fed;
}

/// A face's flow as a save keeps it.
fn face_record(flux: i64, carry: i64, area: (i64, u32)) -> lithium_core::FaceRecord {
    lithium_core::FaceRecord {
        flux,
        carry,
        area: area.0,
        width: area.1,
    }
}

impl Columns {
    /// Before a save: the tiles the world changed in (level 0 bricks
    /// `bricks`, and those pending) built again now, so a load, which
    /// builds every tile from the world, finds the same spans; the
    /// solver's form is built again at the next tick in either run.
    pub(crate) fn settle(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        bricks: &[glam::IVec3],
        ledger: &mut Ledger,
    ) {
        self.touch(bricks.iter().copied());
        self.rebuild(world, water, bodies, ledger);
        self.stale = true;
    }

    /// Tiles holding water, frozen ones too: where the columns' room is
    /// ([`Columns::held_in`]).
    pub(crate) fn held_tiles(&self) -> BTreeSet<TKey> {
        self.tiles
            .iter()
            .filter(|(_, t)| t.cells.iter().flatten().any(|s| s.volume > 0))
            .map(|(k, _)| *k)
            .collect()
    }

    /// What a save keeps of the columns (see the module docs). Every
    /// pending tile must have been built (the settle rebuilds them).
    pub(crate) fn record(&self) -> lithium_core::ColumnRecord {
        let mut r = lithium_core::ColumnRecord {
            substeps: self.work.substeps,
            look: self.look,
            ready: self.ready,
            full: self.full,
            wakes: self.wakes.clone(),
            ..Default::default()
        };
        for (k, t) in &self.tiles {
            r.tiles.push(lithium_core::ColumnTile {
                key: *k,
                frozen: t.frozen,
                dry: t.dry,
                bands: t.bands.clone(),
                spans: t.cells.iter().flatten().map(span_record).collect(),
                links: t
                    .links
                    .iter()
                    .map(|l| face_record(l.flux, l.carry, l.area))
                    .collect(),
            });
        }
        for (k, l) in &self.blinks {
            r.links.push(lithium_core::ColumnLink {
                body: k.0,
                tile: k.1.0,
                cell: k.1.1,
                span: k.1.2,
                kind: k.2,
                face: face_record(l.flux, l.carry, l.area),
            });
        }
        r
    }

    /// Take a save's columns (after [`Columns::clear`]): each tile built
    /// again from `world` over its saved window, its open voxels those
    /// neither solid nor still water (the bodies own every still voxel
    /// after a settle), its state laid on in order. A tile whose spans or
    /// faces no longer match the record (the world changed under it) is
    /// left out, its water booked displaced; the keys of those are
    /// returned (the caller thaws their baked flows).
    pub(crate) fn restore(
        &mut self,
        world: &World,
        water: u8,
        r: &lithium_core::ColumnRecord,
        ledger: &mut Ledger,
    ) -> BTreeSet<TKey> {
        self.body_links.clear();
        self.geometry_inputs.clear();
        self.touched_cols.clear();
        self.link_tiles.clear();
        let mut bad = BTreeSet::new();
        self.work.substeps = r.substeps;
        self.look = r.look;
        self.ready = r.ready;
        self.full = r.full;
        self.wakes = r.wakes.clone();
        let mut rd = Reader::new(world, water);
        let owned = |gb: glam::IVec3| crate::water::core::body::flood::read(world, water, gb).water;
        let lost = |ft: &lithium_core::ColumnTile| ft.spans.iter().map(|s| s.volume).sum::<i64>();
        for ft in &r.tiles {
            let mut cells = tile::build_bands(&mut rd, &owned, ft.key, &ft.bands);
            super::soak::floor_soak(world, &self.porous, self.dries, ft.key, &mut cells);
            let n: usize = cells.iter().map(Vec::len).sum();
            if n != ft.spans.len() {
                bad.insert(ft.key);
                ledger.displaced += lost(ft);
                continue;
            }
            for (s, sr) in cells.iter_mut().flatten().zip(&ft.spans) {
                lay_span(s, sr);
            }
            self.tiles.insert(
                ft.key,
                tile::Tile {
                    bands: ft.bands.clone(),
                    cells,
                    links: Vec::new(),
                    dry: ft.dry,
                    frozen: ft.frozen,
                },
            );
        }
        for ft in &r.tiles {
            if bad.contains(&ft.key) {
                continue;
            }
            let mut links = tile::links(&self.tiles, ft.key);
            if links.len() != ft.links.len() {
                bad.insert(ft.key);
                ledger.displaced += lost(ft);
                continue;
            }
            for (l, f) in links.iter_mut().zip(&ft.links) {
                (l.flux, l.carry, l.area) = (f.flux, f.carry, (f.area, f.width));
            }
            if let Some(t) = self.tiles.get_mut(&ft.key) {
                t.links = links;
            }
        }
        for k in &bad {
            self.tiles.remove(k);
        }
        if !bad.is_empty() {
            log::warn!(
                "water: {} column tiles of the save no longer match the world",
                bad.len()
            );
            // Faces into the tiles left out go.
            let keys: Vec<TKey> = self.tiles.keys().copied().collect();
            for k in keys {
                let links = tile::links(&self.tiles, k);
                if let Some(t) = self.tiles.get_mut(&k)
                    && t.links.len() != links.len()
                {
                    t.links = links;
                }
            }
        }
        for l in &r.links {
            if self.tiles.contains_key(&l.tile) {
                self.blinks.insert(
                    (l.body, (l.tile, l.cell, l.span), l.kind),
                    BLink {
                        flux: l.face.flux,
                        carry: l.face.carry,
                        area: (l.face.area, l.face.width),
                        ..Default::default()
                    },
                );
            }
        }
        self.stale = true;
        bad
    }
}
