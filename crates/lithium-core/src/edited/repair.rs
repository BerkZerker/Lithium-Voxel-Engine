//! Repairing a level 0 chunk from another machine's copy (networking.md
//! §11): a server sends a chunk as the save's level 0 record
//! ([`World::chunk_record`]), a client puts it in place of its own
//! ([`World::repair_chunk`]). Every machine generates the same base
//! chunk, so the record is the chunk's delta from the generator, the same
//! bytes a save writes for it.

use glam::IVec3;

use super::delta::{ChunkDelta, Content, DeltaBase};
use super::stored::StoredChunk;
use crate::attr::StructurePage;
use crate::brick::Brick;
use crate::consts::CHUNK_BRICK_COUNT;
use crate::packed::PackedChunk;
use crate::save::{Reader, SaveError, Writer};
use crate::world::{World, WorldError};

/// What [`World::repair_chunk`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairOutcome {
    /// The chunk is loaded: this many bricks (voxels or structure
    /// pages) differed and were written back through the store funnel.
    Live {
        /// Bricks written.
        bricks: u32,
    },
    /// The chunk is not loaded: its stored copy was replaced (or
    /// dropped, for an unedited target).
    Stored,
}

/// Brick `i` of `p` as a brick.
fn brick_of(p: &PackedChunk, i: usize) -> Brick {
    match Content::of_packed(p, i) {
        Content::Empty => Brick::EMPTY,
        Content::Uniform(m) => Brick::filled(m),
        Content::Mixed(b) => *b,
    }
}

/// The page of brick `i` in `pages` (sorted by brick index).
fn page_of(pages: &[StructurePage], i: usize) -> Option<&StructurePage> {
    pages
        .binary_search_by_key(&(i as u16), |p| p.brick)
        .ok()
        .map(|k| &pages[k])
}

impl World {
    /// Level 0 chunk `coord` as the save writes it (its delta record and
    /// structure pages, `save/deltas.rs`), or `None` when it is unedited
    /// here (the generator's chunk: neither an edited live chunk nor a
    /// stored one).
    pub fn chunk_record(&self, coord: IVec3) -> Result<Option<Vec<u8>>, SaveError> {
        if !self.edited.is_live(0, coord) && !self.edited.is_stored(0, coord) {
            return Ok(None);
        }
        let Some(d) = self.save_delta(coord) else {
            return Ok(None);
        };
        let mut w = Writer(Vec::new());
        crate::save::deltas::write_delta(&mut w, coord, &d)?;
        crate::save::structure::write_structure(&mut w, &d.structure)?;
        Ok(Some(w.0))
    }

    /// Read a record [`World::chunk_record`] wrote (on a machine with the
    /// same material table: the handshake checks it), checked.
    pub fn read_chunk_record(bytes: &[u8]) -> Result<(IVec3, ChunkDelta), SaveError> {
        let mut r = Reader(bytes);
        let (coord, mut d, _) = crate::save::deltas::read_delta(&mut r)?;
        let what = format!("chunk {coord} record");
        d.structure = crate::save::structure::read_structure(&mut r, &d, &what)?;
        if !r.0.is_empty() {
            return Err(SaveError::Corrupt(format!("{what}: trailing bytes")));
        }
        Ok((coord, d))
    }

    /// Make level 0 chunk `coord` hold `target` (its delta from the
    /// generator, or `None`: the generator's chunk) instead of what it
    /// holds here. A loaded chunk has its differing bricks written back
    /// through the store funnel, as an undo writes them (the journal, the
    /// coarse levels and the GPU mirror see an ordinary change; the
    /// simulation's records for it stay); a chunk out of the window has
    /// its stored copy replaced, keeping its frozen simulation record.
    /// Needs a chunk base for a delta against the generator. On a full
    /// pool part of a loaded chunk may stay unrepaired.
    pub fn repair_chunk(
        &mut self,
        coord: IVec3,
        target: Option<ChunkDelta>,
    ) -> Result<RepairOutcome, WorldError> {
        let live = self.pack_chunk(0, coord);
        let Some(current) = live else {
            return self.repair_stored(coord, target);
        };
        let mut want = PackedChunk::empty();
        let generated = target
            .as_ref()
            .is_none_or(|d| d.base() == DeltaBase::Generated);
        if generated {
            let Some(base) = self.edited.base.0.clone() else {
                return Err(WorldError::NoChunkBase(coord));
            };
            base.base_chunk(0, coord, &mut want);
        }
        if let Some(d) = &target {
            d.apply(&mut want);
            want.structure = d.structure.clone();
        }
        let mut written = 0u32;
        let (mut lo, mut hi) = (IVec3::MAX, IVec3::MIN);
        for i in 0..CHUNK_BRICK_COUNT {
            let same_voxels = Content::of_packed(&want, i).same(&Content::of_packed(&current, i));
            let (a, b) = (page_of(&want.structure, i), page_of(&current.structure, i));
            let same_page = match (a, b) {
                (None, None) => true,
                (Some(a), Some(b)) => a.bytes == b.bytes,
                _ => false,
            };
            if same_voxels && same_page {
                continue;
            }
            self.store_brick(0, coord, i, &brick_of(&want, i))?;
            let key = World::brick_key(coord, i);
            self.restore_structure_page(key, a.map(|p| &*p.bytes));
            lo = lo.min(key);
            hi = hi.max(key);
            written += 1;
        }
        if written > 0 {
            self.propagate_bricks(lo, hi)?;
        }
        Ok(RepairOutcome::Live { bricks: written })
    }

    /// [`World::repair_chunk`] of a chunk that is not loaded.
    fn repair_stored(
        &mut self,
        coord: IVec3,
        target: Option<ChunkDelta>,
    ) -> Result<RepairOutcome, WorldError> {
        let old = self.edited.take_stored((0, coord));
        let sim = old.and_then(|StoredChunk::Delta(d)| d.sim);
        match target {
            Some(mut d) => {
                d.sim = sim;
                self.edited.store_entry(0, coord, StoredChunk::Delta(d));
            }
            None => {
                if let Some(r) = sim {
                    // Unedited now, frozen work kept: it rides in the
                    // record map until the chunk loads.
                    self.edited.put_sim_record(coord, *r);
                }
            }
        }
        // A coarse chunk derived from the old copy derives again.
        if self.levels.len() > 1 && self.edited.has_chunk_base() {
            let up = coord >> 1;
            if crate::command::restore::loaded(self, 1, up) {
                self.derive_coarse_now(1, up)?;
            }
        }
        Ok(RepairOutcome::Stored)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use glam::{DVec3, IVec3, UVec3};

    use super::*;
    use crate::config::{LevelConfig, WorldConfig};
    use crate::edited::ChunkBase;
    use crate::testutil::mat::{DIRT, STONE};
    use crate::{CommandKind, Edit, FixedEdit, RecenterDelta};

    /// Stone below y = 0, air above.
    #[derive(Debug)]
    struct Flat;

    impl ChunkBase for Flat {
        fn base_chunk(&self, _lod: u8, coord: IVec3, out: &mut PackedChunk) {
            *out = if coord.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
        }
    }

    fn world() -> World {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        w.set_chunk_base(Arc::new(Flat));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        let mut p = PackedChunk::empty();
        for c in coords {
            Flat.base_chunk(0, c, &mut p);
            w.insert_packed(0, c, &p).unwrap();
        }
        w
    }

    fn ball(w: &mut World, x: f64, m: u8) {
        let e = Edit::Sphere {
            center: DVec3::new(x, -0.5, 1.0),
            radius: 0.7,
            material: m,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
            .unwrap();
    }

    const C: IVec3 = IVec3::new(0, -1, 0);

    #[test]
    fn a_live_chunk_takes_the_record_of_another_world() {
        let mut server = world();
        ball(&mut server, 1.0, DIRT);
        let mut client = world();
        ball(&mut client, 2.0, DIRT);
        assert_ne!(server.chunk_hash(0, C), client.chunk_hash(0, C));
        let bytes = server.chunk_record(C).unwrap().expect("edited");
        let (coord, d) = World::read_chunk_record(&bytes).unwrap();
        assert_eq!(coord, C);
        let out = client.repair_chunk(C, Some(d)).unwrap();
        assert!(matches!(out, RepairOutcome::Live { bricks } if bricks > 0));
        assert_eq!(server.chunk_hash(0, C), client.chunk_hash(0, C));
        // Unedited on the server: back to the generator's chunk.
        let fresh = world();
        assert_eq!(fresh.chunk_record(C).unwrap(), None);
        client.repair_chunk(C, None).unwrap();
        assert_eq!(client.chunk_hash(0, C), fresh.chunk_hash(0, C));
        // A repair of an equal chunk writes nothing.
        let out = client.repair_chunk(C, None).unwrap();
        assert_eq!(out, RepairOutcome::Live { bricks: 0 });
    }

    #[test]
    fn a_stored_chunk_takes_the_record_and_loads_with_it() {
        let mut server = world();
        ball(&mut server, 1.0, DIRT);
        let (_, d) = World::read_chunk_record(&server.chunk_record(C).unwrap().unwrap()).unwrap();
        let mut client = world();
        let mut delta = RecenterDelta::default();
        client
            .recenter_level(0, IVec3::splat(40), &mut delta)
            .unwrap();
        assert_eq!(
            client.repair_chunk(C, Some(d)).unwrap(),
            RepairOutcome::Stored
        );
        assert!(client.edited.is_stored(0, C));
        assert_eq!(client.chunk_hash(0, C), server.chunk_hash(0, C));
        client.recenter_level(0, IVec3::ZERO, &mut delta).unwrap();
        client.restore_stored(0, C).unwrap().unwrap();
        assert_eq!(client.chunk_hash(0, C), server.chunk_hash(0, C));
    }

    #[test]
    fn junk_records_are_refused() {
        let mut server = world();
        ball(&mut server, 1.0, DIRT);
        let bytes = server.chunk_record(C).unwrap().unwrap();
        for n in [0, 5, bytes.len() - 1] {
            assert!(World::read_chunk_record(&bytes[..n]).is_err());
        }
        let mut long = bytes.clone();
        long.push(0);
        assert!(World::read_chunk_record(&long).is_err());
    }
}
