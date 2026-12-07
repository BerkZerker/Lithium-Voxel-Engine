//! A generator as the world's chunk base: the level 0 chunks edited
//! chunks are stored against and restored onto, and the coarse chunks a
//! main-thread derivation patches.

use std::sync::{Arc, Mutex};

use glam::IVec3;
use lithium_core::{ChunkBase, PackedChunk};

use crate::{ChunkBuilder, ChunkGenerator, generate_packed_into};

/// [`ChunkBase`] of a [`ChunkGenerator`]: generation outside the streamer
/// (tests, a save encoding a chunk of unknown base). Callers on several
/// threads each take a builder of their own (one shared builder
/// serialised the simulation's pool); the streamer generates on its own
/// workers instead.
pub struct GeneratedBase {
    generator: Arc<dyn ChunkGenerator>,
    /// Builders not in use, one per concurrent caller at most.
    builders: Mutex<Vec<ChunkBuilder>>,
}

impl GeneratedBase {
    /// The base of `generator`'s chunks.
    pub fn new(generator: Arc<dyn ChunkGenerator>) -> Self {
        Self {
            generator,
            builders: Mutex::new(vec![ChunkBuilder::new()]),
        }
    }
}

impl ChunkBase for GeneratedBase {
    fn base_chunk(&self, lod: u8, coord: IVec3, out: &mut PackedChunk) {
        // A poisoned lock only means another caller panicked while taking
        // or returning a builder; a builder is cleared by every generation.
        let free = || self.builders.lock().unwrap_or_else(|e| e.into_inner());
        let mut b = free().pop().unwrap_or_else(ChunkBuilder::new);
        generate_packed_into(self.generator.as_ref(), lod, coord, &mut b, out);
        free().push(b);
    }
}
