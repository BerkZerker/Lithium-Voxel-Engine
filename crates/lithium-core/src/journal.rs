//! Level 0 writes as they happen: the record the tick simulation
//! (`lithium-sim`) reads to wake bricks, mark voxels disturbed and run
//! its on-place and on-neighbour-change rules.
//!
//! Every level 0 content change goes through [`World::store_brick`]
//! (brush edits, cuts, stamps, destroys, restores, simulation writes), so
//! the journal sees all of them and nothing else: streaming inserts,
//! evictions and restores of stored chunks are derivable and are not
//! changes. Recording is off until a simulation enables it, so a world
//! without one pays nothing. Entries are kept in application order,
//! which is deterministic (commands apply in log order, simulation
//! writes in key order).

use glam::IVec3;

use crate::brick::Brick;
use crate::world::World;

/// Who wrote a change: commands (players, games, destruction) or the tick
/// simulation itself. On-place rules react to commands only; waking
/// follows all of them, the disturbed mask all but a water body's level
/// redraw.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ChangeSource {
    /// A command (or anything else outside the simulation).
    #[default]
    Command,
    /// The tick simulation's own writes.
    Simulation,
    /// The water simulation's writes (`lithium_sim::water`): they wake
    /// rule bricks like simulation writes, but never wake the water
    /// itself again.
    Water,
    /// A still water body redrawing its own voxels at a new level (the
    /// level its volume stands at moved a layer): written by the water
    /// like [`ChangeSource::Water`], waking rule bricks, but disturbing
    /// no voxel. A level is not a disturbance (a 0.07-voxel rise of a
    /// brim-full pond wrote its next layer whole and exposed all of it to
    /// the freezing rule).
    WaterLevel,
}

impl ChangeSource {
    /// Whether the water simulation wrote it (moved water or a level).
    pub fn is_water(self) -> bool {
        matches!(self, Self::Water | Self::WaterLevel)
    }
}

/// One level 0 brick write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrickChange {
    /// Global level 0 brick coordinate (voxel `>> 3`).
    pub brick: IVec3,
    /// Voxels whose material changed: bit `x + y*8 + z*64` (word `z`,
    /// bit `y*8 + x`, the occupancy layout).
    pub changed: [u64; 8],
    /// Of `changed`, the voxels that held the world's water (the first
    /// flowing material, [`crate::MaterialRegistry::first_liquid`])
    /// before the write, so the water can book what a write displaced or
    /// removed.
    pub water_before: [u64; 8],
    /// Clock step of the write ([`crate::WorldClock::step`]; the
    /// simulation converts it to its own tick rate).
    pub step: u64,
    /// Who wrote it.
    pub source: ChangeSource,
}

/// The journal of level 0 writes (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct ChangeJournal {
    enabled: bool,
    source: ChangeSource,
    entries: Vec<BrickChange>,
}

impl ChangeJournal {
    /// Start recording writes.
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// Stop recording and drop what was recorded.
    pub fn disable(&mut self) {
        self.enabled = false;
        self.entries.clear();
    }

    /// Whether writes are recorded.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turn recording on or off keeping what was recorded; returns the
    /// previous state (a client's predicted edits, which the simulation
    /// must never see: networking.md §7).
    pub fn set_recording(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.enabled, on)
    }

    /// Attribute the following writes to `source`; returns the previous
    /// source (put it back afterwards).
    pub fn set_source(&mut self, source: ChangeSource) -> ChangeSource {
        std::mem::replace(&mut self.source, source)
    }

    /// Who the following writes are attributed to.
    pub fn source(&self) -> ChangeSource {
        self.source
    }

    /// Entries recorded and not taken yet.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when nothing waits.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries recorded and not taken yet, in application order.
    pub fn entries(&self) -> &[BrickChange] {
        &self.entries
    }

    /// Move every recorded entry into `out` (cleared first) in
    /// application order; the journal keeps `out`'s old allocation, so
    /// swapping two buffers each tick allocates nothing.
    pub fn take_into(&mut self, out: &mut Vec<BrickChange>) {
        out.clear();
        std::mem::swap(&mut self.entries, out);
    }

    /// Replace what was recorded with `entries` (a loaded save's: writes
    /// the simulation had not read when the save was made).
    pub fn restore(&mut self, entries: Vec<BrickChange>) {
        self.entries = entries;
    }

    /// Forget what was recorded (a reset or reloaded world).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn record(&mut self, brick: IVec3, changed: [u64; 8], water_before: [u64; 8], step: u64) {
        self.entries.push(BrickChange {
            brick,
            changed,
            water_before,
            step,
            source: self.source,
        });
    }
}

/// Of the voxels of `changed`, those that held material `water` in `old`
/// ([`BrickChange::water_before`]; empty when `water` is `None`).
pub fn water_mask(old: &Brick, changed: &[u64; 8], water: Option<u8>) -> [u64; 8] {
    let Some(water) = water else {
        return [0; 8];
    };
    let splat = u64::from_le_bytes([water; 8]);
    let mut m = [0u64; 8];
    for (z, word) in m.iter_mut().enumerate() {
        if changed[z] == 0 {
            continue;
        }
        let mut w = 0u64;
        for k in 0..8 {
            let x = eight(&old.voxels, z * 64 + k * 8) ^ splat;
            w |= (!nonzero_bytes(x) & 0xFF) << (k * 8);
        }
        *word = w & changed[z];
    }
    m
}

/// Bit mask of the voxels that differ between two bricks.
pub fn diff_mask(a: &Brick, b: &Brick) -> [u64; 8] {
    std::array::from_fn(|z| {
        let mut w = 0u64;
        for k in 0..8 {
            let x = eight(&a.voxels, z * 64 + k * 8) ^ eight(&b.voxels, z * 64 + k * 8);
            w |= nonzero_bytes(x) << (k * 8);
        }
        w
    })
}

/// Voxels `i..i + 8` as one little-endian word (voxel `i + j` in byte `j`).
#[inline]
fn eight(voxels: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(voxels[i..i + 8].try_into().expect("eight voxels"))
}

/// Bit `j` set where byte `j` of `x` is not zero (8 bits): each byte's
/// high bit marks it, and one multiply gathers the eight high bits into
/// the top byte (the partial products land on distinct bits, so nothing
/// carries).
#[inline]
fn nonzero_bytes(x: u64) -> u64 {
    const LOW7: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let t = (((x & LOW7) + LOW7) | x) & HIGH;
    (t >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56
}

impl World {
    /// Record a level 0 write of brick `brick` of chunk `coord` that
    /// changed the voxels of `changed` (nothing when it is empty; called
    /// by [`World::store_brick`]).
    pub(crate) fn journal_record(
        &mut self,
        coord: IVec3,
        brick: usize,
        changed: [u64; 8],
        water_before: [u64; 8],
    ) {
        if changed != [0; 8] {
            let key = World::brick_key(coord, brick);
            let step = self.clock.step;
            if self.changes.is_enabled() {
                self.changes.record(key, changed, water_before, step);
            }
            if self.observe.is_enabled() {
                let source = self.changes.source();
                self.observe.record_change(BrickChange {
                    brick: key,
                    changed,
                    water_before,
                    step,
                    source,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::UVec3;

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::packed::PackedChunk;
    use crate::testutil::mat::{DIRT, STONE};

    #[test]
    fn records_level0_writes_only_while_enabled() {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            w.insert_packed(0, c, &PackedChunk::uniform(STONE)).unwrap();
        }
        w.set_voxel(0, IVec3::new(1, 2, 3), DIRT).unwrap();
        assert!(w.changes.is_empty());
        w.changes.enable();
        assert!(w.changes.is_empty(), "inserts are not changes");
        w.clock.step = 13;
        w.set_voxel(0, IVec3::new(9, 2, 3), DIRT).unwrap();
        w.set_voxel(0, IVec3::new(9, 2, 3), DIRT).unwrap();
        let prev = w.changes.set_source(ChangeSource::Simulation);
        w.set_voxel(0, IVec3::new(-1, 0, 0), 0).unwrap();
        w.changes.set_source(prev);
        let mut out = Vec::new();
        w.changes.take_into(&mut out);
        assert_eq!(out.len(), 2, "a write that changes nothing is not recorded");
        assert_eq!(out[0].brick, IVec3::new(1, 0, 0));
        assert_eq!(out[0].step, 13);
        assert_eq!(out[0].source, ChangeSource::Command);
        let i = 1 + 2 * 8 + 3 * 64;
        assert_eq!(out[0].changed[i >> 6], 1 << (i & 63));
        assert_eq!(out[1].brick, IVec3::new(-1, 0, 0));
        assert_eq!(out[1].source, ChangeSource::Simulation);
        assert!(w.changes.is_empty());
    }

    #[test]
    fn masks_match_a_voxel_by_voxel_comparison() {
        let mut x = 0x2545_F491u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for round in 0..64 {
            let mut a = Brick::EMPTY;
            let mut b = Brick::EMPTY;
            for i in 0..512 {
                // Few materials, so equal voxels and the water are common.
                let m = (next() % [2, 4, 256][round % 3]) as u8;
                a.set_index(i, m);
                b.set_index(
                    i,
                    if next() % 3 == 0 {
                        (next() % 4) as u8
                    } else {
                        m
                    },
                );
            }
            let mut want = [0u64; 8];
            for i in 0..512 {
                if a.voxels[i] != b.voxels[i] {
                    want[i >> 6] |= 1 << (i & 63);
                }
            }
            let changed = diff_mask(&a, &b);
            assert_eq!(changed, want, "round {round}");
            for water in [None, Some(0), Some(1), Some(3), Some(255)] {
                let mut want_w = [0u64; 8];
                for i in 0..512 {
                    if changed[i >> 6] >> (i & 63) & 1 != 0 && Some(a.voxels[i]) == water {
                        want_w[i >> 6] |= 1 << (i & 63);
                    }
                }
                assert_eq!(water_mask(&a, &changed, water), want_w, "round {round}");
            }
        }
    }
}
