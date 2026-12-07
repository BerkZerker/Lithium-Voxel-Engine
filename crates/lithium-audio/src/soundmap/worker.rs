//! The counting lane: chunks copied on the main thread, counted on the
//! engine's work pool (`Priority::Frame`, one at a time; see the parent
//! module).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use glam::IVec3;
use lithium_core::World;
use lithium_core::consts::{
    BRICK_VOXELS, CHUNK_BRICK_COUNT, CHUNK_BRICKS, brick_coord, brick_index,
};
use lithium_core::refs::{BrickRefKind, ChunkRef, ChunkRefKind};
use lithium_core::work::{Lane, Priority};

use super::{BrickData, ChunkKey, ChunkSound, MAX_SLOTS, SlotTable, count_brick};

/// A copied chunk for the worker.
#[derive(Debug, Default)]
pub(super) struct ChunkCopy {
    /// Per brick: 0 empty, 1 + material for uniform, or 0x1000 + k for
    /// the k-th copied pool brick.
    refs: Vec<u32>,
    /// The bottom layer of the chunk above, same encoding (64 entries).
    above: Vec<u32>,
    voxels: Vec<u8>,
}

const POOL_TAG: u32 = 0x1000_0000;

impl ChunkCopy {
    pub(super) fn take(&mut self, world: &World, coord: IVec3, cref: ChunkRef) {
        self.refs.clear();
        self.above.clear();
        self.voxels.clear();
        let ChunkRefKind::Pool(ci) = cref.kind() else {
            return;
        };
        let chunk = world.chunks.get(ci);
        for brick in &chunk.bricks[..CHUNK_BRICK_COUNT] {
            let r = encode(world, brick.kind(), &mut self.voxels);
            self.refs.push(r);
        }
        let up = coord + IVec3::Y;
        for z in 0..CHUNK_BRICKS {
            for x in 0..CHUNK_BRICKS {
                let r = world.brick_ref(0, up, brick_index(x, 0, z));
                let e = encode(world, r.kind(), &mut self.voxels);
                self.above.push(e);
            }
        }
    }

    fn data(&self, e: u32) -> BrickData<'_> {
        if e == 0 {
            BrickData::Empty
        } else if e >= POOL_TAG {
            let k = (e - POOL_TAG) as usize * BRICK_VOXELS;
            match self.voxels[k..k + BRICK_VOXELS].try_into() {
                Ok(v) => BrickData::Voxels(v),
                Err(_) => BrickData::Empty,
            }
        } else {
            BrickData::Uniform((e - 1) as u8)
        }
    }
}

fn encode(world: &World, kind: BrickRefKind, voxels: &mut Vec<u8>) -> u32 {
    match kind {
        BrickRefKind::Empty => 0,
        BrickRefKind::Uniform(m) => 1 + m as u32,
        BrickRefKind::Pool(i) => {
            let k = voxels.len() / BRICK_VOXELS;
            voxels.extend_from_slice(&world.bricks.get(i).voxels);
            POOL_TAG + k as u32
        }
    }
}

pub(super) fn count_copy(t: &SlotTable, copy: &ChunkCopy) -> ChunkSound {
    let mut sound = ChunkSound::default();
    let mut c = [0u16; MAX_SLOTS];
    for i in 0..copy.refs.len() {
        let b = copy.data(copy.refs[i]);
        if matches!(b, BrickData::Empty) {
            continue;
        }
        let p = brick_coord(i);
        let above = if p.y + 1 < CHUNK_BRICKS {
            copy.data(copy.refs[brick_index(p.x, p.y + 1, p.z)])
        } else {
            copy.above
                .get((p.x + p.z * CHUNK_BRICKS) as usize)
                .map_or(BrickData::Empty, |&e| copy.data(e))
        };
        count_brick(t, b, above, &mut c);
        sound.set_brick(i as u16, &c);
    }
    sound
}

pub(super) struct Job {
    pub(super) key: ChunkKey,
    pub(super) cref: ChunkRef,
    pub(super) copy: ChunkCopy,
}

pub(super) struct Done {
    pub(super) key: ChunkKey,
    pub(super) cref: ChunkRef,
    pub(super) sound: ChunkSound,
    pub(super) copy: ChunkCopy,
}

/// Copies waiting on the lane at most (the main thread hands it
/// `JOBS_PER_FRAME` a frame; a wait counts them all).
const LANE_CAPACITY: usize = 1 << 16;

/// The counting lane and its results.
pub(super) struct Worker {
    pub(super) lane: Lane<Job>,
    pub(super) done: Receiver<Done>,
}

impl Worker {
    pub(super) fn start(table: Arc<SlotTable>) -> Option<Self> {
        let (tx, done) = channel::<Done>();
        let lane = lithium_core::work::engine().lane(
            Priority::Frame,
            1,
            LANE_CAPACITY,
            || (),
            move |_, job: Job| {
                let sound = count_copy(&table, &job.copy);
                let d = Done {
                    key: job.key,
                    cref: job.cref,
                    sound,
                    copy: job.copy,
                };
                // The receiver is gone only when the map was dropped.
                let _ = tx.send(d);
            },
        );
        Some(Self { lane, done })
    }
}
