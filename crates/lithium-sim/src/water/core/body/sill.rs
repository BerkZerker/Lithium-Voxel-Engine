//! A body over its cap where other water touches its cap layer (a sill,
//! [`Cap::Contact`](super::Cap::Contact)).
//!
//! The water over the cap would run over the sill. Into a body whose
//! level stands under the sill it runs as a spill would: that body takes
//! the excess (a sea books it). When every body at the sill stands at or
//! over it, the levels meet there and the bodies merge, all of them at
//! once, and the merged body is found again from all their seeds; its
//! level, over the sill with the excess, joins the parts. Merging one at
//! a time left the level capped at the next contact, so the parts never
//! joined: the next refresh, from one seed, split them off again, and
//! they met the sill and merged again, every round of every tick.

use super::cells::F;
use super::{Bodies, Body};
use crate::water::Ledger;

impl Bodies {
    /// Body `b`, over its cap at a sill with `excess` fill over it: it
    /// pours the excess into a body there under the sill, or merges with
    /// every body there (the lowest id keeps) and is refreshed again.
    /// Returns the body the refresh goes on with.
    pub(super) fn at_sill(&mut self, mut b: Body, excess: i64, ledger: &mut Ledger) -> Body {
        let sill = b.shape.cap_y() as i64 * F;
        let owners = self.owners_in(&b.shape.contacts, b.id);
        // A body not levelled yet (level 0: made this tick) stands where
        // its volume fills its voxels, as `split_off` shares it (the parts
        // a refresh split off took the excess one after another, each over
        // the sill in turn, before the last merged them all).
        let level_of = |ob: &Body| {
            if ob.level == 0 && !ob.infinite {
                super::cells::fill_level(&ob.owned, ob.volume)
            } else {
                ob.level
            }
        };
        let lower = owners
            .iter()
            .copied()
            .find(|o| self.list.get(o).is_some_and(|ob| level_of(ob) < sill));
        if let Some(o) = lower {
            let sea = self.list.get(&o).is_some_and(|ob| ob.infinite);
            if sea || !self.add_fill(o, excess) {
                ledger.sea += excess;
            }
            b.volume -= excess;
            b.excess = 0;
            return b;
        }
        // Water at the sill that no body owns and that is not waiting to be
        // found (outside the reach) cannot merge: the excess waits, without
        // finding the body again in every round of every tick (a river's 8
        // refreshes a tick, 170 ms). Its chunk coming into reach makes it a
        // body, whose refresh meets this one.
        if owners.is_empty() && super::cells::both(&b.shape.contacts, &self.loose).is_empty() {
            return b;
        }
        for o in owners {
            let Some(ob) = self.list.remove(&o) else {
                continue;
            };
            self.unindex_body(&ob);
            if o < b.id {
                let cur = std::mem::replace(&mut b, ob);
                Self::absorb(&mut b, cur, ledger);
            } else {
                Self::absorb(&mut b, ob, ledger);
            }
            b.join = true;
            b.parts_until = b.parts_until.max(sill);
        }
        self.dirty.insert(b.id);
        b
    }

    /// Body `b` (out of the list and the index, refreshed, over its cap at
    /// a sill) when the only body at the sill is a large one standing at
    /// it: the large one takes it in as a part: its water, volume and seeds
    /// join, its columns are the large body's next bounded refresh, and the
    /// parts are kept while the level stands at the sill. Ice cutting a few
    /// voxels off a lake's surface made small bodies that took the rain and
    /// merged back, a full refresh of the lake each time. `Some` gives `b`
    /// back for [`Bodies::at_sill`].
    pub(super) fn sill_take_in(&mut self, b: Body) -> Option<Body> {
        let sill = b.shape.cap_y() as i64 * F;
        let owners = self.owners_in(&b.shape.contacts, b.id);
        let Some(&l) = owners.first() else {
            return Some(b);
        };
        let fits = |x: &Body| x.written + b.written <= self.cells_cap();
        let ok = owners.len() == 1
            && !b.infinite
            && !b.restored
            && !b.bed
            && b.shape.held.is_empty()
            && self
                .list
                .get(&l)
                .is_some_and(|x| x.level == sill && self.patchable(x) && fits(x));
        if !ok {
            return Some(b);
        }
        let Some(mut into) = self.list.remove(&l) else {
            return Some(b);
        };
        into.volume += b.volume;
        into.written += b.written;
        super::cells::union(&mut into.owned, &b.owned);
        into.changed.extend(b.owned.keys().map(|k| (k.0, k.2)));
        into.seeds.extend(b.seeds.iter().copied());
        into.seeds.sort_by_key(|s| (s.z, s.y, s.x));
        into.seeds.dedup();
        into.parts_until = into.parts_until.max(sill);
        let keys = b.owned.keys().copied().collect();
        self.index_keys(&mut into, keys);
        self.dirty.insert(l);
        self.list.insert(l, into);
        None
    }
}
