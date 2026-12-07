//! Placement records: one small record per
//! placement (pattern, pose, extent, seed, piece count), kept by serial
//! in a `BTreeMap` with an index from level 0 storage brick to the
//! records whose turned box covers it. Snapping reads the stored pose,
//! never the voxels ([`World::next_slots`]), so a long rotated wall does
//! not drift. A record is deleted once none of its piece voxels remain,
//! checked after any command that wrote into its storage bricks; undo,
//! redo ([`PlacementPatch`] in [`crate::command::Restore`]) and saves
//! carry records with the voxels.
//!
//! Records are world state for every machine (hashed, saved, recorded),
//! not per chunk: they stay in memory while their chunks stream out.

use std::collections::BTreeMap;

use glam::{I64Vec3, IVec3};

use super::pattern::{LocalBox, SlotKind};
use super::raster::{footprint, local_point};
use super::rotate::Yaw;
use super::{MAX_EXTENT, MAX_PATTERN_MATERIALS, Overlap, PlaceCommand, PlacePose};
use crate::attr::StructureByte;
use crate::consts::{BRICK_VOXELS, brick_coord};
use crate::world::World;

/// What a placement left behind for snapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlacementRecord {
    /// Serial (the command's).
    pub serial: u64,
    /// Pattern id (saved by name).
    pub pattern: u16,
    /// Anchor, 1/256 voxel.
    pub anchor: I64Vec3,
    /// Yaw, turns/65536.
    pub yaw: u16,
    /// The pattern's extent parameters.
    pub extent: [i32; MAX_EXTENT],
    /// Materials per slot (by name in saves).
    pub materials: [u8; MAX_PATTERN_MATERIALS],
    /// Shape seed.
    pub seed: u32,
    /// The overlap mode it was placed with.
    pub overlap: Overlap,
    /// Pieces it wrote at least one voxel of.
    pub pieces: u32,
}

impl PlacementRecord {
    /// The record of `place`, which wrote `pieces` pieces.
    pub fn from_command(place: &PlaceCommand, pieces: u32) -> Self {
        Self {
            serial: place.serial,
            pattern: place.pattern,
            anchor: place.anchor,
            yaw: place.yaw,
            extent: place.extent,
            materials: place.materials,
            seed: place.seed,
            overlap: place.overlap,
            pieces,
        }
    }

    /// The command that placed it (what patterns classify against).
    pub fn command(&self) -> PlaceCommand {
        PlaceCommand {
            pattern: self.pattern,
            anchor: self.anchor,
            yaw: self.yaw,
            extent: self.extent,
            materials: self.materials,
            seed: self.seed,
            overlap: self.overlap,
            serial: self.serial,
        }
    }

    /// Its pose.
    pub fn pose(&self) -> PlacePose {
        PlacePose {
            anchor: self.anchor,
            yaw: self.yaw,
        }
    }
}

/// One record to write back in a restore: `None` deletes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementPatch {
    /// The record's serial.
    pub serial: u64,
    /// Its value.
    pub record: Option<PlacementRecord>,
}

#[derive(Debug, Clone)]
struct Entry {
    record: PlacementRecord,
    /// Storage bricks its turned box covers (the index keys).
    footprint: Vec<IVec3>,
}

/// The world's placement records ([`World::placements`]).
#[derive(Debug, Clone, Default)]
pub struct Placements {
    records: BTreeMap<u64, Entry>,
    /// Storage brick `(z, y, x)` to record serials, ascending.
    index: BTreeMap<(i32, i32, i32), Vec<u64>>,
    /// Indexed storage bricks commands wrote since the last check.
    touched: Vec<IVec3>,
    next_serial: u64,
}

fn key(k: IVec3) -> (i32, i32, i32) {
    (k.z, k.y, k.x)
}

impl Placements {
    /// Number of records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The record with `serial`.
    pub fn get(&self, serial: u64) -> Option<&PlacementRecord> {
        self.records.get(&serial).map(|e| &e.record)
    }

    /// The records in serial order.
    pub fn iter(&self) -> impl Iterator<Item = &PlacementRecord> + '_ {
        self.records.values().map(|e| &e.record)
    }

    /// Serials of the records whose box covers storage brick `brick`.
    pub fn at_brick(&self, brick: IVec3) -> &[u64] {
        self.index.get(&key(brick)).map_or(&[], Vec::as_slice)
    }

    /// The serial the next allocation returns.
    pub fn next_serial(&self) -> u64 {
        self.next_serial
    }

    /// Set the serial counter (loading a save).
    pub(crate) fn set_next_serial(&mut self, next: u64) {
        self.next_serial = next;
    }

    /// A fresh serial.
    pub(crate) fn allocate(&mut self) -> u64 {
        let s = self.next_serial;
        self.next_serial += 1;
        s
    }

    /// Insert `record` with its footprint (replacing one of its serial)
    /// and move the counter past it.
    pub(crate) fn insert(&mut self, record: PlacementRecord, footprint: Vec<IVec3>) {
        self.remove(record.serial);
        for &k in &footprint {
            let list = self.index.entry(key(k)).or_default();
            if let Err(i) = list.binary_search(&record.serial) {
                list.insert(i, record.serial);
            }
        }
        self.next_serial = self.next_serial.max(record.serial + 1);
        self.records
            .insert(record.serial, Entry { record, footprint });
    }

    /// Delete record `serial`.
    pub(crate) fn remove(&mut self, serial: u64) -> Option<PlacementRecord> {
        let e = self.records.remove(&serial)?;
        for &k in &e.footprint {
            if let Some(list) = self.index.get_mut(&key(k)) {
                list.retain(|&s| s != serial);
                if list.is_empty() {
                    self.index.remove(&key(k));
                }
            }
        }
        Some(e.record)
    }

    /// A command wrote storage brick `brick`.
    #[inline]
    pub(crate) fn note_store(&mut self, brick: IVec3) {
        if self.index.contains_key(&key(brick)) && self.touched.last() != Some(&brick) {
            self.touched.push(brick);
        }
    }

    /// The touched bricks, emptied.
    pub(crate) fn take_touched(&mut self) -> Vec<IVec3> {
        std::mem::take(&mut self.touched)
    }

    /// Forget every record (the world was reset).
    pub(crate) fn clear(&mut self) {
        self.records.clear();
        self.index.clear();
        self.touched.clear();
        self.next_serial = 0;
    }

    fn footprint_of(&self, serial: u64) -> &[IVec3] {
        self.records
            .get(&serial)
            .map_or(&[], |e| e.footprint.as_slice())
    }
}

impl World {
    /// A fresh placement record serial (the authority's counter; a
    /// `Place` command moves it past the serial it carries).
    pub fn allocate_placement_serial(&mut self) -> u64 {
        self.placements.allocate()
    }

    /// The placement record with `serial`.
    pub fn placement(&self, serial: u64) -> Option<&PlacementRecord> {
        self.placements.get(serial)
    }

    /// Serials (ascending) of the records whose box covers a storage
    /// brick within `radius` voxels of voxel `v` on every axis.
    pub fn placements_near(&self, v: IVec3, radius: i32) -> Vec<u64> {
        let (lo, hi) = ((v - radius.max(0)) >> 3i32, (v + radius.max(0)) >> 3i32);
        let mut out = Vec::new();
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    out.extend_from_slice(self.placements.at_brick(IVec3::new(x, y, z)));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The newest record whose turned box holds voxel `v`'s centre.
    pub fn placement_at(&self, v: IVec3) -> Option<u64> {
        self.placements
            .at_brick(v >> 3i32)
            .iter()
            .rev()
            .copied()
            .find(|&s| {
                self.record_box(s)
                    .is_some_and(|(pose, yaw, b)| local_point(pose, &yaw, &b, v).is_some())
            })
    }

    /// The poses a snap offers next to record `serial` (same pattern,
    /// extent and yaw), from the stored pose: the pattern's slots turned
    /// by the yaw and added to the anchor.
    pub fn next_slots(&self, serial: u64) -> Vec<(SlotKind, PlacePose)> {
        let Some(r) = self.placements.get(serial) else {
            return Vec::new();
        };
        let Some(p) = self.patterns.get(r.pattern) else {
            return Vec::new();
        };
        let mut slots = Vec::new();
        p.next_slots(&r.command(), &mut slots);
        let yaw = Yaw::new(r.yaw);
        slots
            .into_iter()
            .map(|s| {
                let pose = PlacePose {
                    anchor: r.anchor + yaw.to_world(s.offset.as_i64vec3()),
                    yaw: r.yaw,
                };
                (s.kind, pose)
            })
            .collect()
    }

    /// Record `serial`'s pose, rotation and local bounds.
    pub(crate) fn record_box(&self, serial: u64) -> Option<(PlacePose, Yaw, LocalBox)> {
        let r = self.placements.get(serial)?;
        let p = self.patterns.get(r.pattern)?;
        Some((r.pose(), Yaw::new(r.yaw), p.bounds(&r.command())))
    }

    /// Insert `record`, computing its footprint from its pattern (none if
    /// the pattern is unknown: the record is kept but never found).
    pub(crate) fn insert_placement(&mut self, record: PlacementRecord) {
        let fp = self
            .patterns
            .get(record.pattern)
            .map(|p| footprint(record.pose(), p.bounds(&record.command())))
            .unwrap_or_default();
        self.placements.insert(record, fp);
    }

    /// Write a restore's record back exactly.
    pub(crate) fn put_placement(&mut self, patch: &PlacementPatch) {
        match patch.record {
            Some(r) => self.insert_placement(r),
            None => {
                self.placements.remove(patch.serial);
            }
        }
    }

    /// Delete the records none of whose piece voxels remain, among those
    /// covering a storage brick a command wrote since the last check.
    pub(crate) fn check_placements(&mut self) {
        let touched = self.placements.take_touched();
        if touched.is_empty() {
            return;
        }
        let mut serials: Vec<u64> = touched
            .iter()
            .flat_map(|&k| self.placements.at_brick(k).iter().copied())
            .collect();
        serials.sort_unstable();
        serials.dedup();
        for s in serials {
            if !self.placement_has_pieces(s) {
                self.placements.remove(s);
            }
        }
    }

    /// Whether some voxel inside record `serial`'s box is still a built
    /// piece voxel (a non-zero colour).
    pub(crate) fn placement_has_pieces(&self, serial: u64) -> bool {
        let Some((pose, yaw, b)) = self.record_box(serial) else {
            return true;
        };
        for &k in self.placements.footprint_of(serial) {
            let Some(page) = self.structure_layer.page(k) else {
                continue;
            };
            for (i, &byte) in page.iter().enumerate().take(BRICK_VOXELS) {
                let byte = StructureByte(byte);
                if byte.colour() != 0 && byte.is_built() {
                    let v = k * 8 + brick_coord(i).as_ivec3();
                    if local_point(pose, &yaw, &b, v).is_some() {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The current value of each record `patches` names (a restore's
    /// inverse).
    pub(crate) fn placement_inverse(&self, patches: &[PlacementPatch]) -> Vec<PlacementPatch> {
        patches
            .iter()
            .map(|p| PlacementPatch {
                serial: p.serial,
                record: self.placements.get(p.serial).copied(),
            })
            .collect()
    }
}
