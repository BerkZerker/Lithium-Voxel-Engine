//! State hashes: digests of the world's
//! non-derivable state that two machines (or a recording and its replay)
//! compare to find the first step at which they diverged.
//!
//! - [`World::chunk_hash`]: one chunk's voxel content, independent of
//!   how it is stored (pool, uniform or empty refs; live or in the edited
//!   store, where a level 0 delta keeps the hash of the chunk it was
//!   stashed from, so it is read without regenerating) and of pool
//!   indices. The network's desync repair compares them too: a client
//!   whose hash differs re-downloads the chunk.
//! - [`World::state_hash`]: the clock step and time of day, every edited
//!   level 0 chunk (live and stored, in coordinate order) with its
//!   structure pages when any chunk has one (so a world without structure
//!   bytes hashes as before), and every object (in serial order: serial,
//!   quantised pose, velocities when it moves, asleep flag, still and
//!   rest steps, voxel count, its structure pages when it has any, and
//!   its contact warm starts when it has any).
//!
//! Coarse levels are left out on purpose: they are derivable from level
//! 0, and which coarse chunks an edit rebuilt depends on what was
//! streamed in at the time, which is local to each machine. Presentation
//! (colour variation, denoiser history) never enters a hash.

use glam::{IVec3, Vec3};

use crate::command::FixedPose;
use crate::hash::StableHasher;
use crate::packed::PackedChunk;
use crate::refs::BrickRefKind;
use crate::world::World;

/// Fold a chunk's voxel content into `h`: per brick, a tag and the
/// material (uniform) or the 512 material bytes (mixed).
fn hash_packed(h: &mut StableHasher, p: &PackedChunk) {
    for r in &p.data.bricks {
        match r.kind() {
            BrickRefKind::Empty => h.write_u32(0),
            BrickRefKind::Uniform(m) => h.write_u32(0x100 | m as u32),
            BrickRefKind::Pool(i) => {
                h.write_u32(0x200);
                h.write_bytes(&p.mixed[i as usize].voxels);
            }
        }
    }
}

/// Content hash of a packed chunk (as [`World::chunk_hash`] computes for
/// a live one): the same voxels give the same hash however they are
/// stored. Golden generator tests use it.
pub fn packed_hash(p: &PackedChunk) -> u64 {
    let mut h = StableHasher::new();
    hash_packed(&mut h, p);
    h.finish()
}

impl World {
    /// Content hash of chunk `coord` at `level`: from the live chunk if it
    /// is loaded, else from the edited store; `None` if neither has it.
    pub fn chunk_hash(&self, level: usize, coord: IVec3) -> Option<u64> {
        if let Some(p) = self.pack_chunk(level, coord) {
            return Some(packed_hash(&p));
        }
        self.edited
            .stored_chunk(level, coord)
            .map(crate::edited::StoredChunk::content_hash)
    }

    /// Fold the structure pages of the edited level 0 chunks `chunks`
    /// (live or stored alike) into `h`. Writes nothing when no chunk has
    /// a page, so a world without structure bytes hashes as before.
    pub(crate) fn hash_structure(&self, h: &mut StableHasher, chunks: &[IVec3]) {
        let stored_any = || {
            self.edited
                .stored()
                .any(|((l, _), p)| l == 0 && !p.structure().is_empty())
        };
        if self.structure_layer.is_empty() && !stored_any() {
            return;
        }
        h.write_u32(0x5354_5255); // "STRU"
        for &c in chunks {
            let live = self.structure_layer.chunk_pages(c);
            let pages = match self.edited.stored_chunk(0, c) {
                Some(p) if live.is_empty() => p.structure(),
                _ => live.as_slice(),
            };
            if pages.is_empty() {
                continue;
            }
            for v in c.to_array() {
                h.write_i64(v as i64);
            }
            h.write_u32(pages.len() as u32);
            for p in pages {
                h.write_u32(p.brick as u32);
                h.write_bytes(&p.bytes[..]);
            }
        }
    }

    /// Fold the placement records into `h` in serial order (nothing
    /// without any, so a world without placements hashes as before).
    fn hash_placements(&self, h: &mut StableHasher) {
        if self.placements.is_empty() {
            return;
        }
        h.write_u32(0x504C_4143); // "PLAC"
        h.write_u64(self.placements.len() as u64);
        for r in self.placements.iter() {
            h.write_u64(r.serial);
            h.write_u32(r.pattern as u32);
            for v in r.anchor.to_array() {
                h.write_i64(v);
            }
            h.write_u32(r.yaw as u32);
            for e in r.extent {
                h.write_u32(e as u32);
            }
            h.write_bytes(&r.materials);
            h.write_u32(r.seed);
            h.write_u32(r.overlap.to_u8() as u32);
            h.write_u32(r.pieces);
        }
    }

    /// Fold the falling foliage (queued checks and jobs, their save
    /// layout) into `h`; nothing while none, so a world without it hashes
    /// as before.
    fn hash_foliage(&self, h: &mut StableHasher) {
        if self.foliage.is_empty() {
            return;
        }
        h.write_u32(0x464F_4C49); // "FOLI"
        let mut w = crate::save::Writer(Vec::new());
        crate::save::foliage::write_foliage(&mut w, self).expect("writing to a Vec cannot fail");
        h.write_bytes(&w.0);
    }

    /// Level 0 chunks that differ from the generator (live and stored),
    /// sorted by coordinate (z, then y, then x).
    pub fn edited_level0_chunks(&self) -> Vec<IVec3> {
        let mut keys: Vec<IVec3> = self
            .edited
            .live()
            .chain(self.edited.stored().map(|(k, _)| k))
            .filter(|&(l, _)| l == 0)
            .map(|(_, c)| c)
            .collect();
        keys.sort_unstable_by_key(|c| (c.z, c.y, c.x));
        keys.dedup();
        keys
    }

    /// Hash of the world's simulation state: the clock, the tick
    /// simulation's running hash ([`World::sim_hash`]), the players'
    /// ([`World::entity_hash`], when there are any), the content of every
    /// edited level 0 chunk and every object's (live or parked) serial,
    /// quantised pose, velocities when it moves, asleep flag, still and
    /// rest steps (they decide when it is stamped), voxel count,
    /// structure pages and contact warm starts (they decide its next
    /// step; each when it has any). Equal worlds (same generator, same
    /// commands at the same steps) hash equal on any machine and thread
    /// count; the cost is proportional to the edited chunks.
    pub fn state_hash(&self) -> u64 {
        let mut h = StableHasher::new();
        h.write_u64(self.clock.step);
        // The time of day: its cycle, so two worlds whose time commands
        // differ hash differently even at equal hours.
        h.write_u64(self.clock.day.anchor_step);
        h.write_u32(self.clock.day.anchor.0);
        h.write_u64(self.clock.day.day_steps);
        h.write_u64(self.sim_hash);
        // The players: nothing without them.
        if self.entity_hash != 0 {
            h.write_u64(self.entity_hash);
        }
        let chunks = self.edited_level0_chunks();
        h.write_u64(chunks.len() as u64);
        for &c in &chunks {
            for v in c.to_array() {
                h.write_i64(v as i64);
            }
            h.write_u64(self.chunk_hash(0, c).unwrap_or(0));
        }
        self.hash_structure(&mut h, &chunks);
        self.hash_placements(&mut h);
        self.hash_foliage(&mut h);
        if !self.wear.is_empty() {
            h.write_u32(0x5745_4152); // "WEAR"
            self.wear.hash_into(&mut h);
        }
        // Serials commands took while they applied: nothing before the
        // first.
        let applied = self.objects.applied_serial();
        if applied != crate::serial::APPLIED_SERIAL_BASE {
            h.write_u32(0x4150_504C); // "APPL"
            h.write_u64(applied);
        }
        // Live and parked objects alike: parking is storage, not state.
        let mut objects: Vec<_> = self
            .objects
            .iter()
            .map(|(_, o)| {
                (
                    o.serial,
                    o.state,
                    o.sleeping as u32,
                    (o.still_steps, o.rest_steps),
                    o.shape.voxel_count,
                    &o.structure[..],
                )
            })
            .chain(self.far_objects.iter().map(|(s, o)| {
                (
                    s,
                    o.state,
                    o.sleeping as u32,
                    (o.still_steps, o.rest_steps),
                    o.shape.voxel_count,
                    &o.packed.structure[..],
                )
            }))
            .collect();
        objects.sort_unstable_by_key(|o| o.0);
        h.write_u64(objects.len() as u64);
        for (serial, state, sleeping, (still, rest), voxels, pages) in objects {
            h.write_u64(serial);
            let pose = FixedPose::new(state.position, state.rotation);
            for v in pose.position.to_array() {
                h.write_i64(v);
            }
            for v in pose.rotation {
                h.write_u32(v as u32);
            }
            // Its velocities: only a moving object adds to the stream, so
            // worlds whose objects all rest hash as before.
            if state.velocity != Vec3::ZERO || state.angular_velocity != Vec3::ZERO {
                h.write_u32(0x5645_4C4F); // "VELO"
                for v in state.velocity.to_array() {
                    h.write_u32(v.to_bits());
                }
                for v in state.angular_velocity.to_array() {
                    h.write_u32(v.to_bits());
                }
            }
            h.write_u32(sleeping);
            h.write_u32(still);
            h.write_u32(rest);
            h.write_u32(voxels);
            // Only objects with structure bytes add to the stream, so a
            // world without any hashes as before.
            if !pages.is_empty() {
                h.write_u64(pages.len() as u64);
                for p in pages {
                    h.write_u32(p.brick as u32);
                    h.write_bytes(&p.bytes[..]);
                }
            }
            // Its contact warm starts: only objects in contact add to the
            // stream, so a world without objects, or whose objects all
            // sleep, hashes as before.
            let warm = self.contact_warm.of_owner(serial);
            if !warm.is_empty() {
                h.write_u32(0x5741_524D); // "WARM"
                h.write_u64(warm.len() as u64);
                for c in warm {
                    h.write_u64(c.key.other);
                    h.write_u32(c.key.sample);
                    for v in c.n.to_array() {
                        h.write_u32(v.to_bits());
                    }
                    h.write_u32(c.jn.to_bits());
                    for v in c.jt.to_array() {
                        h.write_u32(v.to_bits());
                    }
                }
            }
        }
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, UVec3};

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::testutil::mat::{DIRT, STONE};
    use crate::{CommandKind, Edit, FixedEdit, RecenterDelta};

    fn world() -> World {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w.insert_packed(0, c, &p).unwrap();
        }
        w
    }

    #[test]
    fn hashes_follow_content_not_storage() {
        let mut a = world();
        let mut b = world();
        assert_eq!(a.state_hash(), b.state_hash());
        let e = |m| {
            CommandKind::Edit(
                FixedEdit::from_edit(&Edit::Sphere {
                    center: DVec3::new(1.0, -0.5, 1.0),
                    radius: 0.8,
                    material: m,
                })
                .replacing(),
            )
        };
        a.issue(e(DIRT)).unwrap();
        assert_ne!(a.state_hash(), b.state_hash());
        b.issue(e(DIRT)).unwrap();
        assert_eq!(a.state_hash(), b.state_hash());
        // Uniform, empty and pooled chunks of the same voxels hash equal.
        let c = IVec3::new(0, -1, 0);
        let mut u = world();
        assert_eq!(
            u.chunk_hash(0, c),
            Some(packed_hash(&PackedChunk::uniform(STONE)))
        );
        u.set_voxel(0, IVec3::new(0, -1, 0), DIRT).unwrap();
        u.set_voxel(0, IVec3::new(0, -1, 0), STONE).unwrap();
        assert_eq!(u.chunk_hash(0, c), world().chunk_hash(0, c));
        // An edited chunk that left the window keeps its hash.
        let before = a.state_hash();
        let mut d = RecenterDelta::default();
        a.recenter_level(0, IVec3::splat(40), &mut d).unwrap();
        assert!(a.edited.is_stored(0, c));
        assert_eq!(a.state_hash(), before);
        // The clock is part of the state.
        b.clock.step += 1;
        assert_ne!(a.state_hash(), b.state_hash());
    }
}
