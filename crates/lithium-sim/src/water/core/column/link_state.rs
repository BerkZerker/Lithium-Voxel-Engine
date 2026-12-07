//! The links' flux state between the tiles' faces and body links and the
//! solver's arrays (`Columns::load_with`, `Columns::store`): a tile's faces
//! are consecutive in the flat form ([`Flat::tile_links`]), so each tile
//! copies its own on the pool (129, 000 faces took about 2 ms each way on
//! one thread). The body links follow on this thread.

use std::collections::BTreeMap;

use rayon::prelude::*;

use super::layout::{BKey2, BLink, Flat, Src};
use super::solve::Work;
use super::tile::{TKey, Tile};

/// Fewest tiles a pool task copies.
const TILE_GRAIN: usize = 8;

/// The flux, carry and open area of each face (by its tile) and body
/// link into `w`.
pub(super) fn load(
    f: &Flat,
    tiles: &BTreeMap<TKey, Tile>,
    blinks: &BTreeMap<BKey2, BLink>,
    w: &mut Work,
) {
    let faces = f.tile_links.last().map_or(0, |t| t.2 as usize);
    let (flux, rest_f) = w.flux.split_at_mut(faces);
    let (carry, rest_c) = w.carry.split_at_mut(faces);
    let (area, rest_a) = w.area.split_at_mut(faces);
    let (layer, rest_h) = w.layer.split_at_mut(faces);
    let mut parts = Vec::with_capacity(f.tile_links.len());
    let (mut flux, mut carry, mut area, mut layer) = (flux, carry, area, layer);
    for &(k, lo, hi) in &f.tile_links {
        let m = (hi - lo) as usize;
        let (q, r) = std::mem::take(&mut flux).split_at_mut(m);
        flux = r;
        let (c, r) = std::mem::take(&mut carry).split_at_mut(m);
        carry = r;
        let (a, r) = std::mem::take(&mut area).split_at_mut(m);
        area = r;
        let (h, r) = std::mem::take(&mut layer).split_at_mut(m);
        layer = r;
        parts.push((k, lo as usize, q, c, a, h));
    }
    parts
        .into_par_iter()
        .with_min_len(TILE_GRAIN)
        .for_each(|(k, lo, q, c, a, h)| {
            let t = &tiles[&k];
            for (i, (((q, c), a), h)) in q.iter_mut().zip(c).zip(a).zip(h).enumerate() {
                let l = &t.links[face_of(f, lo + i)];
                (*q, *c, *a, *h) = (l.flux, l.carry, l.area, l.layer);
            }
        });
    rest_h.fill(Default::default());
    let ranks: Vec<&BKey2> = blinks.keys().collect();
    for (i, l) in f.links[faces..].iter().enumerate() {
        let Src::Body(r) = l.src else {
            unreachable!("the tiles' faces come before the body links");
        };
        let b = &blinks[ranks[r as usize]];
        (rest_f[i], rest_c[i], rest_a[i]) = (b.flux, b.carry, b.area);
    }
}

/// `w`'s flux, carry and open area back into the faces and body links
/// (those whose tile or body link is gone are left).
pub(super) fn store(
    f: &Flat,
    tiles: &mut BTreeMap<TKey, Tile>,
    blinks: &mut BTreeMap<BKey2, BLink>,
    w: &Work,
) {
    let mut want = f.tile_links.iter().peekable();
    let mut parts = Vec::with_capacity(f.tile_links.len());
    for (k, t) in tiles.iter_mut() {
        while want.next_if(|e| e.0 < *k).is_some() {}
        if let Some(&(_, lo, hi)) = want.next_if(|e| e.0 == *k) {
            parts.push((t, lo as usize, hi as usize));
        }
    }
    parts
        .into_par_iter()
        .with_min_len(TILE_GRAIN)
        .for_each(|(t, lo, hi)| {
            for i in lo..hi {
                let l = &mut t.links[face_of(f, i)];
                (l.flux, l.carry, l.area) = (w.flux[i], w.carry[i], w.area[i]);
                l.layer = w.layer[i];
            }
        });
    let faces = f.tile_links.last().map_or(0, |t| t.2 as usize);
    let ranks: Vec<BKey2> = blinks.keys().copied().collect();
    for (i, l) in f.links.iter().enumerate().skip(faces) {
        let Src::Body(r) = l.src else {
            unreachable!("the tiles' faces come before the body links");
        };
        if let Some(b) = blinks.get_mut(&ranks[r as usize]) {
            (b.flux, b.carry, b.area) = (w.flux[i], w.carry[i], w.area[i]);
        }
    }
}

/// Link `i`'s index in its tile's faces (`i` a tile's face).
fn face_of(f: &Flat, i: usize) -> usize {
    match f.links[i].src {
        Src::Tile(_, j) => j as usize,
        Src::Body(_) => unreachable!("a tile's face range holds its faces"),
    }
}
