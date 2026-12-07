//! A sea found with more water than a tick takes in: it is made from its
//! first [`JOIN_BRICKS_PER_TICK`] bricks and the rest of the water its
//! flood reached joins it that many bricks a tick, discovery waiting
//! meanwhile. Its index and the loose water's take-out cost every brick: a
//! sea's 38,000 at once were 8 ms of its 37 ms tick.

use super::cells::{take_out, union};
use super::flood::{BKey, Cells, count, unbkey};
use super::{Bodies, discover::FLOOD_BRICKS_PER_TICK};

/// Bricks of a found sea's water joined to it a tick.
pub(crate) const JOIN_BRICKS_PER_TICK: usize = 2 * FLOOD_BRICKS_PER_TICK as usize;

/// The water a found sea has yet to take (derived, not saved: a save's
/// settle joins it whole).
#[derive(Debug)]
pub(crate) struct Joining {
    id: u32,
    rest: Cells,
}

impl Bodies {
    /// Bricks of a found sea it takes in a tick.
    fn join_bricks(&self) -> usize {
        if self.join == 0 {
            JOIN_BRICKS_PER_TICK
        } else {
            self.join
        }
    }

    /// Make sea `id` of the first bricks of `w` (in key order), the rest
    /// to join it in the next ticks: the rest, empty when all of it fits.
    pub(super) fn split_join(&self, w: &mut Cells) -> Cells {
        if self.settling {
            return Cells::new();
        }
        match w.keys().nth(self.join_bricks()).copied() {
            Some(k) => w.split_off(&k),
            None => Cells::new(),
        }
    }

    /// Let sea `id` take `rest` over the next ticks.
    pub(super) fn start_join(&mut self, id: u32, rest: Cells) {
        if !rest.is_empty() {
            self.joining = Some(Joining { id, rest });
        }
    }

    /// Join the next bricks of the found sea's water to it, all of them
    /// when settling: whether discovery waits for more. Water a body
    /// took meanwhile stays that body's.
    pub(super) fn join_rest(&mut self, ledger: &mut crate::water::Ledger) -> bool {
        let Some(mut j) = self.joining.take() else {
            return false;
        };
        let Some(mut b) = self.list.remove(&j.id) else {
            // Merged away: its water is loose and found again.
            return false;
        };
        let limit = if self.settling {
            usize::MAX
        } else {
            self.join_bricks().saturating_sub(self.joined)
        };
        if limit == 0 {
            self.list.insert(j.id, b);
            self.joining = Some(j);
            return true;
        }
        let mut add = Cells::new();
        while add.len() < limit {
            let Some((k, m)) = j.rest.pop_first() else {
                break;
            };
            let o = self.owned_in(unbkey(k));
            let m: [u64; 8] = std::array::from_fn(|z| m[z] & !o[z]);
            if m != [0; 8] {
                add.insert(k, m);
            }
        }
        self.joined += add.len();
        self.cost.bricks_joined += add.len() as u32;
        take_out(&mut self.loose, &add);
        // A sea keeps no volume: the still pieces' balance is its.
        ledger.sea += self.still.claim(&add);
        b.written += count(&add);
        union(&mut b.owned, &add);
        let mut more = Vec::new();
        self.index_more(&mut b, add.keys().copied(), &mut more);
        self.merge_bricks(&mut b, more);
        self.list.insert(j.id, b);
        if j.rest.is_empty() {
            self.wake_found(j.id);
            return false;
        }
        self.joining = Some(j);
        true
    }

    /// Sea `from` was folded into sea `to`: the water `from` had yet to
    /// take is `to`'s.
    pub(super) fn rename_joining(&mut self, from: u32, to: u32) {
        if let Some(j) = &mut self.joining
            && j.id == from
        {
            j.id = to;
        }
    }

    /// A write took the voxels `gone` of brick `k` out of the water a
    /// found sea has yet to take.
    pub(super) fn edit_joining(&mut self, k: BKey, gone: &[u64; 8]) {
        if let Some(j) = &mut self.joining
            && let Some(m) = j.rest.get_mut(&k)
        {
            for z in 0..8 {
                m[z] &= !gone[z];
            }
            if *m == [0; 8] {
                j.rest.remove(&k);
            }
        }
    }

    /// Brick `k` left the bodies' reach: its water leaves what the found
    /// sea has yet to take (taken in again with its chunk).
    pub(super) fn forget_joining(&mut self, k: BKey) {
        if let Some(j) = &mut self.joining {
            j.rest.remove(&k);
        }
    }
}
