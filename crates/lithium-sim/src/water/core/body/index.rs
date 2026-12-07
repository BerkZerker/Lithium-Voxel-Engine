//! The bodies' brick index: which bodies own water or region voxels in
//! each level 0 brick, kept as bodies are found, refreshed, merged and
//! split, and the lookups that read it (a voxel's owner, a brick's
//! owned voxels, a tile's rows, a sea's rows).

use std::collections::BTreeSet;

use glam::IVec3;

use super::flood::{self, BKey};
use super::{Bodies, Body};

impl Bodies {
    /// The bodies owning a voxel beside the voxels `w` gives per brick (of
    /// their [`flood::halo`]), looked for in the bricks `at` only: where a
    /// discovery flood's reads met water a body owned, held back or
    /// waiting, or a write met water after, and the bricks it has yet to
    /// read (elsewhere the halo is air, solid, or water the flood reached).
    /// A halo costs every brick of `w` (11.6 ms for a sea's 38, 000).
    pub(super) fn halo_owners(&self, w: &dyn Fn(BKey) -> [u64; 8], at: &[BKey]) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for k in at {
            let Some(ids) = self.index.get(k) else {
                continue;
            };
            let near = super::seven(*k).map(w);
            let d = super::dilate(&near);
            let h: [u64; 8] = std::array::from_fn(|z| d[z] & !near[0][z]);
            if h == [0; 8] {
                continue;
            }
            for id in ids {
                if !out.contains(id)
                    && let Some(o) = self.list.get(id).and_then(|b| b.owned.get(k))
                    && (0..8).any(|z| o[z] & h[z] != 0)
                {
                    out.insert(*id);
                }
            }
        }
        out
    }

    /// The body owning water voxel `v`.
    pub(crate) fn owner(&self, v: IVec3) -> Option<u32> {
        self.index
            .get(&flood::bkey(v >> 3))?
            .iter()
            .copied()
            .find(|id| self.list.get(id).is_some_and(|b| b.owns(v)))
    }

    /// The bodies owning water or region voxels in global brick `gb`.
    pub(crate) fn ids_in(&self, gb: IVec3) -> impl Iterator<Item = u32> + '_ {
        self.index
            .get(&flood::bkey(gb))
            .into_iter()
            .flatten()
            .copied()
    }

    /// The voxels of global brick `gb` holding some body's water.
    pub(crate) fn owned_in(&self, gb: IVec3) -> [u64; 8] {
        let k = flood::bkey(gb);
        let mut m = [0u64; 8];
        for id in self.index.get(&k).into_iter().flatten() {
            if let Some(o) = self.list.get(id).and_then(|b| b.owned.get(&k)) {
                for (w, x) in m.iter_mut().zip(o) {
                    *w |= x;
                }
            }
        }
        m
    }

    /// [`Bodies::owned_in`] of the bricks of rows `by0..by1` and brick
    /// columns `gx0..gx0 + 4` at `gz` that the index holds, as `f(gx,
    /// by, owned)` in (y, x) order: one search of the index a row that
    /// holds any (a tile's capture reads 656-voxel bands, mostly dry).
    pub(crate) fn owned_rows(
        &self,
        gz: i32,
        gx0: i32,
        by0: i32,
        by1: i32,
        f: &mut dyn FnMut(i32, i32, [u64; 8]),
    ) {
        let (gx1, end) = (gx0 + 3, (gz, by1 - 1, gx0 + 3));
        let mut from = (gz, by0, gx0);
        while from <= end {
            let Some((&k, ids)) = self.index.range(from..=end).next() else {
                break;
            };
            if k.2 < gx0 {
                from = (k.0, k.1, gx0);
                continue;
            }
            if k.2 > gx1 {
                from = (k.0, k.1 + 1, gx0);
                continue;
            }
            let mut m = [0u64; 8];
            for id in ids {
                if let Some(o) = self.list.get(id).and_then(|b| b.owned.get(&k)) {
                    for (w, x) in m.iter_mut().zip(o) {
                        *w |= x;
                    }
                }
            }
            f(k.2, k.1, m);
            from = if k.2 < gx1 {
                (k.0, k.1, k.2 + 1)
            } else {
                (k.0, k.1 + 1, gx0)
            };
        }
    }

    /// Row `y` of brick column `c` (bit `x + 8 z`) of the water seas own:
    /// where a body's region stops flooding a layer early.
    pub(crate) fn sea_row(&self, c: flood::Col, y: i32) -> u64 {
        let k = (c.0, y >> 3, c.1);
        let mut r = 0;
        for id in self.index.get(&k).into_iter().flatten() {
            if let Some(o) = self
                .list
                .get(id)
                .filter(|b| b.infinite)
                .and_then(|b| b.owned.get(&k))
            {
                r |= flood::row(o, y & 7);
            }
        }
        r
    }

    pub(super) fn index_body(&mut self, b: &mut Body) {
        b.rev = b.rev.wrapping_add(1);
        let mut bricks: BTreeSet<BKey> = b.owned.keys().copied().collect();
        for (i, rows) in b.shape.region.iter().enumerate() {
            let y = b.shape.y_lo + i as i32;
            bricks.extend(rows.iter().map(|((bz, bx), _)| (*bz, y >> 3, *bx)));
        }
        for h in &b.shape.held {
            bricks.extend(h.cells.keys().copied());
        }
        for k in &bricks {
            let ids = self.index.entry(*k).or_default();
            if let Err(i) = ids.binary_search(&b.id) {
                ids.insert(i, b.id);
            }
        }
        b.cols.clear();
        if b.infinite {
            for k in &bricks {
                let e = b.cols.entry((k.0, k.2)).or_insert((k.1, k.1));
                e.0 = e.0.min(k.1);
                e.1 = e.1.max(k.1);
            }
        }
        b.bricks = bricks.into_iter().collect();
    }

    /// [`Bodies::index_body`] after bricks `keys` of water joined body `b`
    /// (an indexed body whose region and held groups did not change): the
    /// same index and sea columns, by the bricks it did not have alone (a
    /// sea taking in a chunk row's water was unindexed and indexed whole,
    /// 68, 000 bricks, on every chunk row). The bricks it did not have go
    /// to `more`, for [`Bodies::merge_bricks`] (a sea's sorted brick list,
    /// 170, 000 bricks, was merged again on each of a chunk row's ten
    /// joins).
    pub(super) fn index_more(
        &mut self,
        b: &mut Body,
        keys: impl Iterator<Item = BKey>,
        more: &mut Vec<BKey>,
    ) {
        for k in keys {
            let ids = self.index.entry(k).or_default();
            let Err(i) = ids.binary_search(&b.id) else {
                continue;
            };
            ids.insert(i, b.id);
            more.push(k);
            if b.infinite {
                let e = b.cols.entry((k.0, k.2)).or_insert((k.1, k.1));
                e.0 = e.0.min(k.1);
                e.1 = e.1.max(k.1);
            }
        }
    }

    /// Body `b`'s brick list with the bricks `more` that
    /// [`Bodies::index_more`] indexed it under: the list
    /// [`Bodies::index_body`] makes.
    pub(super) fn merge_bricks(&self, b: &mut Body, mut more: Vec<BKey>) {
        if !more.is_empty() {
            more.sort_unstable();
            more.dedup();
            // In place from the back, the bricks below the first new one
            // left where they are (a new list a tick, a sea's whole list
            // copied, was 0.5-2 ms on 108 of the run's ticks).
            let n = b.bricks.len();
            let keep = b.bricks.partition_point(|k| *k < more[0]);
            b.bricks.resize(n + more.len(), more[0]);
            let (mut i, mut j) = (n, more.len());
            while j > 0 {
                let w = i + j - 1;
                if i > keep && b.bricks[i - 1] > more[j - 1] {
                    b.bricks[w] = b.bricks[i - 1];
                    i -= 1;
                } else {
                    b.bricks[w] = more[j - 1];
                    j -= 1;
                }
            }
        }
        #[cfg(test)]
        {
            let mut whole = Self::default();
            let mut c = b.clone();
            whole.index_body(&mut c);
            assert_eq!(c.bricks, b.bricks, "index_more: brick list");
            assert_eq!(c.cols, b.cols, "index_more: sea columns");
            for k in &b.bricks {
                assert!(
                    self.index
                        .get(k)
                        .is_some_and(|ids| ids.binary_search(&b.id).is_ok()),
                    "index_more: {k:?} unindexed"
                );
            }
        }
    }

    /// [`Bodies::index_body`] of sea `b` (no region or held groups), still
    /// indexed by its brick list, after its water grew: the bricks it did
    /// not have indexed and merged into its list (a sea's 189, 000 bricks
    /// unindexed and indexed again whole for a merge). `false`, changing
    /// nothing, when a listed brick holds none of it.
    pub(super) fn index_grown(&mut self, b: &mut Body) -> bool {
        debug_assert!(b.infinite && b.shape.region.is_empty() && b.shape.held.is_empty());
        let mut new = Vec::new();
        let mut old = b.bricks.iter().peekable();
        for k in b.owned.keys() {
            if old.next_if(|o| *o < k).is_some() {
                return false;
            }
            if old.next_if(|o| *o == k).is_none() {
                new.push(*k);
            }
        }
        if old.next().is_some() {
            return false;
        }
        b.rev = b.rev.wrapping_add(1);
        let mut more = Vec::new();
        self.index_more(b, new.into_iter(), &mut more);
        self.merge_bricks(b, more);
        true
    }

    pub(super) fn unindex_body(&mut self, b: &Body) {
        for k in &b.bricks {
            if let Some(ids) = self.index.get_mut(k) {
                ids.retain(|&i| i != b.id);
                if ids.is_empty() {
                    self.index.remove(k);
                }
            }
        }
    }
}
