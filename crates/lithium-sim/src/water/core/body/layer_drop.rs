//! A level drop inside a bounded refresh (water-math §22): a patch whose
//! level falls out of the layers it then clears does not mark every
//! column it cleared as changed, which would make the next round refresh
//! the lake in full (a dig's draining lake read 26 ms and 6.9 M voxels at
//! every layer it lost). What that full refresh finds is known without it
//! when:
//!
//! - **The water is still one part.** Every part of the water left must
//!   touch the cleared voxels (the water was one part with them), so it
//!   is one part when the water beside them is: a flood of the body's
//!   water over the layers that water lies in only (one layer, the new
//!   top, for a lake losing its surface).
//! - **No held group touched them**, so every anchor stands.
//! - **The region from the lowest layer the drop changed** (the cleared
//!   layers, and the new partial layer whose side air the level takes)
//!   is found again by the immersion itself ([`shape::Climb`]), from the
//!   stored layers under it; its layers under the level must be the
//!   stored ones (else the level writes there: the full refresh decides).
//!
//! Otherwise the patch marks the columns and the full refresh runs.

use std::collections::BTreeMap;

use super::cells::{F, both};
use super::flood::{Cells, Layer, Reader, bkey, flood3, halo, insert, layers, lowest, minus};
use super::shape::{self, Cap, Climb, Shape};
use super::{Bodies, Body};

/// Voxels the split test's flood covers at most (past it the full
/// refresh decides).
const DROP_FLOOD: u64 = 1 << 21;

impl Bodies {
    /// After body `b`'s patch cleared `cleared` with its level fallen from
    /// `old_level`: whether its full refresh would find the water, level
    /// and shape the patch left (see the module docs). On `Some(y)` the
    /// shape's region and cap from layer `y` up are the full refresh's,
    /// for the index to follow.
    pub(super) fn settle_drop(
        &self,
        rd: &mut Reader<'_>,
        b: &mut Body,
        cleared: &Cells,
        old_level: i64,
    ) -> Option<i32> {
        let level = b.level;
        let s = &b.shape;
        if b.excess != 0
            || level >= old_level
            || level <= b.parts_until
            || s.puddle
            || s.counts.is_empty()
            || b.seeds.iter().any(|v| !b.owns(*v))
        {
            return None;
        }
        let cl = layers(cleared);
        let &c_lo = cl.keys().next()?;
        if s.held.iter().any(|h| h.anchor >= c_lo) {
            return None;
        }
        // 1. One part: the water beside the cleared voxels, flooded over
        //    its own layers.
        let near = both(&halo(cleared), &b.owned);
        let nl = layers(&near);
        let (&n_lo, &n_hi) = (nl.keys().next()?, nl.keys().next_back()?);
        let mut one = Cells::new();
        insert(&mut one, lowest(&near)?);
        let owned = &b.owned;
        let (part, over) = flood3(&one, DROP_FLOOD, &mut |gb| {
            let Some(m) = owned.get(&bkey(gb)) else {
                return [0; 8];
            };
            let keep = (0..8)
                .filter(|ly| (n_lo..=n_hi).contains(&(gb.y * 8 + ly)))
                .fold(0u64, |k, ly| k | 0xFF << (8 * ly));
            m.map(|w| w & keep)
        });
        if over || !minus(&near, &part).is_empty() {
            return None;
        }
        // 2. The pool from the layer under the drop up: the water but the
        //    held groups'. Its top is the level's top wet layer, and water
        //    lies under it (no puddle).
        let partial = (level.rem_euclid(F) != 0).then(|| level.div_euclid(F) as i32);
        let y0 = partial.map_or(c_lo, |p| p.min(c_lo));
        if y0 <= s.y_lo || y0 > s.cap_y() {
            return None;
        }
        let from = (y0 - 1) >> 3;
        let upper: Cells = owned
            .iter()
            .filter(|(k, _)| k.1 >= from)
            .map(|(k, m)| (*k, *m))
            .collect();
        let mut wl = layers(&upper);
        wl.retain(|y, _| *y >= y0 - 1);
        let mut held = Cells::new();
        for h in &s.held {
            for (k, m) in h.cells.iter().filter(|(k, _)| k.1 >= from) {
                let slot = held.entry(*k).or_insert([0; 8]);
                for z in 0..8 {
                    slot[z] |= m[z];
                }
            }
        }
        let hl = layers(&held);
        let mut pool: BTreeMap<i32, Layer> = BTreeMap::new();
        for (&y, l) in &wl {
            let h = hl.get(&y);
            let p: Layer = l
                .iter()
                .map(|(c, m)| (*c, m & !h.and_then(|h| h.get(c)).copied().unwrap_or(0)))
                .filter(|(_, m)| *m != 0)
                .collect();
            if !p.is_empty() {
                pool.insert(y, p);
            }
        }
        let &yt = pool.keys().next_back()?;
        let wet_top = ((level + F - 1).div_euclid(F) - 1) as i32;
        if yt != wet_top || yt < y0 || lowest(owned).is_none_or(|v| v.y >= yt) {
            return None;
        }
        // 3. The immersion from `y0`, as `shape::analyse` takes it there.
        let mut seeds_at: BTreeMap<i32, Layer> = BTreeMap::new();
        for (&y, l) in &pool {
            for (&c, &m) in l {
                let up = m & rd.layer(c, y + 1).0;
                if up != 0 {
                    *seeds_at.entry(y + 1).or_default().entry(c).or_insert(0) |= up;
                }
            }
        }
        if partial == Some(yt) {
            for (c, m) in shape::side(&pool[&yt]) {
                let a = m & rd.layer(c, yt).0;
                if a != 0 {
                    *seeds_at.entry(yt).or_default().entry(c).or_insert(0) |= a;
                }
            }
        }
        let under = pool.remove(&(y0 - 1)).unwrap_or_default();
        let prev: Layer = s
            .rows(y0 - 1)
            .iter()
            .map(|(c, m)| (*c, m & !under.get(c).copied().unwrap_or(0)))
            .filter(|(_, m)| *m != 0)
            .collect();
        let mut t = Shape {
            y_lo: s.y_lo,
            top: yt + 1,
            ..Default::default()
        };
        let (frontier, walls) = (rd.frontier, rd.walls);
        rd.frontier = false;
        rd.walls = true;
        let sea = |c: (i32, i32), y: i32| self.sea_row(c, y);
        Climb {
            wl: &wl,
            pool,
            seeds_at,
            prev,
            cum: s.below(y0),
            y: y0,
        }
        .run(rd, &mut t, b.volume, self.cells_cap(), &sea);
        let met = rd.frontier;
        (rd.frontier, rd.walls) = (frontier, walls);
        if met || matches!(t.cap, None | Some(Cap::Frontier)) {
            return None;
        }
        // 4. The layers the level wets are the stored ones.
        let n = (y0 - s.y_lo) as usize;
        let wet = (wet_top - y0 + 1) as usize;
        if t.region.len() < wet
            || s.region.len() < n + wet
            || t.region[..wet] != s.region[n..n + wet]
        {
            return None;
        }
        let held_fill = s.held_count() as i64 * F;
        let s = &mut b.shape;
        s.region.truncate(n);
        s.counts.truncate(n);
        s.region.append(&mut t.region);
        s.counts.append(&mut t.counts);
        s.cap = t.cap;
        s.contacts = t.contacts;
        s.top = t.top;
        debug_assert_eq!(
            s.level_of(b.volume - held_fill),
            (level, 0),
            "a drop's level"
        );
        Some(y0)
    }
}
