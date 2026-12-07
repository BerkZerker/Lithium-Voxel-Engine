//! Rebuilding the columns' tiles when the world changes in them, and
//! the body links from the bodies' outlets (water-math §23).

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;
use lithium_core::World;
use rayon::prelude::*;

use super::geom::SpanGeom;
use super::tile::{self, TKey};
use super::{Columns, Reader};
use crate::water::Ledger;
use crate::water::core::body::Bodies;

/// Whether two builds of a tile's cells have the same spans (their
/// water aside).
fn same(a: &[Vec<SpanGeom>], b: &[Vec<SpanGeom>]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.len() == y.len()
                && x.iter().zip(y).all(|(s, t)| {
                    (
                        s.floor,
                        s.above,
                        s.parent,
                        s.open_above,
                        s.open_below,
                        s.on_body,
                        s.soak,
                        s.dry,
                    ) == (
                        t.floor,
                        t.above,
                        t.parent,
                        t.open_above,
                        t.open_below,
                        t.on_body,
                        t.soak,
                        t.dry,
                    ) && s.masks == t.masks
                })
        })
}

/// The cells (bit `cx + 8 cz`) of the brick columns in `columns` (bit
/// `bx + 4 bz`, two cells by two each).
fn cells_of(columns: u16) -> u64 {
    (0..16).filter(|i| columns >> i & 1 != 0).fold(0, |m, i| {
        let (cx, cz) = (2 * (i % 4), 2 * (i / 4));
        m | (0b11 | 0b11 << 8) << (cx + 8 * cz)
    })
}

/// Pending tiles from which the builds run on the pool.
const PAR_BUILD: usize = 4;

impl Columns {
    /// Whether every span of tile `k`'s `cells` resting on a body's water
    /// (`SpanGeom::on_body`) rests on the body the form linked it to when
    /// it was built (a body split under it gives it another).
    fn rest_alike(&self, k: TKey, cells: &[Vec<SpanGeom>], bodies: &Bodies) -> bool {
        let f = &self.flat;
        cells.iter().enumerate().all(|(c, spans)| {
            spans.iter().enumerate().all(|(i, sp)| {
                let Some((y, bit)) = sp.on_body else {
                    return true;
                };
                let was = f.node_of((k, c as u8, i as u8)).and_then(|node| {
                    let b = f.on_body[node];
                    (b != super::geom::NONE).then(|| f.bodies[b as usize - f.spans()])
                });
                was == bodies.owner(tile::voxel(k, c as u8, bit as u32, y - 1))
            })
        })
    }

    /// Build the pending tiles (their water goes to the spans now holding
    /// it; water whose cell has no open voxel left is booked displaced),
    /// and their faces and those into them again.
    pub(super) fn rebuild(
        &mut self,
        world: &World,
        water: u8,
        bodies: &Bodies,
        ledger: &mut Ledger,
    ) {
        if self.pending.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        // The brick columns written in since each tile's last build.
        let touched: BTreeMap<TKey, u16> = pending
            .iter()
            .filter_map(|k| self.touched_cols.remove(k).map(|m| (*k, m)))
            .collect();
        self.link_tiles.extend(pending.iter().copied());
        // Each tile's build reads only the world (a window's growth builds
        // every tile again, 45-150 of them, 15-80 ms on one thread): on the
        // pool, kept in key order.
        let keys: Vec<TKey> = pending.iter().copied().collect();
        // Opt-in game-sized oracle as well as the unit-suite oracle:
        // fixture tests cannot cover every ownership transition.
        let verify_geometry =
            cfg!(test) || std::env::var_os("LITHIUM_VERIFY_WATER_CACHE").is_some();
        let (porous, dries, tiles, geometry_inputs, touched) = (
            &self.porous,
            self.dries,
            &self.tiles,
            &self.geometry_inputs,
            &touched,
        );
        let build = |k: TKey| {
            let mut rd = Reader::new(world, water);
            let owned = |gb: IVec3| bodies.owned_in(gb);
            let bands: &[(i32, i32)] = tiles.get(&k).map_or(&[], |t| &t.bands);
            let cached = tiles.get(&k).filter(|t| t.cells.len() == tile::CELLS);
            let old = cached.and_then(|_| geometry_inputs.get(&k));
            let cols = touched.get(&k).copied().unwrap_or(0);
            let inputs = tile::GeometryInputs::capture_since(&mut rd, bodies, k, bands, old, cols);
            if verify_geometry {
                inputs.verify_reads(&rd, &owned, k);
            }
            if verify_geometry && old.is_some() {
                let fresh =
                    tile::GeometryInputs::capture(&mut Reader::new(world, water), &owned, k, bands);
                assert!(
                    fresh.changed_from(&inputs) == 0,
                    "kept solids differ at {k:?} (columns {:016b}, touched {cols:016b}): a world write was not touched",
                    fresh.changed_from(&inputs)
                );
            }
            let columns = if cached.is_some() {
                geometry_inputs
                    .get(&k)
                    .map_or(u16::MAX, |old| inputs.changed_from(old))
            } else {
                u16::MAX
            };
            let mut cells = tile::build_from(&inputs, k, columns);
            if let Some(old) = cached.filter(|_| columns != u16::MAX) {
                for (c, spans) in cells.iter_mut().enumerate() {
                    let column = (c % 8) / 2 + 4 * (c / 16);
                    if columns & (1 << column) != 0 {
                        continue;
                    }
                    *spans = old.cells[c].clone();
                    // Only shape is reused. A full rebuild starts all
                    // dynamic state fresh before the transfer below,
                    // even for dry spans and unchanged geometry.
                    for g in spans {
                        g.volume = 0;
                        g.level = g.floor as i64 * crate::water::FILL as i64;
                        g.quiet = 0;
                        g.anchor = g.level;
                        g.fed = false;
                        g.soak = 0;
                        g.dry = 0;
                    }
                }
            }
            // Recompute floor rates across every cell, so changing the
            // porous table retains the old full-rebuild semantics too.
            super::soak::floor_soak(world, porous, dries, k, &mut cells);
            if verify_geometry && columns != u16::MAX {
                let mut reference =
                    tile::build_bands(&mut Reader::new(world, water), &owned, k, bands);
                super::soak::floor_soak(world, porous, dries, k, &mut reference);
                for (c, (actual, expected)) in cells.iter().zip(&reference).enumerate() {
                    assert!(
                        actual == expected,
                        "partial tile build differs at {k:?}, cell {c}"
                    );
                }
            }
            (cells, inputs, columns)
        };
        let built: Vec<_> = if keys.len() >= PAR_BUILD {
            keys.par_iter().map(|&k| build(k)).collect()
        } else {
            keys.iter().map(|&k| build(k)).collect()
        };
        let mut maps: BTreeMap<TKey, Vec<Vec<u8>>> = BTreeMap::new();
        // Whether the solver's form changes: a tile's spans, a face or a
        // body link key. A build alike (the core's own write beside its
        // water, a rule turning ground into ground) gives the spans their
        // water and clocks again, which the solver loads at each step.
        let mut reshaped = false;
        // The cells each tile built here took again (bit `cx + 8 cz`).
        let mut changed: BTreeMap<TKey, u64> = BTreeMap::new();
        for (&k, (mut cells, inputs, columns)) in keys.iter().zip(built) {
            self.geometry_inputs.insert(k, inputs);
            // The tile takes its spans again (their clocks start over).
            let alike = self.tiles.get(&k).is_some_and(|t| same(&t.cells, &cells));
            reshaped |= !alike || (!self.stale && !self.rest_alike(k, &cells, bodies));
            // The form's spans or faces change with them (else a relink
            // keeps them; a stale form is built in full anyway).
            if !self.stale && !self.flat.reshaped && !alike {
                self.flat.reshaped = true;
            }
            let t = self.tiles.entry(k).or_default();
            changed.insert(
                k,
                if t.cells.is_empty() {
                    u64::MAX
                } else {
                    cells_of(columns)
                },
            );
            if !t.cells.is_empty() {
                let m = tile::map(&t.cells, &cells);
                for (c, spans) in t.cells.iter().enumerate() {
                    for (i, s) in spans.iter().enumerate().filter(|(_, s)| s.volume != 0) {
                        match m[c][i] {
                            u8::MAX => ledger.displaced += s.volume,
                            j => {
                                // The snap's clock: the least quiet of the
                                // water it took.
                                let n = &mut cells[c][j as usize];
                                n.quiet = if n.volume == 0 {
                                    s.quiet
                                } else {
                                    n.quiet.min(s.quiet)
                                };
                                n.fed |= s.fed;
                                n.volume += s.volume;
                            }
                        }
                    }
                }
                maps.insert(k, m);
            }
            for s in cells.iter_mut().flatten() {
                s.level = s.level_of(s.volume);
                s.anchor = s.level;
            }
            t.cells = cells;
        }
        let map_key = |s: tile::SKey| -> Option<tile::SKey> {
            match maps.get(&s.0) {
                Some(m) => match m[s.1 as usize].get(s.2 as usize) {
                    Some(&j) if j != u8::MAX => Some((s.0, s.1, j)),
                    _ => None,
                },
                None => Some(s),
            }
        };
        let mut relink: BTreeSet<TKey> = BTreeSet::new();
        for &k in &pending {
            relink.extend([k, (k.0, k.1 - 1), (k.0 - 1, k.1)]);
        }
        // Each tile's faces read only the tiles' cells and its own old
        // faces: built on the pool, kept in key order.
        let relink: Vec<TKey> = relink
            .into_iter()
            .filter(|k| self.tiles.contains_key(k))
            .collect();
        let tiles = &self.tiles;
        // A cell's faces change only with it, the next cells along +x and
        // +z or a next tile come or gone (the faces of a slope's 35
        // relinked tiles a tick were found again in full, 1.2 ms).
        let moved = |k: TKey, c: u8| {
            tiles
                .contains_key(&k)
                .then(|| changed.get(&k).is_some_and(|m| m >> c & 1 != 0))
                != Some(false)
        };
        let again = |k: TKey, c: u8| {
            moved(k, c)
                || [false, true].into_iter().any(|z| {
                    let (nk, nc) = tile::next_cell(k, c, z);
                    moved(nk, nc)
                })
        };
        let make_with = |k: TKey, all: bool| -> Vec<tile::SLink> {
            let Some(t) = tiles.get(&k) else {
                return Vec::new();
            };
            let redo: u64 = (0..64u8)
                .filter(|&c| all || again(k, c))
                .fold(0, |m, c| m | 1 << c);
            let mut old: BTreeMap<(tile::SKey, tile::SKey, bool), (i64, i64, u32)> =
                BTreeMap::new();
            for l in t.links.iter().filter(|l| redo >> l.a.0 & 1 != 0) {
                if let (Some(a), Some(b)) = (map_key((k, l.a.0, l.a.1)), map_key(l.b)) {
                    // The momentum, Q16 (the flux and its carry), and the
                    // open area it ran through.
                    let e = old.entry((a, b, l.z_axis)).or_default();
                    e.0 += (l.flux << 16) + l.carry;
                    e.1 += l.area.0;
                    e.2 += l.area.1;
                }
            }
            let mut links = Vec::with_capacity(t.links.len());
            let mut kept = t.links.iter().peekable();
            for c in 0..t.cells.len() as u8 {
                if redo >> c & 1 == 0 {
                    // The cell's faces as they were, their momentum as a
                    // full build carries it over.
                    while let Some(l) = kept.next_if(|l| l.a.0 <= c) {
                        if l.a.0 == c {
                            let m = (l.flux << 16) + l.carry;
                            let mut l = l.clone();
                            l.flux = m / (1 << 16);
                            l.carry = m - l.flux * (1 << 16);
                            links.push(l);
                        }
                    }
                    continue;
                }
                while kept.next_if(|l| l.a.0 <= c).is_some() {}
                let from = links.len();
                tile::cell_links(tiles, k, t, c, &mut links);
                for l in &mut links[from..] {
                    let (m, a, w) = old
                        .get(&((k, l.a.0, l.a.1), l.b, l.z_axis))
                        .copied()
                        .unwrap_or_default();
                    l.flux = m / (1 << 16);
                    l.carry = m - l.flux * (1 << 16);
                    l.area = (a, w);
                }
            }
            links
        };
        let make = |k: TKey| -> Vec<tile::SLink> {
            let links = make_with(k, false);
            if verify_geometry {
                let full = make_with(k, true);
                let key = |l: &tile::SLink| {
                    (
                        l.a,
                        l.b,
                        l.z_axis,
                        l.neck,
                        l.y_lo,
                        l.faces.clone(),
                        l.flux,
                        l.carry,
                        l.area,
                    )
                };
                assert!(
                    links.iter().map(key).eq(full.iter().map(key)),
                    "kept faces differ at {k:?}"
                );
            }
            links
        };
        let made: Vec<Vec<tile::SLink>> = if relink.len() >= PAR_BUILD {
            relink.par_iter().map(|&k| make(k)).collect()
        } else {
            relink.iter().map(|&k| make(k)).collect()
        };
        for (k, links) in relink.into_iter().zip(made) {
            if let Some(t) = self.tiles.get_mut(&k) {
                reshaped |= t.links.len() != links.len()
                    || t.links.iter().zip(&links).any(|(x, y)| {
                        (x.a, x.b, x.z_axis, x.neck, x.y_lo, &x.faces)
                            != (y.a, y.b, y.z_axis, y.neck, y.y_lo, &y.faces)
                    });
                t.links = links;
            }
        }
        let blinks = std::mem::take(&mut self.blinks);
        for (key, l) in blinks {
            let to = map_key(key.1);
            reshaped |= to != Some(key.1);
            if let Some(s) = to {
                self.blinks.insert((key.0, s, key.2), l);
            }
        }
        self.stale |= reshaped;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Reader, tile};
    use crate::water::core::column::tests::{T, v};
    use crate::water::core::fluid::FluidParams;
    use glam::IVec3;
    use lithium_core::testutil::id;

    fn fixture() -> T {
        let mut t = T::new(&[], 2, FluidParams::default());
        t.pour(v(0, 0, 0), v(16, 1, 16));
        t.run(1);
        t.c.rebuild(&t.w, id("water"), &t.b, &mut t.ledger);
        t
    }

    #[test]
    fn local_rebuild_reuses_other_columns_but_resets_their_dynamic_state() {
        let mut t = fixture();
        let k = (0, 0);
        let old = &mut t.c.tiles.get_mut(&k).expect("poured tile").cells[63][0];
        assert_eq!(old.volume, 0, "the far cell is dry");
        old.quiet = 77;
        old.fed = true;
        old.anchor = 123;
        let masks = Arc::clone(&old.masks);
        t.c.touch([v(0, 0, 0)]);
        t.c.rebuild(&t.w, id("water"), &t.b, &mut t.ledger);
        let cached = &t.c.tiles[&k].cells[63][0];
        assert!(Arc::ptr_eq(&masks, &cached.masks), "geometry reused");
        assert_eq!((cached.volume, cached.quiet, cached.fed), (0, 0, false));
        assert_eq!(cached.anchor, cached.level, "full rebuild rebases anchors");
    }

    #[test]
    fn ownership_changes_outside_the_notified_column_invalidate_cached_geometry() {
        let mut t = fixture();
        let k = (0, 0);
        // This liquid is initially unowned and therefore open to columns.
        let at = v(31, 0, 31);
        t.w.set_voxel(0, at, id("water"))
            .expect("resident liquid fixture");
        t.c.touch([at >> 3]);
        t.c.rebuild(&t.w, id("water"), &t.b, &mut t.ledger);
        let old = Arc::clone(&t.c.tiles[&k].cells[63][0].masks);
        let mut owned = crate::water::core::body::flood::Cells::new();
        crate::water::core::body::flood::insert(&mut owned, at);
        t.b.adopt(owned, crate::water::FILL as i64);
        // Queue a different column: ownership changes need not have a
        // corresponding world write. Comparing only dirty bits was stale.
        t.c.touch([v(0, 0, 0)]);
        t.c.rebuild(&t.w, id("water"), &t.b, &mut t.ledger);
        assert!(!Arc::ptr_eq(&old, &t.c.tiles[&k].cells[63][0].masks));
        assert!(!t.c.tiles[&k].cells[63][0].has(15, 0));
    }

    #[test]
    fn exact_input_keys_include_negative_columns_support_and_window_bounds() {
        let mut t = fixture();
        let k = (-1, -1);
        let window = t.c.tiles[&(0, 0)].bands.clone();
        let owned = |_: IVec3| [0; 8];
        let old =
            tile::GeometryInputs::capture(&mut Reader::new(&t.w, id("water")), &owned, k, &window);
        let below = window[0].0 - 1;
        t.w.set_voxel(0, v(-1, below, -1), lithium_core::materials::AIR)
            .expect("resident support fixture");
        let new =
            tile::GeometryInputs::capture(&mut Reader::new(&t.w, id("water")), &owned, k, &window);
        assert_eq!(new.changed_from(&old), 1 << 15);
        assert_eq!(new.changed_from(&new), 0);
        let mut bands = window.clone();
        bands[0].0 -= 8;
        let shifted =
            tile::GeometryInputs::capture(&mut Reader::new(&t.w, id("water")), &owned, k, &bands);
        // Grown down over stone, only the column with the hole in its old
        // floor row builds again; a band that moved does all.
        assert_eq!(shifted.changed_from(&new), 1 << 15);
        let mut moved = bands.clone();
        moved[0].1 -= 8;
        let moved =
            tile::GeometryInputs::capture(&mut Reader::new(&t.w, id("water")), &owned, k, &moved);
        assert_eq!(moved.changed_from(&new), u16::MAX);
    }
}
