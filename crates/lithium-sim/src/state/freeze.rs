//! Moving level 0 chunks between the active set and frozen [`SimRecord`]s
//! (simulation.md §8, §12): an entry scheduled into a frozen chunk goes
//! into its record, a chunk that leaves the loaded window (or whose
//! neighbours unload) freezes, one that comes back thaws, and a save
//! snapshots the active chunks as records. A frozen chunk's time stands
//! still: its entries keep the delays they had when it froze and run that
//! many ticks after it thaws, and its awake bricks miss nothing, so a fire
//! outside the loaded window pauses and burns on where it stopped. The
//! frozen records' entries count in the state hash as the wheel's do
//! ([`record_digest`]).

use glam::IVec3;
use lithium_core::{ScheduledRecord, SimRecord, World};

use super::{ActiveChunk, Key, SimState, chunk_voxel, from_chunk_voxel, key, unkey};
use crate::mask;
use crate::rule::RuleId;
use crate::wheel::Scheduled;

/// Wrapping sum of the digests of `r`'s entries (chunk `c`), as the wheel
/// digests them.
pub(crate) fn record_digest(c: IVec3, r: &SimRecord) -> u64 {
    r.scheduled.iter().fold(0u64, |acc, s| {
        let e = Scheduled {
            due: (r.tick as i64 + s.delay).max(0) as u64,
            prio: s.prio,
            voxel: from_chunk_voxel(c, s.voxel),
            rule: RuleId(s.rule),
            payload: s.payload,
        };
        acc.wrapping_add(e.digest())
    })
}

impl SimState {
    /// Insert an entry: into the wheel for an active chunk, into the
    /// chunk's frozen record otherwise, due its delay from `tick` after
    /// the chunk thaws.
    pub(crate) fn schedule(&mut self, world: &mut World, tick: u64, e: Scheduled) {
        let c = e.chunk();
        if let Some(a) = self.active.get_mut(&key(c)) {
            a.pending += 1;
            self.wheel.insert(e);
            return;
        }
        let mut rec = world.edited.take_sim_record(c).unwrap_or(SimRecord {
            tick,
            ..Default::default()
        });
        let delay = e.due as i64 - tick as i64;
        let stored = Scheduled {
            due: (rec.tick as i64 + delay).max(0) as u64,
            ..e
        };
        self.frozen_digest = self.frozen_digest.wrapping_add(stored.digest());
        rec.scheduled.push(ScheduledRecord {
            delay,
            prio: e.prio,
            voxel: chunk_voxel(e.voxel),
            rule: e.rule.0,
            payload: e.payload,
        });
        rec.scheduled.sort_unstable();
        world.edited.put_sim_record(c, rec);
    }

    /// [`SimState::schedule`] each of `run`, entries in one chunk: one
    /// lookup of the chunk (a placed fire bed's 1.8 million entries took 49
    /// ms by one each).
    pub(crate) fn schedule_run(&mut self, world: &mut World, tick: u64, run: &[Scheduled]) {
        let Some(e) = run.first() else {
            return;
        };
        if let Some(a) = self.active.get_mut(&key(e.chunk())) {
            a.pending += run.len() as u32;
            for &e in run {
                self.wheel.insert(e);
            }
            return;
        }
        for &e in run {
            self.schedule(world, tick, e);
        }
    }

    /// The record a chunk freezes into (`entries` are its wheel entries).
    fn record_of(a: &ActiveChunk, tick: u64, entries: &[Scheduled]) -> SimRecord {
        let mut scheduled: Vec<ScheduledRecord> = entries
            .iter()
            .map(|e| ScheduledRecord {
                delay: e.due as i64 - tick as i64,
                prio: e.prio,
                voxel: chunk_voxel(e.voxel),
                rule: e.rule.0,
                payload: e.payload,
            })
            .collect();
        scheduled.sort_unstable();
        SimRecord {
            tick,
            awake: a.awake,
            quiet: mask::iter(&a.awake)
                .filter(|&b| a.quiet[b] != 0)
                .map(|b| (b as u16, a.quiet[b]))
                .collect(),
            disturbed: a
                .disturbed
                .iter()
                .filter(|(_, m)| mask::any(m))
                .map(|(&b, &m)| (b, m))
                .collect(),
            placed: a.placed.clone(),
            scheduled,
            attributes: a.attributes.clone(),
        }
    }

    /// Freeze the active chunks `chunks` (sorted keys) into `world`'s
    /// frozen records at `tick`. Returns how many froze.
    pub(crate) fn freeze(&mut self, world: &mut World, tick: u64, chunks: &[Key]) -> u32 {
        if chunks.is_empty() {
            return 0;
        }
        let mut entries = Vec::new();
        self.wheel
            .remove_where(|c| chunks.binary_search(&key(c)).is_ok(), &mut entries);
        entries.sort_unstable_by_key(|e| (key(e.chunk()), e.due, e.key()));
        let mut n = 0;
        for k in chunks {
            let Some(a) = self.active.remove(k) else {
                continue;
            };
            let lo = entries.partition_point(|e| key(e.chunk()) < *k);
            let hi = entries.partition_point(|e| key(e.chunk()) <= *k);
            let rec = Self::record_of(&a, tick, &entries[lo..hi]);
            self.frozen_digest = self
                .frozen_digest
                .wrapping_add(record_digest(unkey(k), &rec));
            world.edited.put_sim_record(unkey(k), rec);
            n += 1;
        }
        n
    }

    /// Make chunk `c` active from `record` (or fresh), at `tick`: its
    /// entries go back into the wheel their delay after `tick` (those due
    /// at once all at `tick`); the ticks it spent frozen are not simulated.
    pub(crate) fn thaw(&mut self, c: IVec3, record: Option<SimRecord>, tick: u64) {
        let mut a = ActiveChunk::default();
        if let Some(r) = record {
            self.frozen_digest = self.frozen_digest.wrapping_sub(record_digest(c, &r));
            a.awake = r.awake;
            for &(b, q) in &r.quiet {
                a.quiet[b as usize] = q;
            }
            for (b, m) in r.disturbed {
                a.disturbed.insert(b, m);
            }
            a.attributes = r.attributes;
            if !r.placed.is_empty() {
                a.placed = r.placed;
                self.held.push(key(c));
            }
            for s in r.scheduled {
                a.pending += 1;
                self.wheel.insert(Scheduled {
                    due: tick + s.delay.max(0) as u64,
                    prio: s.prio,
                    voxel: from_chunk_voxel(c, s.voxel),
                    rule: RuleId(s.rule),
                    payload: s.payload,
                });
            }
        }
        self.active.insert(key(c), a);
    }

    /// The active chunks as records at `tick`, without changing anything
    /// (what a save writes for chunks being simulated).
    pub(crate) fn snapshot(&self, tick: u64) -> Vec<(IVec3, SimRecord)> {
        let mut entries: Vec<Scheduled> = self.wheel.iter().copied().collect();
        entries.sort_unstable_by_key(|e| (key(e.chunk()), e.due, e.key()));
        self.active
            .iter()
            .map(|(k, a)| {
                let lo = entries.partition_point(|e| key(e.chunk()) < *k);
                let hi = entries.partition_point(|e| key(e.chunk()) <= *k);
                (unkey(k), Self::record_of(a, tick, &entries[lo..hi]))
            })
            .filter(|(_, r)| !r.is_empty())
            .collect()
    }
}
