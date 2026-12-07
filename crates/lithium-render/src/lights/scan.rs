//! The chunks' rescans (see the parent module): the chunks the streamer, an
//! edit or the simulation changed wait in a queue, first in first out, and
//! each [`LightList::update`] rescans them up to a budget of lights, so a
//! big fire whose every brick changes each tick spreads its rescan over
//! frames instead of stalling one. A whole-window rescan (the first frame,
//! a palette change, an overflow) runs at once.
//!
//! While the work pool is idle the chunks are scanned on its front tier
//! (the frame landing a fire's tick spent 1.8 ms here), a wave of the
//! queue's first chunks at a time, as many as the budget would take if each
//! still had the lights it had; the waves' results are taken in queue order
//! under the budget exactly as one chunk at a time would, and the scans
//! past its end are dropped (the chunks wait their turn). While it is busy
//! the frame scans them itself, one at a time (a parallel loop would wait
//! behind the tier's units, or for a core the back tier's streaming took
//! while the frame waited).

use glam::IVec3;
use lithium_core::Brick;
use lithium_core::World;
use lithium_core::materials::{
    FLAG_EMISSIVE, FLAG_FIRE, FLAG_FLAME, FLAG_FLICKER, FLAG_TRANSLUCENT,
};
use lithium_core::refs::{BrickRefKind, ChunkRefKind};
use lithium_core::work::Priority;
use rayon::prelude::*;

use super::{BRICKS_PER_CHUNK, Chunk, GpuLight, LightList, clusters, key};

/// Lights a frame's rescans may scan (whole chunks: the last one may pass
/// it): about a millisecond of the main thread. A changed chunk with fewer
/// lights is rescanned the frame it changed.
pub const RESCAN_PER_FRAME: usize = 64 * 1024;
/// Changed bricks a queued chunk keeps for the light pages (more are
/// dropped, as the stage drops past its own room).
const EDITS_PER_CHUNK: usize = 128;
/// Most chunks of a wave per worker thread while a budget holds (the
/// guess is a chunk's old light count, so chunks new to the list guess
/// low; this bounds the scans dropped past the budget).
const WAVE_PER_THREAD: usize = 4;

/// The six face directions, in the open-face mask's order.
pub(super) const DIRS: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// A brick's neighbour across one face: its voxels or one material.
#[derive(Clone, Copy)]
enum Side<'a> {
    Uniform(u8),
    Voxels(&'a Brick),
}

impl Side<'_> {
    fn get(self, v: IVec3) -> u8 {
        match self {
            Side::Uniform(m) => m,
            Side::Voxels(b) => b.get(v.x as u32, v.y as u32, v.z as u32),
        }
    }
}

impl LightList {
    /// Rescan what changed, at most `budget` lights of queued chunks
    /// (`parallel`: on the work pool's front tier; the pool is idle).
    /// Returns whether the chunks' lights changed.
    pub(super) fn rescan(&mut self, world: &World, budget: usize, parallel: bool) -> bool {
        let mut changed = false;
        let generation = world.palette_generation();
        if self.palette_generation != Some(generation) {
            self.palette_generation = Some(generation);
            let mats = world.materials.as_slice();
            self.power = mats
                .iter()
                .map(|m| {
                    if m.flags & FLAG_EMISSIVE != 0 {
                        let e = m.emission;
                        (0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2]).max(0.0)
                    } else {
                        0.0
                    }
                })
                .collect();
            self.power.resize(256, 0.0);
            self.open = (0..256)
                .map(|i| i == 0 || mats.get(i).is_some_and(|m| m.flags & FLAG_TRANSLUCENT != 0))
                .collect();
            let flag = |f: u32| -> Vec<bool> {
                (0..256)
                    .map(|i| mats.get(i).is_some_and(|m| m.flags & f != 0))
                    .collect()
            };
            self.fire = flag(FLAG_FIRE);
            self.flicker = flag(FLAG_FLICKER);
            self.flame = flag(FLAG_FLAME);
            self.rescan_all = true;
        }
        if world.levels.is_empty() {
            return false;
        }
        let level = &world.levels[0];
        let (lo, hi) = self.reach_box(level);
        let inside = |c: IVec3| c.cmpge(lo).all() && c.cmplt(hi).all();
        // The reach box moved without its chunks' slots changing (a cube
        // window taller than the reach): scan what entered, drop what left.
        if let Some((plo, phi)) = self.reach_box.replace((lo, hi))
            && (plo, phi) != (lo, hi)
            && !self.rescan_all
        {
            let was = |c: IVec3| c.cmpge(plo).all() && c.cmplt(phi).all();
            for z in lo.z..hi.z {
                for y in lo.y..hi.y {
                    for x in lo.x..hi.x {
                        let c = IVec3::new(x, y, z);
                        if !was(c) {
                            self.pending.push(c);
                        }
                    }
                }
            }
            self.pending.push(IVec3::MAX);
        }
        let mut budget = budget;
        if self.rescan_all {
            self.rescan_all = false;
            self.pending.clear();
            self.queue.clear();
            self.queued.clear();
            self.edits.clear();
            budget = usize::MAX;
            if !self.chunks.is_empty() {
                self.cells_changed |= self.chunks.values().any(|c| !c.cells.is_empty());
                self.chunks.clear();
                changed = true;
            }
            if self.power.iter().any(|&p| p > 0.0) {
                for z in lo.z..hi.z {
                    for y in lo.y..hi.y {
                        for x in lo.x..hi.x {
                            self.pending.push(IVec3::new(x, y, z));
                        }
                    }
                }
            }
        }
        // This frame's changes join the queue behind those still waiting
        // (in a fixed order among themselves; a chunk already queued
        // keeps its place).
        self.prune |= self.pending.contains(&IVec3::MAX);
        self.pending.sort_unstable_by_key(|c| (c.z, c.y, c.x));
        self.pending.dedup();
        for &c in &self.pending {
            if c != IVec3::MAX && self.queued.insert(key(c)) {
                self.queue.push_back(c);
            }
        }
        self.pending.clear();
        let pool = lithium_core::work::engine().rayon(Priority::Frame);
        let most = if budget == usize::MAX {
            usize::MAX
        } else if parallel {
            pool.current_num_threads() * WAVE_PER_THREAD
        } else {
            1
        };
        let mut wave = Vec::new();
        let mut scans = Vec::new();
        let mut scanned = 0;
        while scanned < budget && !self.queue.is_empty() {
            // Each chunk guessed at the lights it had and one, as
            // `scanned` counts it (one out of reach costs nothing).
            let mut guess = scanned;
            wave.clear();
            for &c in &self.queue {
                if guess >= budget || wave.len() == most {
                    break;
                }
                if inside(c) {
                    guess += self.chunks.get(&key(c)).map_or(0, |ch| ch.lights.len()) + 1;
                }
                wave.push(c);
            }
            {
                let this = &*self;
                let scan = |&c: &IVec3| inside(c).then(|| this.scan_chunk(world, c));
                if parallel {
                    pool.install(|| wave.par_iter().map(scan).collect_into_vec(&mut scans));
                } else {
                    scans.clear();
                    scans.extend(wave.iter().map(scan));
                }
            }
            for scan in scans.drain(..) {
                if scanned >= budget {
                    break;
                }
                let c = self
                    .queue
                    .pop_front()
                    .expect("the wave is the queue's front");
                self.queued.remove(&key(c));
                let edits = self.edits.remove(&key(c));
                let Some((chunk, voxel_scans)) = scan else {
                    continue;
                };
                self.counts.chunks += 1;
                self.counts.voxel_scans += voxel_scans;
                self.counts.lights += chunk.lights.len() as u32;
                let (had, old_cells) = self
                    .chunks
                    .remove(&key(c))
                    .map_or((false, Vec::new()), |old| {
                        (!old.lights.is_empty(), old.cells)
                    });
                scanned += chunk.lights.len() + 1;
                if !chunk.lights.is_empty() || had {
                    if let Some(e) = &edits {
                        self.note_edit(e);
                    }
                    changed = true;
                }
                if !chunk.lights.is_empty() {
                    self.cells_changed |= chunk.cells != old_cells;
                    self.torches_changed |= chunk.clusters.iter().any(|c| c.torch());
                    self.chunks.insert(key(c), chunk);
                } else if had {
                    self.cells_changed |= !old_cells.is_empty();
                }
            }
        }
        if self.prune && self.queue.is_empty() {
            self.prune = false;
            let before = self.chunks.len();
            let mut torches = false;
            self.chunks.retain(|&(z, y, x), c| {
                let keep = inside(IVec3::new(x, y, z));
                torches |= !keep && !c.cells.is_empty();
                keep
            });
            self.cells_changed |= torches;
            changed |= self.chunks.len() != before;
        }
        changed
    }

    /// Keep changed brick `b` (level, global brick) of chunk `c` for the
    /// light pages until the chunk is rescanned.
    pub(super) fn keep_edit(&mut self, c: IVec3, b: (u8, IVec3)) {
        let e = self.edits.entry(key(c)).or_default();
        if e.len() < EDITS_PER_CHUNK && !e.contains(&b) {
            e.push(b);
        }
    }

    /// Level 0 chunk `c`'s lights, their power and their clusters, and
    /// the bricks whose voxels were read for want of a material summary.
    fn scan_chunk(&self, world: &World, c: IVec3) -> (Chunk, u32) {
        let mut chunk = Chunk::default();
        let voxel_scans = self.scan_lights(world, c, &mut chunk.lights);
        if !chunk.lights.is_empty() {
            chunk.own = chunk
                .lights
                .iter()
                .map(|l| {
                    f64::from(self.power[l.material() as usize]) * l.faces().count_ones() as f64
                })
                .sum();
            let kinds = clusters::Kinds {
                power: &self.power,
                flicker: &self.flicker,
                flame: &self.flame,
            };
            clusters::gather(
                world,
                &chunk.lights,
                &kinds,
                &mut chunk.clusters,
                &mut chunk.cells,
            );
        }
        (chunk, voxel_scans)
    }

    /// Append the lights of level 0 chunk `c` to `out`; returns the
    /// bricks scanned voxel by voxel (no material summary).
    fn scan_lights(&self, world: &World, c: IVec3, out: &mut Vec<GpuLight>) -> u32 {
        let ChunkRefKind::Pool(ci) = world.levels[0].chunk_ref(c).kind() else {
            // Empty, unloaded, or uniform (solid inside: no open faces
            // without the neighbours, and never a lamp).
            return 0;
        };
        let mut voxel_scans = 0;
        let data = world.chunks.get(ci);
        // Brick `b` (local) of this chunk or, past its faces, of the
        // neighbour's.
        let side = |b: IVec3| -> Side<'_> {
            let r = if b.cmpge(IVec3::ZERO).all() && b.cmplt(IVec3::splat(BRICKS_PER_CHUNK)).all() {
                data.bricks[(b.x + b.y * 8 + b.z * 64) as usize]
            } else {
                let w = b.rem_euclid(IVec3::splat(BRICKS_PER_CHUNK));
                let n = c + b.div_euclid(IVec3::splat(BRICKS_PER_CHUNK));
                world.brick_ref(0, n, (w.x + w.y * 8 + w.z * 64) as usize)
            };
            match r.kind() {
                BrickRefKind::Empty => Side::Uniform(0),
                BrickRefKind::Uniform(m) => Side::Uniform(m),
                BrickRefKind::Pool(i) => Side::Voxels(world.bricks.get(i)),
            }
        };
        for (bi, r) in data.bricks.iter().enumerate() {
            let filled;
            let brick: &Brick = match r.kind() {
                BrickRefKind::Empty => continue,
                BrickRefKind::Uniform(m) => {
                    if self.power[m as usize] <= 0.0 {
                        continue;
                    }
                    filled = Brick::filled(m);
                    &filled
                }
                BrickRefKind::Pool(i) => {
                    let b = world.bricks.get(i);
                    // The worker's summary when known, else a scan.
                    let lit = match world.bricks.materials()[i as usize].ids() {
                        Some(ids) => ids.iter().any(|&m| self.power[m as usize] > 0.0),
                        None => {
                            voxel_scans += 1;
                            b.voxels.iter().any(|&m| self.power[m as usize] > 0.0)
                        }
                    };
                    if !lit {
                        continue;
                    }
                    b
                }
            };
            let bi = bi as i32;
            let local = IVec3::new(bi % 8, (bi / 8) % 8, bi / 64);
            let sides = DIRS.map(|d| side(local + d));
            let base = (c * BRICKS_PER_CHUNK + local) * 8;
            self.scan_brick(brick, &sides, base, out);
        }
        voxel_scans
    }

    /// Append the emissive voxels of `brick` (min voxel `base`, its
    /// neighbours across each face `sides`) with an open face.
    fn scan_brick(
        &self,
        brick: &Brick,
        sides: &[Side<'_>; 6],
        base: IVec3,
        out: &mut Vec<GpuLight>,
    ) {
        for (i, &m) in brick.voxels.iter().enumerate() {
            if self.power[m as usize] <= 0.0 {
                continue;
            }
            let i = i as i32;
            let local = IVec3::new(i % 8, (i / 8) % 8, i / 64);
            let mut faces = 0u32;
            for (f, d) in DIRS.iter().enumerate() {
                let n = local + *d;
                let nm = if n.cmpge(IVec3::ZERO).all() && n.cmplt(IVec3::splat(8)).all() {
                    brick.get(n.x as u32, n.y as u32, n.z as u32)
                } else {
                    sides[f].get(n - *d * 8)
                };
                if self.open[nm as usize] {
                    faces |= 1 << f;
                }
            }
            if faces != 0 {
                out.push(GpuLight {
                    voxel: (base + local).to_array(),
                    packed: m as u32 | faces << 8,
                });
            }
        }
    }
}
