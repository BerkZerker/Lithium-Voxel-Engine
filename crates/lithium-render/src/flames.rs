//! Fire's flames, sparks and smoke: presentation only. Every emissive
//! voxel of the light list whose material is flagged `"fire"` and whose
//! top face is open grows a flame of level 0 voxel cubes above it: a
//! column that changes shape `flicker_hz` times a second (hashed heights
//! shared by 2x2 cells so columns gather into tongues, holes and sideways
//! steps, snapped to voxels), coloured from a yellow-white core through
//! orange to a red tip, plus sparks rising above it and a puff of smoke
//! in the ground fog. Nothing enters the world, so flames neither collide
//! nor block water, and the timing is the renderer's presentation clock.
//!
//! The GPU grows the cubes and sparks (`flame_list.wgsl`,
//! drawn by the spray pass as emissive boxes) from the burning lights
//! listed here and this frame's [`FlameClock`], so a fire of any size
//! costs the CPU only its light list, rebuilt when the light list or
//! the look changes. The list also holds every burning cell of 2, 4, 8
//! and 16 voxels merged into one light ([`FLAME_LEVELS`]): the GPU draws
//! a far fire from coarser cells, in bigger cubes, so the flames drawn
//! stay within a budget sized to the screen.

use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use lithium_core::look::FireLook;
use lithium_core::work::{Priority, Task};

use crate::lights::GpuLight;
use list::Listing;

mod list;

/// Open-face bit of a light's top (+Y) face ([`GpuLight::faces`]).
const TOP_FACE: u32 = 1 << 2;
/// Seconds a spark takes to rise and fade (the GPU's spark clock,
/// [`FlameClock::spark_life`]).
pub const SPARK_LIFE_S: f64 = 1.6;
/// Flame levels: level `k` lights stand for a cell of `2^k` voxels a side
/// (WGSL twin: `FLAME_LEVELS` in `flame_column.wgsl`).
pub const FLAME_LEVELS: u32 = 5;
/// Burning lights from which the flames are listed on the work pool,
/// a frame late (fewer list within the frame, in under about 0.3 ms).
const WORKER_LIGHTS: usize = 16_384;

/// One burning light the GPU grows a flame over, or at a level above 0
/// a cell of them merged. WGSL twin: `FlameLight` in
/// `flame_column.wgsl` (`tall` and `level` are its `packed`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct FlameLight {
    /// The burning voxel, absolute level 0; for a merged cell its lowest
    /// x and z and its highest burning voxel's y.
    pub voxel: [i32; 3],
    /// Its tallest column, voxels (half for a dying fire material); a
    /// cell's tallest light's.
    pub tall: u16,
    /// Its level: the cell is `2^level` voxels a side.
    pub level: u16,
}

const _: () = assert!(std::mem::size_of::<FlameLight>() == 16);

/// Where the smoke rises from (`crate::smoke`): one coarsest flame cell
/// with fire in it (16 voxels a side).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmokeSource {
    /// The cell's lowest x and z and its highest burning voxel's y,
    /// absolute level 0.
    pub voxel: [i32; 3],
    /// Its burning lights with an open top (at most 16 x 16 x 16).
    pub burning: u32,
}

/// What the GPU's flames read this frame besides the lights (the spray
/// uniform's flame fields).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FlameClock {
    /// Sparks per light.
    pub sparks: u32,
    /// The share of them that fly ([`FireLook::spark_share`]).
    pub spark_share: f32,
    /// The flicker step: presentation seconds times `flicker_hz`.
    pub step: u32,
    /// Whole spark lives ([`SPARK_LIFE_S`]) elapsed, wrapping.
    pub spark_life: u32,
    /// The fraction of the current one.
    pub spark_t: f32,
}

/// The burning lights the flames grow from (lights, look and fire
/// tables they were listed for).
type LightsKey = (u64, u32, [bool; 256], [bool; 256]);

/// The flames of one frame (reused buffers).
#[derive(Debug, Default)]
pub struct Flames {
    /// The burning lights with an open top, then their cells merged at
    /// each level above 0 in turn; within a level by coarsest cell, then
    /// in Morton order within it.
    pub lights: Vec<FlameLight>,
    /// The smoke's sources, one a coarsest cell with fire, in the
    /// lights' order (listed with them).
    pub sources: Vec<SmokeSource>,
    /// This frame's clock.
    pub clock: FlameClock,
    /// The listing's buffers, or a worker listing a big fire into them
    /// (its lights take over on the next frame's [`Flames::build`]).
    work: Listing,
    pending: Option<Task<Listing>>,
    /// Bumped whenever [`Flames::lights`] is listed again.
    generation: u64,
    key: Option<LightsKey>,
}

impl Flames {
    /// No flames this frame.
    pub fn clear(&mut self) {
        self.join();
        self.lights.clear();
        self.sources.clear();
        self.clock = FlameClock::default();
        if self.key.take().is_some() {
            self.generation += 1;
        }
    }

    /// Changes whenever [`Flames::lights`] is listed again (the spray
    /// pass uploads it then).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// This frame's flames over `lights` (the light list's burning ones,
    /// of light list generation `light_generation`), with `fire[m]` true
    /// for materials flagged `"fire"` and `dim[m]` for the dying ones
    /// (half as tall), at presentation time `time_s`, with the smoke's
    /// sources. The lights are listed again only when one of those changed: a
    /// big fire's on a worker, taking over on the next call.
    pub fn build(
        &mut self,
        lights: &Arc<Vec<GpuLight>>,
        light_generation: u64,
        fire: &[bool; 256],
        dim: &[bool; 256],
        look: &FireLook,
        time_s: f64,
    ) {
        let height = look.height_voxels.min(32);
        if height == 0 {
            self.clear();
            return;
        }
        let t = std::time::Instant::now();
        if self.join() {
            self.take_listing();
            log::debug!(
                "flames: the worker's {} lights taken over, waited {:.2} ms",
                self.lights.len(),
                t.elapsed().as_secs_f64() * 1e3
            );
        }
        let key = Some((light_generation, height, *fire, *dim));
        if key != self.key {
            let t = std::time::Instant::now();
            self.key = key;
            let worker = lights.len() >= WORKER_LIGHTS && self.spawn(lights, *fire, *dim, height);
            if !worker {
                self.work.list(lights, fire, dim, height);
                self.take_listing();
            }
            log::debug!(
                "flames: {} burning lights {}, in {:.2} ms on the main thread",
                lights.len(),
                if worker {
                    "handed to a worker"
                } else {
                    "listed"
                },
                t.elapsed().as_secs_f64() * 1e3
            );
        }
        let lives = time_s / SPARK_LIFE_S;
        self.clock = FlameClock {
            sparks: look.sparks,
            spark_share: look.spark_share,
            step: (time_s * look.flicker_hz.max(0.0) as f64).floor() as u32,
            spark_life: lives.floor() as u64 as u32,
            spark_t: lives.fract() as f32,
        };
    }

    /// List `lights` on the work pool (`Priority::Frame`) into the
    /// listing's buffers (they are shared, not copied).
    fn spawn(
        &mut self,
        lights: &Arc<Vec<GpuLight>>,
        fire: [bool; 256],
        dim: [bool; 256],
        height: u32,
    ) -> bool {
        let mut work = std::mem::take(&mut self.work);
        let lights = Arc::clone(lights);
        self.pending = Some(
            lithium_core::work::engine().spawn(Priority::Frame, move || {
                work.list(&lights, &fire, &dim, height);
                work
            }),
        );
        true
    }

    /// The pool's listing, if one was handed out (true when it ended):
    /// waited for if a worker runs it, listed here if none has started it.
    fn join(&mut self) -> bool {
        let Some(t) = self.pending.take() else {
            return false;
        };
        match t.join() {
            Ok(work) => {
                self.work = work;
                true
            }
            Err(_) => {
                log::warn!("flames: the flame list's worker panicked");
                self.key = None;
                false
            }
        }
    }

    /// The listing's lights and smoke sources become this frame's.
    fn take_listing(&mut self) {
        std::mem::swap(&mut self.lights, &mut self.work.lights);
        std::mem::swap(&mut self.sources, &mut self.work.sources);
        self.generation += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::list::cell;
    use super::*;

    fn light(v: [i32; 3], material: u8, faces: u32) -> GpuLight {
        GpuLight {
            voxel: v,
            packed: material as u32 | faces << 8,
        }
    }

    #[test]
    fn flames_rise_above_open_burning_voxels_only() {
        let mut fire = [false; 256];
        fire[30] = true;
        fire[32] = true;
        let mut dim = [false; 256];
        dim[32] = true;
        let look = FireLook::default();
        let lights = [
            light([0, 10, 0], 30, TOP_FACE),
            light([5, 10, 0], 30, 1),        // top face covered
            light([9, 10, 0], 31, TOP_FACE), // not fire
            light([2, 10, 0], 32, TOP_FACE), // dying: half as tall
        ];
        let shared = Arc::new(lights.to_vec());
        let mut f = Flames::default();
        f.build(&shared, 1, &fire, &dim, &look, 1.25);
        let tall = look.height_voxels as u16;
        let fl = |voxel, tall, level| FlameLight { voxel, tall, level };
        assert_eq!(
            f.lights,
            [
                fl([0, 10, 0], tall, 0),
                fl([2, 10, 0], tall.div_ceil(2), 0),
                // Level 1: the two lights' own cells; above, one cell.
                fl([0, 10, 0], tall, 1),
                fl([2, 10, 0], tall.div_ceil(2), 1),
                fl([0, 10, 0], tall, 2),
                fl([0, 10, 0], tall, 3),
                fl([0, 10, 0], tall, 4),
            ]
        );
        assert_eq!(
            f.sources,
            [SmokeSource {
                voxel: [0, 10, 0],
                burning: 2
            }]
        );
        assert_eq!(f.clock.step, (1.25 * look.flicker_hz as f64) as u32);
        let off = FireLook {
            height_voxels: 0,
            ..look
        };
        f.build(&shared, 1, &fire, &dim, &off, 1.25);
        assert!(f.lights.is_empty() && f.sources.is_empty());
    }

    /// The lights are listed again only when the light list, the height
    /// or the tables change, not every frame.
    #[test]
    fn the_lights_are_listed_only_when_they_change() {
        let mut fire = [false; 256];
        fire[30] = true;
        let dim = [false; 256];
        let look = FireLook::default();
        let lights: Vec<_> = (0..64)
            .map(|i| light([i % 8, 10, i / 8], 30, TOP_FACE))
            .collect();
        let shared = Arc::new(lights.to_vec());
        let mut f = Flames::default();
        f.build(&shared, 7, &fire, &dim, &look, 1.0);
        let g = f.generation();
        f.build(&shared, 7, &fire, &dim, &look, 2.0);
        assert_eq!(f.generation(), g);
        // 64 lights, then 16, 4, 1 and 1 cells.
        assert_eq!(f.lights.len(), 64 + 16 + 4 + 1 + 1);
        f.build(&Arc::new(lights[1..].to_vec()), 8, &fire, &dim, &look, 2.0);
        assert_ne!(f.generation(), g);
        assert_eq!(f.lights.len(), 63 + 16 + 4 + 1 + 1);
    }

    /// Every cell of every level is listed once, over the highest of its
    /// lights, with its tallest column, whatever order the lights come in,
    /// on either side of 0 and in a fire too wide for the radix sort.
    #[test]
    fn each_level_merges_its_cells_once() {
        let mut fire = [false; 256];
        fire[30] = true;
        fire[32] = true;
        let mut dim = [false; 256];
        dim[32] = true;
        let look = FireLook::default();
        let mut lights = Vec::new();
        let mut h = 7u32;
        for _ in 0..500 {
            h = h.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
            let v = [
                (h % 61) as i32 - 30,
                (h >> 8) as i32 % 5,
                (h >> 16) as i32 % 47 - 23,
            ];
            let m = if h >> 30 == 0 { 32 } else { 30 };
            lights.push(light(v, m, TOP_FACE));
        }
        let mut wide = lights.clone();
        let far = 1 << 29;
        wide.extend(lights.iter().map(|l| GpuLight {
            voxel: [l.voxel[0] + far, l.voxel[1] - far, l.voxel[2] + far],
            ..*l
        }));
        for lights in [lights, wide] {
            check_levels(&lights, &fire, &dim, &look);
        }
    }

    /// A big fire is listed on a worker and taken over on the next
    /// frame, as the main thread would have listed it.
    #[test]
    fn a_big_fire_is_listed_a_frame_late_alike() {
        let mut fire = [false; 256];
        fire[30] = true;
        let dim = [false; 256];
        let look = FireLook::default();
        let mut lights = Vec::new();
        for z in 0..160 {
            for x in 0..160 {
                lights.push(light([x - 80, 40, z * 3 - 200], 30, TOP_FACE));
            }
        }
        assert!(lights.len() >= WORKER_LIGHTS);
        let mut inline = Listing::default();
        inline.list(&lights, &fire, &dim, look.height_voxels);
        let shared = Arc::new(lights.to_vec());
        let mut f = Flames::default();
        f.build(&shared, 1, &fire, &dim, &look, 0.0);
        assert!(f.lights.is_empty());
        let g = f.generation();
        f.build(&shared, 1, &fire, &dim, &look, 0.1);
        assert_ne!(f.generation(), g);
        assert_eq!(f.lights, inline.lights);
        assert_eq!(f.sources, inline.sources);
        f.build(&shared, 1, &fire, &dim, &look, 0.2);
        assert_eq!(f.lights, inline.lights);
        f.clear();
        assert!(f.lights.is_empty());
    }

    fn check_levels(lights: &[GpuLight], fire: &[bool; 256], dim: &[bool; 256], look: &FireLook) {
        let mut f = Flames::default();
        f.build(&Arc::new(lights.to_vec()), 1, fire, dim, look, 0.0);
        let mut start = 0;
        for level in 0..FLAME_LEVELS {
            let mut want: Vec<([i32; 3], i32, u16)> = Vec::new();
            for l in lights {
                let tall = if l.material() == 32 { 5 } else { 10 };
                let c = cell(l.voxel, level);
                match want.iter_mut().find(|w| w.0 == c) {
                    Some(w) => {
                        w.1 = w.1.max(l.voxel[1]);
                        w.2 = w.2.max(tall);
                    }
                    None => want.push((c, l.voxel[1], tall)),
                }
            }
            let end = start
                + f.lights[start..]
                    .iter()
                    .take_while(|g| g.level as u32 == level)
                    .count();
            let mut got: Vec<_> = f.lights[start..end]
                .iter()
                .map(|g| (cell(g.voxel, level), g.voxel[1], g.tall))
                .collect();
            for g in &f.lights[start..end] {
                assert_eq!(g.voxel[0] & ((1 << level) - 1), 0);
                assert_eq!(g.voxel[2] & ((1 << level) - 1), 0);
            }
            got.sort_unstable();
            want.sort_unstable();
            if level == 0 {
                // Duplicate voxels stay apart at level 0.
                want.clear();
                for l in lights {
                    let tall = if l.material() == 32 { 5 } else { 10 };
                    want.push((l.voxel, l.voxel[1], tall));
                }
                want.sort_unstable();
            }
            assert_eq!(got, want, "level {level}");
            start = end;
        }
        assert_eq!(start, f.lights.len());
    }
}
