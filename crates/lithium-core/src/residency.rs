//! Which level 0 chunks the simulation sees as loaded, and the *load
//! track* that makes a replay see what the recorded run saw.
//!
//! The player's walk, object physics and the tick simulation's region all
//! act only where level 0 chunks are loaded ([`World::level0_resident`]):
//! a player holds still and an object freezes over terrain that has not
//! streamed in. Which chunks are loaded at a step depends on how far a
//! machine's streaming got, which no command records. So a recording also
//! keeps every change of the loaded set with the step it held from
//! ([`Residency::record`], taken at each step's head, where the set
//! cannot change until the next), and a replay, which streams everything
//! in, answers from that track instead ([`Residency::replay`]): a chunk
//! counts as loaded only while both say so.

use std::collections::{HashSet, VecDeque};

use glam::IVec3;

use crate::world::World;

/// A change of the loaded set: from `step` on, chunk `coord` is loaded
/// (`true`) or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResidencyEvent {
    /// The step it holds from.
    pub step: u64,
    /// The level 0 chunk.
    pub coord: IVec3,
    /// Loaded from then on.
    pub loaded: bool,
}

/// A recorded load track: the loaded set's changes and the level 0
/// window's moves, each from the step head it took effect at.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LoadTrack {
    /// The loaded set's changes, by step, then loaded before unloaded,
    /// then coordinate (z, y, x): the order the recording codec keeps.
    pub changes: Vec<ResidencyEvent>,
    /// `(step, origin)`: level 0's window origin from that step on. The
    /// window's move drops the leaving chunks' side state (wear,
    /// attributes, water levels, stored simulation), so a replay moves it
    /// at the same step, not at the anchor's.
    pub windows: Vec<(u64, IVec3)>,
}

/// The world's side of the load track: recording it, or answering from a
/// recorded one. Neither saved nor hashed; a session setting.
#[derive(Debug, Clone, Default)]
pub struct Residency {
    /// While recording: the set at the last step head and the changes so
    /// far.
    recording: Option<Recording>,
    /// While replaying: the changes not applied yet, oldest first.
    track: VecDeque<ResidencyEvent>,
    /// While replaying: the chunks the track says are loaded now.
    gate: Option<HashSet<IVec3>>,
}

#[derive(Debug, Clone, Default)]
struct Recording {
    last: HashSet<IVec3>,
    origin: Option<IVec3>,
    track: LoadTrack,
}

impl Residency {
    /// Start recording the loaded set (from the next step head).
    pub fn record(&mut self) {
        self.recording = Some(Recording::default());
    }

    /// Stop recording; the track recorded.
    pub fn take_recording(&mut self) -> LoadTrack {
        self.recording.take().map(|r| r.track).unwrap_or_default()
    }

    /// Answer from `events` (a recording's [`LoadTrack::changes`]) from
    /// now on: nothing is loaded until an event says so. The window's
    /// moves are the replay driver's to make (it streams).
    pub fn replay(&mut self, events: Vec<ResidencyEvent>) {
        self.track = events.into();
        self.gate = Some(HashSet::new());
    }

    /// While replaying: how many chunks the track has loaded that this
    /// world has not (each one acts as unloaded here and loaded in the
    /// original, so the replay can drift).
    pub fn unmet(&self, world: &World) -> usize {
        self.gate.as_ref().map_or(0, |g| {
            g.iter()
                .filter(|&&c| world.chunk_ref(0, c) == crate::refs::ChunkRef::UNLOADED)
                .count()
        })
    }

    /// Whether the track allows chunk `c` (always without one).
    #[inline]
    pub(crate) fn allows(&self, c: IVec3) -> bool {
        self.gate.as_ref().is_none_or(|g| g.contains(&c))
    }
}

impl World {
    /// Level 0 chunk `c`'s reference as the simulation reads it:
    /// `UNLOADED` where a replay's load track says the original had not
    /// loaded it, so the reads agree with [`World::level0_resident`].
    #[inline]
    pub fn level0_ref(&self, c: IVec3) -> crate::refs::ChunkRef {
        if self.residency.allows(c) {
            self.chunk_ref(0, c)
        } else {
            crate::refs::ChunkRef::UNLOADED
        }
    }

    /// Level 0 voxel `v` as the simulation reads it: air where a replay's
    /// load track says the original had not loaded its chunk (what an
    /// unloaded chunk reads as).
    #[inline]
    pub fn level0_voxel(&self, v: IVec3) -> u8 {
        if self.residency.allows(crate::coords::voxel_to_chunk(v)) {
            self.get_voxel(0, v)
        } else {
            0
        }
    }

    /// The head of step `self.clock.step`: record the loaded set's
    /// changes, or apply the track's up to this step
    /// ([`crate::Session`] calls it before the step's commands).
    pub fn residency_step(&mut self) {
        let step = self.clock.step;
        if let Some(gate) = self.residency.gate.as_mut() {
            while let Some(e) = self.residency.track.front().filter(|e| e.step <= step) {
                if e.loaded {
                    gate.insert(e.coord);
                } else {
                    gate.remove(&e.coord);
                }
                self.residency.track.pop_front();
            }
        }
        if self.residency.recording.is_none() {
            return;
        }
        let level = &self.levels[0];
        let now: HashSet<IVec3> = level
            .window_coords()
            .filter(|&c| level.chunk_ref(c) != crate::refs::ChunkRef::UNLOADED)
            .collect();
        let Some(rec) = self.residency.recording.as_mut() else {
            return;
        };
        if rec.origin != Some(level.origin) {
            rec.origin = Some(level.origin);
            rec.track.windows.push((step, level.origin));
        }
        let events = &mut rec.track.changes;
        let start = events.len();
        events.extend(
            now.difference(&rec.last)
                .map(|&coord| ResidencyEvent {
                    step,
                    coord,
                    loaded: true,
                })
                .chain(rec.last.difference(&now).map(|&coord| ResidencyEvent {
                    step,
                    coord,
                    loaded: false,
                })),
        );
        events[start..].sort_unstable_by_key(|e| (!e.loaded, e.coord.z, e.coord.y, e.coord.x));
        rec.last = now;
    }
}
