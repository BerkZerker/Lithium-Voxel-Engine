//! Scheduled ticks in a hashed timing wheel (simulation-math §12;
//! Varghese and Lauck's scheme 6): 256 slots by due tick for the near
//! future, an ordered overflow map for far entries, and a list for entries
//! that are already due. Insertion is O(1) (O(log n) for far entries,
//! once each); the tick sorts its due entries by brick, then
//! `(priority, voxel z, y, x, rule, payload)`, so execution order never
//! depends on insertion order or on which worker scheduled first.
//! Cancellation is lazy: rules check at fire time that the voxel still is
//! what the payload says.

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::hash::mix64;

use crate::rule::RuleId;

/// Slots in the wheel (12.8 s at 20 ticks per second).
pub const WHEEL_SLOTS: u64 = 256;

/// A scheduled tick: rule `rule` runs on `voxel` at tick `due`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scheduled {
    /// Tick it runs at.
    pub due: u64,
    /// Order within a tick (lower first).
    pub prio: i8,
    /// Global level 0 voxel.
    pub voxel: IVec3,
    /// The rule.
    pub rule: RuleId,
    /// Rule data (what a burning voxel was, a stage, the expected
    /// variant).
    pub payload: u16,
}

/// Sort key of an entry within its tick: priority, voxel (z, y, x),
/// rule, payload.
pub type EntryKey = (i8, i32, i32, i32, u16, u16);

impl Scheduled {
    /// The order within a tick.
    #[inline]
    pub fn key(&self) -> EntryKey {
        (
            self.prio,
            self.voxel.z,
            self.voxel.y,
            self.voxel.x,
            self.rule.0,
            self.payload,
        )
    }

    /// A fixed 64-bit digest of the entry (for the state hash).
    pub fn digest(&self) -> u64 {
        let v = self.voxel;
        let a = mix64(self.due ^ ((self.rule.0 as u64) << 48) ^ ((self.payload as u64) << 32));
        let b = (v.x as u32 as u64) | ((v.y as u32 as u64) << 32);
        mix64(a ^ mix64(b ^ ((v.z as u32 as u64) << 8) ^ (self.prio as u8 as u64)))
    }

    /// Level 0 chunk of the entry's voxel.
    #[inline]
    pub fn chunk(&self) -> IVec3 {
        self.voxel >> 6
    }
}

/// The wheel (see the module docs).
#[derive(Debug, Clone)]
pub struct TimerWheel {
    slots: Vec<Vec<Scheduled>>,
    overflow: BTreeMap<(u64, u64), Scheduled>,
    late: Vec<Scheduled>,
    /// The next tick [`TimerWheel::drain`] takes.
    next: u64,
    seq: u64,
    len: usize,
    digest: u64,
}

impl Default for TimerWheel {
    fn default() -> Self {
        Self::new(0)
    }
}

impl TimerWheel {
    /// An empty wheel whose next drain is tick `next`.
    pub fn new(next: u64) -> Self {
        Self {
            slots: (0..WHEEL_SLOTS).map(|_| Vec::new()).collect(),
            overflow: BTreeMap::new(),
            late: Vec::new(),
            next,
            seq: 0,
            len: 0,
            digest: 0,
        }
    }

    /// The next tick [`TimerWheel::drain`] takes.
    pub fn next_tick(&self) -> u64 {
        self.next
    }

    /// Entries waiting.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when nothing waits.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Order-independent digest of every waiting entry (wrapping sum of
    /// [`Scheduled::digest`]).
    pub fn digest(&self) -> u64 {
        self.digest
    }

    /// Add `e`. An entry due before the next drained tick runs at that
    /// tick (entries a thaw found due at once).
    pub fn insert(&mut self, e: Scheduled) {
        self.len += 1;
        self.digest = self.digest.wrapping_add(e.digest());
        if e.due < self.next {
            self.late.push(e);
        } else if e.due < self.next + WHEEL_SLOTS {
            self.slots[(e.due % WHEEL_SLOTS) as usize].push(e);
        } else {
            self.seq += 1;
            self.overflow.insert((e.due, self.seq), e);
        }
    }

    /// Take every entry due at tick `t` (and any overdue one) into `out`
    /// (cleared first), in no set order (the tick sorts them). Ticks are
    /// drained in order; draining a later tick drains the ones in between.
    pub fn drain(&mut self, t: u64, out: &mut Vec<Scheduled>) {
        out.clear();
        out.append(&mut self.late);
        while self.next <= t {
            let slot = &mut self.slots[(self.next % WHEEL_SLOTS) as usize];
            out.append(slot);
            self.next += 1;
            // Far entries entering the horizon move into their slot.
            while let Some(e) = self.overflow.first_entry() {
                if e.key().0 >= self.next + WHEEL_SLOTS {
                    break;
                }
                let e = e.remove();
                self.slots[(e.due % WHEEL_SLOTS) as usize].push(e);
            }
        }
        for e in out.iter() {
            self.len -= 1;
            self.digest = self.digest.wrapping_sub(e.digest());
        }
    }

    /// Remove and return (into `out`, appended) every entry whose voxel
    /// lies in a level 0 chunk for which `pick` is true.
    pub fn remove_where(&mut self, mut pick: impl FnMut(IVec3) -> bool, out: &mut Vec<Scheduled>) {
        let before = out.len();
        let mut take = |v: &mut Vec<Scheduled>| {
            let mut i = 0;
            while i < v.len() {
                if pick(v[i].chunk()) {
                    out.push(v.swap_remove(i));
                } else {
                    i += 1;
                }
            }
        };
        take(&mut self.late);
        for s in &mut self.slots {
            take(s);
        }
        let far: Vec<(u64, u64)> = self
            .overflow
            .iter()
            .filter(|(_, e)| pick(e.chunk()))
            .map(|(k, _)| *k)
            .collect();
        for k in far {
            if let Some(e) = self.overflow.remove(&k) {
                out.push(e);
            }
        }
        for e in &out[before..] {
            self.len -= 1;
            self.digest = self.digest.wrapping_sub(e.digest());
        }
    }

    /// Every waiting entry, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = &Scheduled> + '_ {
        self.late
            .iter()
            .chain(self.slots.iter().flatten())
            .chain(self.overflow.values())
    }

    /// Drop everything and restart at tick `next`.
    pub fn reset(&mut self, next: u64) {
        *self = Self::new(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(due: u64, x: i32, rule: u16) -> Scheduled {
        Scheduled {
            due,
            prio: 0,
            voxel: IVec3::new(x, 0, 0),
            rule: RuleId(rule),
            payload: 0,
        }
    }

    /// Entries inserted in a scrambled order fire at their tick in key
    /// order; far entries migrate from the overflow on time; removal and
    /// the digest stay consistent.
    #[test]
    fn wheel_order() {
        let mut w = TimerWheel::new(10);
        let mut all = Vec::new();
        let mut h = 7u32;
        for i in 0..2000 {
            h = lithium_core::hash::hash_u32(h);
            let due = 10 + (h % 1500) as u64;
            let x = ((h >> 12) % 50) as i32 - 25;
            let entry = e(due, x, (i % 3) as u16);
            all.push(entry);
            w.insert(entry);
        }
        assert_eq!(w.len(), 2000);
        let mut out = Vec::new();
        let mut seen = 0;
        for t in 10..1510 {
            w.drain(t, &mut out);
            out.sort_unstable_by_key(Scheduled::key);
            let mut want: Vec<Scheduled> = all.iter().copied().filter(|x| x.due == t).collect();
            want.sort_unstable_by_key(Scheduled::key);
            assert_eq!(out, want, "tick {t}");
            seen += out.len();
        }
        assert_eq!(seen, 2000);
        assert!(w.is_empty() && w.digest() == 0);

        // Overdue inserts run at the next drain; removal by chunk.
        let mut w = TimerWheel::new(100);
        w.insert(e(50, 1, 0));
        w.insert(e(400, 70, 0));
        w.insert(e(120, 70, 1));
        let mut gone = Vec::new();
        w.remove_where(|c| c.x == 1, &mut gone);
        assert_eq!(gone.len(), 2);
        w.drain(100, &mut out);
        assert_eq!(out, vec![e(50, 1, 0)]);
        assert_eq!(w.len(), 0);
        assert_eq!(w.digest(), 0);
    }
}
