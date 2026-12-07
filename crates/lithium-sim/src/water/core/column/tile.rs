//! Tiles of water cells (§3.6): 8 x 8 cells, 32 x 32 voxels, aligned to
//! bricks, built from the world over their own vertical window and rebuilt
//! when the world changes inside them. A tile keeps its cells' spans
//! (geometry and volume) and the faces from its spans to the spans of the
//! next cell along +x and +z (in the same tile or the next one), with their
//! fluxes.

use std::collections::BTreeMap;

use glam::IVec3;

use super::geom::{self, CELL, SpanGeom, TILE, TILE_VOX};
use crate::water::core::body::flood::Reader;

/// A tile key `(tz, tx)` (z first: the key order is z, then x).
pub(crate) type TKey = (i32, i32);
/// A span: its tile, cell (`cx + 8 cz`) and index in the cell.
pub(crate) type SKey = (TKey, u8, u8);

/// Cells per tile.
pub(crate) const CELLS: usize = (TILE * TILE) as usize;

/// The water the bodies own per global brick, as a tile's capture reads
/// it (the bodies; a test's map).
pub(super) trait Owned {
    /// The owned voxels of brick `gb`.
    fn brick(&self, gb: IVec3) -> [u64; 8];
    /// [`Owned::brick`] of the bricks of rows `by0..by1` and brick columns
    /// `gx0..gx0 + 4` at `gz` that may own any, as `f(gx, by, owned)`.
    fn rows(&self, gz: i32, gx0: i32, by0: i32, by1: i32, f: &mut dyn FnMut(i32, i32, [u64; 8])) {
        for by in by0..by1 {
            for gx in gx0..gx0 + 4 {
                f(gx, by, self.brick(IVec3::new(gx, by, gz)));
            }
        }
    }
}

impl<F: Fn(IVec3) -> [u64; 8]> Owned for F {
    fn brick(&self, gb: IVec3) -> [u64; 8] {
        self(gb)
    }
}

impl Owned for crate::water::core::body::Bodies {
    fn brick(&self, gb: IVec3) -> [u64; 8] {
        self.owned_in(gb)
    }
    fn rows(&self, gz: i32, gx0: i32, by0: i32, by1: i32, f: &mut dyn FnMut(i32, i32, [u64; 8])) {
        self.owned_rows(gz, gx0, by0, by1, f);
    }
}

/// The complete solid and owned-water masks used by a tile build. World
/// write notifications alone do not cover every ownership change.
#[derive(Debug, Default)]
pub(super) struct GeometryInputs {
    bands: Vec<(i32, i32)>,
    columns: [Vec<([u64; 8], [u64; 8])>; 16],
    /// Whether each level 0 chunk of the tile's chunk column the bands
    /// read was loaded (an unloaded one reads solid), in band order.
    loaded: Vec<bool>,
}

impl GeometryInputs {
    /// Push the chunks the build of tile `k` read as not loaded that are
    /// loaded now (the chunks its bands read, as [`Self::capture_since`]
    /// lists them).
    pub(super) fn newly_loaded(&self, world: &lithium_core::World, k: TKey, out: &mut Vec<IVec3>) {
        if self.loaded.iter().all(|&l| l) {
            return;
        }
        let (cx, cz) = ((k.1 * 4).div_euclid(8), (k.0 * 4).div_euclid(8));
        let mut i = 0;
        for &(y0, y1) in &self.bands {
            let (lo, hi) = (((y0 >> 3) - 1).div_euclid(8), ((y1 >> 3) - 1).div_euclid(8));
            for cy in lo..=hi {
                let c = IVec3::new(cx, cy, cz);
                if !self.loaded.get(i).copied().unwrap_or(true) && crate::state::loaded(world, c) {
                    out.push(c);
                }
                i += 1;
            }
        }
    }

    /// Capture all masks that determine geometry, in brick-column and
    /// band order, so unchanged columns can reuse their shape exactly.
    pub(super) fn capture(
        rd: &mut Reader<'_>,
        owned: &dyn Owned,
        k: TKey,
        bands: &[(i32, i32)],
    ) -> Self {
        Self::capture_since(rd, owned, k, bands, None, u16::MAX)
    }

    /// [`GeometryInputs::capture`], the solid masks of the brick columns
    /// not in `touched` (bit `bx + 4 bz`) taken from `old` when it read the
    /// same bands with the same chunks loaded (the world writes in a tile
    /// name its brick columns; a 656-voxel band's solid reads were most of
    /// a slope's tile builds), or bands grown down from its own with every
    /// chunk loaded, when only the new rows are read. Owned water is read
    /// again.
    pub(super) fn capture_since(
        rd: &mut Reader<'_>,
        owned: &dyn Owned,
        k: TKey,
        bands: &[(i32, i32)],
        old: Option<&Self>,
        touched: u16,
    ) -> Self {
        let mut inputs = Self {
            bands: bands.to_vec(),
            ..Self::default()
        };
        let (cx, cz) = ((k.1 * 4).div_euclid(8), (k.0 * 4).div_euclid(8));
        for &(y0, y1) in bands {
            let (lo, hi) = (((y0 >> 3) - 1).div_euclid(8), ((y1 >> 3) - 1).div_euclid(8));
            for cy in lo..=hi {
                let c = IVec3::new(cx, cy, cz);
                inputs.loaded.push(crate::state::loaded(rd.world, c));
            }
        }
        let grown = old.and_then(|o| {
            let all = |l: &[bool]| l.iter().all(|&x| x);
            let same = o.bands == inputs.bands && o.loaded == inputs.loaded;
            growth(&o.bands, bands).filter(|_| same || all(&o.loaded) && all(&inputs.loaded))
        });
        let old = old.filter(|_| grown.is_some());
        let n: usize = bands
            .iter()
            .map(|&(y0, y1)| ((y1 - y0) >> 3) as usize + 1)
            .sum();
        let mut solids = Vec::with_capacity(n);
        for bz in 0..4 {
            let (gx0, gz) = (k.1 * 4, k.0 * 4 + bz);
            let mut row: [Vec<[u64; 8]>; 4] = std::array::from_fn(|_| vec![[0; 8]; n]);
            let mut j = 0;
            for &(y0, y1) in bands {
                let (b0, b1) = ((y0 >> 3) - 1, y1 >> 3);
                owned.rows(gz, gx0, b0, b1, &mut |gx, by, m| {
                    row[(gx - gx0) as usize][j + (by - b0) as usize] = m;
                });
                j += (b1 - b0) as usize;
            }
            for (bx, owned) in row.into_iter().enumerate() {
                let i = bx + 4 * bz as usize;
                let kept = old.filter(|_| touched & (1 << i) == 0);
                solids.clear();
                match kept {
                    Some(o) => {
                        let mut j = 0;
                        for (&(y0, y1), &g) in bands.iter().zip(grown.iter().flatten()) {
                            let b0 = (y0 >> 3) - 1;
                            rd.solid_column(gx0 + bx as i32, gz, b0, b0 + g as i32, &mut solids);
                            let kept = ((y1 - y0) >> 3) as usize + 1 - g;
                            solids.extend(o.columns[i][j..j + kept].iter().map(|c| c.0));
                            j += kept;
                        }
                    }
                    None => {
                        for &(y0, y1) in bands {
                            rd.solid_column(
                                gx0 + bx as i32,
                                gz,
                                (y0 >> 3) - 1,
                                y1 >> 3,
                                &mut solids,
                            );
                        }
                    }
                }
                let column = &mut inputs.columns[i];
                column.reserve_exact(n);
                column.extend(solids.iter().copied().zip(owned));
            }
        }
        inputs
    }

    /// Assert that every captured brick reads as one read alone would
    /// (the cache oracle: the capture's chunk and index walks).
    pub(super) fn verify_reads(&self, rd: &Reader<'_>, owned: &dyn Owned, k: TKey) {
        for (i, column) in self.columns.iter().enumerate() {
            let (bx, bz) = (i as i32 % 4, i as i32 / 4);
            let mut j = 0;
            for &(y0, y1) in &self.bands {
                for by in (y0 >> 3) - 1..(y1 >> 3) {
                    let gb = IVec3::new(k.1 * 4 + bx, by, k.0 * 4 + bz);
                    assert!(
                        column[j] == (rd.solid_once(gb), owned.brick(gb)),
                        "captured brick {gb} differs from its read"
                    );
                    j += 1;
                }
            }
        }
    }

    /// Columns whose complete geometry inputs differ. A changed band range
    /// changes mask interpretation even when its bytes coincide, except a
    /// band grown down over closed bricks (water running down a slope grows
    /// the bottom band, which built every tile of the window again, 200 at
    /// once in 27 ms): its new rows and the old floor row are closed
    /// (ground or a body's water), so the cells over them are the old
    /// cells.
    pub(super) fn changed_from(&self, old: &Self) -> u16 {
        let Some(grown) = growth(&old.bands, &self.bands) else {
            return u16::MAX;
        };
        let closed = |&(s, o): &([u64; 8], [u64; 8])| (0..8).all(|z| s[z] | o[z] == u64::MAX);
        self.columns
            .iter()
            .zip(&old.columns)
            .enumerate()
            .fold(0, |mask, (i, (new, old))| {
                let (mut jn, mut jo) = (0, 0);
                let mut same = true;
                for (&(y0, y1), &g) in self.bands.iter().zip(&grown) {
                    let kept = ((y1 - y0) >> 3) as usize + 1 - g;
                    same &= (g == 0 || new[jn..=jn + g].iter().all(closed))
                        && new[jn + g..jn + g + kept] == old[jo..jo + kept];
                    jn += g + kept;
                    jo += kept;
                }
                mask | (u16::from(!same) << i)
            })
    }
}

/// The brick rows each band of `new` has under the same band of `old`, when
/// `new` is `old` with bands grown down only.
fn growth(old: &[(i32, i32)], new: &[(i32, i32)]) -> Option<Vec<usize>> {
    (old.len() == new.len())
        .then(|| {
            old.iter()
                .zip(new)
                .map(|(o, n)| (o.1 == n.1 && n.0 <= o.0).then_some(((o.0 - n.0) >> 3) as usize))
                .collect()
        })
        .flatten()
}

/// One face between two spans (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SLink {
    /// The low side: cell and span in this tile.
    pub(crate) a: (u8, u8),
    /// The high side.
    pub(crate) b: SKey,
    /// Along z (else x).
    pub(crate) z_axis: bool,
    /// A covered neck between two spans of one cell (`geom::neck`), `b` on
    /// the plus side of `a` along its axis: run by the orifice law, not the
    /// face law.
    pub(crate) neck: bool,
    /// The face's first layer and open faces per layer (shared with the
    /// solver's form: a build copies no tables).
    pub(crate) y_lo: i32,
    pub(crate) faces: super::faces::FaceTable,
    /// Fill units per substep, positive toward `b`.
    pub(crate) flux: i64,
    /// Its flux below the fill unit, Q16 ([`crate::water::core::Face::carry`]).
    pub(crate) carry: i64,
    /// The open area and width the flux ran through (the next step's
    /// substep count reads its speed from them, by the face).
    pub(crate) area: (i64, u32),
    /// The solver's read of its table at the last step (a cache: the next
    /// form starts from it instead of reading every face's table again).
    pub(crate) layer: super::faces::LayerHint,
}

/// One tile (see the module docs).
#[derive(Debug, Clone, Default)]
pub(crate) struct Tile {
    /// The vertical window it is built over: bands `[y0, y1)` in order,
    /// disjoint, each at most `MAX_WINDOW` layers (one window kept its top
    /// and cut its bottom, and the water under it was lost; each tile its
    /// own, from the water in and beside it).
    pub(crate) bands: Vec<(i32, i32)>,
    /// Spans per cell, cell `cx + 8 cz`.
    pub(crate) cells: Vec<Vec<SpanGeom>>,
    /// Faces whose low side is in this tile.
    pub(crate) links: Vec<SLink>,
    /// Water steps it has held no water.
    pub(crate) dry: u32,
    /// Part of a baked steady flow (`bake.rs`): out of the solver, its
    /// water and fluxes kept as they were.
    pub(crate) frozen: bool,
}

/// The tile of voxel `v`.
pub(crate) fn tile_of(v: IVec3) -> TKey {
    (v.z.div_euclid(TILE_VOX), v.x.div_euclid(TILE_VOX))
}

/// The cell of voxel `v` in its tile.
pub(crate) fn cell_of(v: IVec3) -> u8 {
    let (x, z) = (v.x.rem_euclid(TILE_VOX), v.z.rem_euclid(TILE_VOX));
    ((x / CELL) + TILE * (z / CELL)) as u8
}

/// The sub-column bit of voxel `v` in its cell.
pub(crate) fn sub_of(v: IVec3) -> u32 {
    ((v.x & 3) + 4 * (v.z & 3)) as u32
}

/// The voxel `(x, z)` of cell `c` of tile `k`'s first sub-column.
pub(crate) fn origin(k: TKey, c: u8) -> (i32, i32) {
    let (cx, cz) = (c as i32 % TILE, c as i32 / TILE);
    (k.1 * TILE_VOX + cx * CELL, k.0 * TILE_VOX + cz * CELL)
}

/// The voxel of sub-column bit `bit` of cell `c` of tile `k` at layer `y`.
pub(crate) fn voxel(k: TKey, c: u8, bit: u32, y: i32) -> IVec3 {
    let (x, z) = origin(k, c);
    IVec3::new(x + (bit & 3) as i32, y, z + (bit >> 2) as i32)
}

/// The next cell along +x (`z_axis` false) or +z: its tile and cell.
pub(crate) fn next_cell(k: TKey, c: u8, z_axis: bool) -> (TKey, u8) {
    let (cx, cz) = (c as i32 % TILE, c as i32 / TILE);
    match (z_axis, cx, cz) {
        (false, 7, _) => ((k.0, k.1 + 1), (cz * TILE) as u8),
        (false, _, _) => (k, c + 1),
        (true, _, 7) => ((k.0 + 1, k.1), cx as u8),
        (true, _, _) => (k, c + TILE as u8),
    }
}

/// The previous cell along -x (`z_axis` false) or -z: its tile and cell.
pub(crate) fn prev_cell(k: TKey, c: u8, z_axis: bool) -> (TKey, u8) {
    let (cx, cz) = (c as i32 % TILE, c as i32 / TILE);
    match (z_axis, cx, cz) {
        (false, 0, _) => ((k.0, k.1 - 1), (cz * TILE + TILE - 1) as u8),
        (false, _, _) => (k, c - 1),
        (true, _, 0) => ((k.0 - 1, k.1), (cx + TILE * (TILE - 1)) as u8),
        (true, _, _) => (k, c - TILE as u8),
    }
}

/// Build the four cells of each selected vertical brick-column. Other
/// cells are empty; their cached geometry is supplied by the caller.
/// Over the window `[y0, y1)` (multiples of 8), open voxels are those
/// neither solid nor a body's water (`owned` gives a brick's body water,
/// bit `x + 8 y + 64 z`).
fn build_columns(
    brick: &mut dyn FnMut(IVec3) -> ([u64; 8], [u64; 8]),
    k: TKey,
    y0: i32,
    y1: i32,
    columns: u16,
) -> Vec<Vec<SpanGeom>> {
    debug_assert!(
        y0 % 8 == 0 && y1 % 8 == 0,
        "a window [{y0}, {y1}) off the bricks"
    );
    let mut cells = vec![Vec::new(); CELLS];
    let layers = (y1 - y0 + 1) as usize;
    let mut open = vec![0u16; layers];
    let mut body = vec![0u16; layers];
    let mut bricks: Vec<([u64; 8], [u64; 8], Option<u16>)> = Vec::with_capacity(layers / 8 + 1);
    for bz in 0..4 {
        for bx in 0..4 {
            if columns & (1 << (bx + 4 * bz)) == 0 {
                continue;
            }
            let gx = k.1 * 4 + bx;
            let gz = k.0 * 4 + bz;
            bricks.clear();
            for by in (y0 >> 3) - 1..(y1 >> 3) {
                let gb = IVec3::new(gx, by, gz);
                let (solid, o) = brick(gb);
                let mut free = [0u64; 8];
                for z in 0..8 {
                    free[z] = !(solid[z] | o[z]);
                }
                // A brick all ground or all air, no water owned, reads
                // alike in every layer.
                let all = (o == [0; 8])
                    .then(|| match free {
                        [0, 0, 0, 0, 0, 0, 0, 0] => Some(0),
                        f if f == [u64::MAX; 8] => Some(u16::MAX),
                        _ => None,
                    })
                    .flatten();
                bricks.push((free, o, all));
            }
            for (ox, oz) in [(0, 0), (4, 0), (0, 4), (4, 4)] {
                for (i, y) in (y0 - 1..y1).enumerate() {
                    let (free, o, all) = &bricks[((y - y0 + 8) >> 3) as usize];
                    if let Some(m) = all {
                        (open[i], body[i]) = (*m, 0);
                        continue;
                    }
                    let sh = 8 * (y & 7) + ox;
                    let (mut m, mut b) = (0u16, 0u16);
                    for sz in 0..4 {
                        m |= (((free[oz + sz] >> sh) & 0xF) as u16) << (4 * sz);
                        b |= (((o[oz + sz] >> sh) & 0xF) as u16) << (4 * sz);
                    }
                    open[i] = m;
                    body[i] = b;
                }
                let c = (bx * 2 + ox / 4) + TILE * (bz * 2 + oz as i32 / 4);
                cells[c as usize] = geom::spans(&open, &body, y0);
            }
        }
    }
    cells
}

/// The cells of tile `k` over the columns' bands ([`build_columns`] per
/// band, lowest first, each cell's spans in band order, so still in
/// floor order; spans of two bands share no layer, so no face or neck).
pub(crate) fn build_bands(
    rd: &mut Reader<'_>,
    owned: &dyn Fn(IVec3) -> [u64; 8],
    k: TKey,
    bands: &[(i32, i32)],
) -> Vec<Vec<SpanGeom>> {
    build_bands_columns(rd, owned, k, bands, u16::MAX)
}

/// The selected brick-columns over all bands, in the full build's order.
/// A tile's existing cells cache the other columns' geometry.
pub(super) fn build_bands_columns(
    rd: &mut Reader<'_>,
    owned: &dyn Fn(IVec3) -> [u64; 8],
    k: TKey,
    bands: &[(i32, i32)],
    columns: u16,
) -> Vec<Vec<SpanGeom>> {
    build_bands_with(
        &mut |_, gb| (rd.brick(gb).solid, owned(gb)),
        k,
        bands,
        columns,
    )
}

/// [`build_bands_columns`] from a tile's captured inputs (the capture read
/// every brick the build reads).
pub(super) fn build_from(inputs: &GeometryInputs, k: TKey, columns: u16) -> Vec<Vec<SpanGeom>> {
    let mut base = Vec::with_capacity(inputs.bands.len());
    let mut n = 0;
    for &(y0, y1) in &inputs.bands {
        base.push(n);
        n += ((y1 - y0) >> 3) as usize + 1;
    }
    build_bands_with(
        &mut |band, gb| {
            let (y0, _) = inputs.bands[band];
            let i = ((gb.x - k.1 * 4) + 4 * (gb.z - k.0 * 4)) as usize;
            inputs.columns[i][base[band] + (gb.y - ((y0 >> 3) - 1)) as usize]
        },
        k,
        &inputs.bands,
        columns,
    )
}

/// [`build_bands_columns`] with brick `gb` of band `i`'s solid and owned
/// water from `brick`.
fn build_bands_with(
    brick: &mut dyn FnMut(usize, IVec3) -> ([u64; 8], [u64; 8]),
    k: TKey,
    bands: &[(i32, i32)],
    columns: u16,
) -> Vec<Vec<SpanGeom>> {
    let Some((&(y0, y1), rest)) = bands.split_first() else {
        return vec![Vec::new(); CELLS];
    };
    let mut cells = build_columns(&mut |gb| brick(0, gb), k, y0, y1, columns);
    for (b, &(y0, y1)) in rest.iter().enumerate() {
        for (c, more) in cells.iter_mut().zip(build_columns(
            &mut |gb| brick(b + 1, gb),
            k,
            y0,
            y1,
            columns,
        )) {
            // Span indices are bytes (`u8::MAX` is "none"): a cell keeps
            // at most 255 spans over all its bands.
            let base = c.len().min(255) as u8;
            let room = 255 - base as usize;
            c.extend(more.into_iter().take(room).map(|mut s| {
                s.parent = s.parent.and_then(|p| base.checked_add(p));
                s
            }));
        }
    }
    cells
}

/// The faces of tile `k`'s spans to the next cells along +x and +z
/// (those in tiles not built have none), fluxes 0.
pub(crate) fn links(tiles: &BTreeMap<TKey, Tile>, k: TKey) -> Vec<SLink> {
    let mut out = Vec::new();
    let Some(t) = tiles.get(&k) else {
        return out;
    };
    for c in 0..t.cells.len() {
        cell_links(tiles, k, t, c as u8, &mut out);
    }
    out
}

/// The faces [`links`] lists for cell `c` of tile `k` (`t`), pushed to
/// `out`: along +x, along +z, then the cell's covered necks.
pub(crate) fn cell_links(
    tiles: &BTreeMap<TKey, Tile>,
    k: TKey,
    t: &Tile,
    c: u8,
    out: &mut Vec<SLink>,
) {
    let here = &t.cells[c as usize];
    {
        for z_axis in [false, true] {
            let (nk, nc) = next_cell(k, c, z_axis);
            let Some(there) = tiles.get(&nk).and_then(|t| t.cells.get(nc as usize)) else {
                continue;
            };
            for (i, sa) in here.iter().enumerate() {
                for (j, sb) in there.iter().enumerate() {
                    if let Some((y_lo, faces)) = geom::face(sa, sb, z_axis) {
                        out.push(SLink {
                            a: (c, i as u8),
                            b: (nk, nc, j as u8),
                            z_axis,
                            neck: false,
                            y_lo,
                            faces: super::faces::FaceTable::new(faces),
                            flux: 0,
                            carry: 0,
                            area: (0, 0),
                            layer: Default::default(),
                        });
                    }
                }
            }
        }
        // The covered necks between the cell's own spans.
        for (i, sa) in here.iter().enumerate() {
            for (j, sb) in here.iter().enumerate().skip(i + 1) {
                if let Some((y_lo, faces, z_axis, plus)) = geom::neck(sa, sb) {
                    let (a, b) = if plus { (i, j) } else { (j, i) };
                    out.push(SLink {
                        a: (c, a as u8),
                        b: (k, c, b as u8),
                        z_axis,
                        neck: true,
                        y_lo,
                        faces: super::faces::FaceTable::new(faces),
                        flux: 0,
                        carry: 0,
                        area: (0, 0),
                        layer: Default::default(),
                    });
                }
            }
        }
    }
}

/// Where each span of `old` went in `new` (per cell, per old span: the
/// new span holding one of its voxels, else the lowest new span of the
/// cell above its floor, else the highest; `u8::MAX` when the cell has
/// no span left).
pub(crate) fn map(old: &[Vec<SpanGeom>], new: &[Vec<SpanGeom>]) -> Vec<Vec<u8>> {
    old.iter()
        .zip(new)
        .map(|(os, ns)| {
            os.iter()
                .map(|s| {
                    for (i, &m) in s.masks.iter().enumerate() {
                        let y = s.floor + i as i32;
                        let mut bits = m;
                        while bits != 0 {
                            let bit = bits.trailing_zeros();
                            bits &= bits - 1;
                            if let Some(j) = ns.iter().position(|n| n.has(bit, y)) {
                                return j as u8;
                            }
                        }
                    }
                    ns.iter()
                        .position(|n| n.floor >= s.floor)
                        .or(ns.len().checked_sub(1))
                        .map_or(u8::MAX, |j| j as u8)
                })
                .collect()
        })
        .collect()
}
