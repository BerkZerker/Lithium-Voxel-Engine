//! The light list's staged build: the list holds up to [`MAX_LIGHTS`]
//! (524,288) emissive voxels, and copying, weighing and uploading that many
//! in one frame would stall it for milliseconds. A build copies the chunks'
//! lights in key order, weighing each as it goes (`near::Mix`), at most a
//! budget of lights a frame, into the back generation; the caller uploads
//! each frame's new lights into the GPU region the build fills. The front
//! generation (the other region) stays what the GPU samples until the build
//! ends, then the two swap. A build starts when the chunks' lights changed
//! or the camera moved `near::REWEIGH_M` since the last one began; a change
//! made while one runs is in the next. A chunk the build already passed
//! keeps its old lights in it, so nothing is listed twice.

use std::ops::Bound::{Excluded, Unbounded};
use std::ops::Range;
use std::sync::Arc;

use glam::{DVec3, IVec3};

use super::near::{self, Mix};
use super::{GpuLight, LightList, MAX_LIGHTS};

/// Lights a build copies a frame: copying 65,536 a frame took 2.3-4.3 ms
/// of the main thread, so a list of 70,000 goes live over 5 frames.
pub const BUILD_PER_FRAME: usize = 16 * 1024;
/// Changed bricks an emitter edit hands the light pages when its build
/// goes live (more are dropped; the edit frame's own list still reached
/// the pages within 2 m).
const EDITS_KEPT: usize = 128;

/// One generation of the list.
#[derive(Debug, Default)]
pub(super) struct Generation {
    pub(super) flat: Vec<GpuLight>,
    /// Per light: the cumulative draw weight and its own (the GPU's
    /// `light_draw`).
    pub(super) draw: Vec<[f32; 2]>,
    /// The burning lights (`FLAG_FIRE`), for the flames (shared with
    /// the flame list's worker, so a big fire is not copied for it).
    pub(super) fire: Arc<Vec<GpuLight>>,
    /// Sum of power (emissive luminance times open faces).
    pub(super) power: f64,
    /// Sum of draw weights (the last cumulative).
    pub(super) total: f64,
}

impl Generation {
    fn clear(&mut self) {
        self.flat.clear();
        self.draw.clear();
        match Arc::get_mut(&mut self.fire) {
            Some(f) => f.clear(),
            None => self.fire = Arc::default(),
        }
        self.power = 0.0;
        self.total = 0.0;
    }

    /// Room for `n` lights, after [`Generation::clear`] (a list doubling
    /// mid-build copied all three vectors, 1-5 ms on the frame it did as a
    /// big fire took; fresh room copies nothing and costs no memory until
    /// written). `n` is the cap, not the lights the build starts with:
    /// rescans add lights to chunks it has yet to reach.
    fn make_room(&mut self, n: usize) {
        if self.flat.capacity() < n {
            self.flat = Vec::with_capacity(n);
        }
        if self.draw.capacity() < n {
            self.draw = Vec::with_capacity(n);
        }
        if let Some(f) = Arc::get_mut(&mut self.fire)
            && f.capacity() < n
        {
            *f = Vec::with_capacity(n);
        }
    }
}

/// See the module docs.
#[derive(Debug, Default)]
pub(super) struct Stage {
    pub(super) front: Generation,
    back: Generation,
    /// The GPU region (0 or 1) the front generation is in.
    pub(super) slot: u32,
    /// A build runs, past chunk `cursor` (none: from the first).
    building: bool,
    cursor: Option<(i32, i32, i32)>,
    /// The running build's cut material ([`LightList::plan_cut`]) and
    /// weights.
    cut: Option<u8>,
    mix: Mix,
    /// The camera's level 0 voxel when the last build began.
    centre: Option<IVec3>,
    /// Bricks of emitter edits the next build answers, the running
    /// build's, and the front's (handed over the frame it went live).
    edits_next: Vec<(u8, IVec3)>,
    edits: Vec<(u8, IVec3)>,
    pub(super) live_edits: Vec<(u8, IVec3)>,
    /// The front was emptied ([`LightList::reset`]); the GPU must drop it.
    pub(super) cleared: bool,
    /// Bumped whenever the front generation changes (a build went live or
    /// the list was emptied).
    pub(super) generation: u64,
}

/// What a frame's [`LightList::step`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// The GPU region the build writes (0 or 1).
    pub slot: u32,
    /// Indices of the lights it made this frame: upload them to `slot`.
    pub made: Range<usize>,
    /// The front generation changed (a build ended, or the list was
    /// emptied): read it from the list ([`LightList::slot`] and on).
    pub swapped: bool,
}

impl Stage {
    /// Empty the front and stop any build (the world was replaced).
    pub(super) fn clear(&mut self) {
        self.front.clear();
        self.back.clear();
        self.building = false;
        self.cursor = None;
        self.edits.clear();
        self.edits_next.clear();
        self.live_edits.clear();
        self.cleared = true;
        self.generation += 1;
    }
}

impl LightList {
    /// Note that this frame's changed bricks (`bricks`) changed the
    /// lights: an edit or the simulation, not streaming. The light pages
    /// relight round them when the build holding the change goes live
    /// ([`LightList::live_edits`]).
    pub fn note_edit(&mut self, bricks: &[(u8, IVec3)]) {
        let e = &mut self.stage.edits_next;
        for &b in bricks {
            if e.len() == EDITS_KEPT {
                break;
            }
            if b.0 == 0 && !e.contains(&b) {
                e.push(b);
            }
        }
    }

    /// Advance the build by at most `budget` lights for the camera at
    /// `camera_m` (world metres), starting one when the lights changed
    /// or the camera moved `near::REWEIGH_M` since the last began.
    pub fn step(&mut self, camera_m: DVec3, budget: usize) -> Step {
        let vpm = lithium_core::consts::VOXELS_PER_METER as f64;
        let v = (camera_m * vpm).floor().as_ivec3();
        let back = 1 - self.stage.slot;
        let cleared = std::mem::take(&mut self.stage.cleared);
        if !self.stage.building {
            let far = (near::REWEIGH_M * vpm) as i64;
            let moved = self
                .stage
                .centre
                .is_none_or(|c| (v - c).as_i64vec3().length_squared() >= far * far);
            if !(self.changed || (moved && !self.chunks.is_empty())) {
                return Step {
                    slot: back,
                    made: 0..0,
                    swapped: cleared,
                };
            }
            self.begin(v);
        }
        let LightList {
            chunks,
            power,
            fire,
            cut: cut_plan,
            cap,
            stage,
            ..
        } = self;
        let rank = |m: u8, c: u8| {
            power[m as usize]
                .total_cmp(&power[c as usize])
                .then(c.cmp(&m))
        };
        let start = stage.back.flat.len();
        let range = match stage.cursor {
            None => chunks.range(..),
            Some(k) => chunks.range((Excluded(k), Unbounded)),
        };
        let mut done = 0;
        let mut finished = true;
        for (&k, chunk) in range {
            if done >= budget {
                finished = false;
                break;
            }
            let mut keep_cut = 0;
            if stage.cut.is_some()
                && let Ok(i) = cut_plan.binary_search_by_key(&k, |c| c.0)
            {
                keep_cut = cut_plan[i].2;
            }
            for l in &chunk.lights {
                let m = l.material();
                if let Some(c) = stage.cut {
                    match rank(m, c) {
                        std::cmp::Ordering::Less => continue,
                        std::cmp::Ordering::Equal => {
                            if keep_cut == 0 {
                                continue;
                            }
                            keep_cut -= 1;
                        }
                        std::cmp::Ordering::Greater => {}
                    }
                }
                let b = &mut stage.back;
                if b.flat.len() == *cap {
                    break;
                }
                let own = f64::from(power[m as usize]) * l.faces().count_ones() as f64;
                let w = stage.mix.weight(own, l.voxel);
                b.power += own;
                b.total += w;
                b.flat.push(*l);
                b.draw.push([b.total as f32, w as f32]);
                if fire[m as usize] {
                    Arc::make_mut(&mut b.fire).push(*l);
                }
            }
            done += chunk.lights.len();
            stage.cursor = Some(k);
        }
        let made = start..stage.back.flat.len();
        if finished {
            std::mem::swap(&mut stage.front, &mut stage.back);
            stage.generation += 1;
            stage.slot = back;
            stage.building = false;
            std::mem::swap(&mut stage.live_edits, &mut stage.edits);
            stage.edits.clear();
            log::debug!(
                "emissive lights: {} (power {:.1})",
                stage.front.flat.len(),
                stage.front.power
            );
        }
        Step {
            slot: back,
            made,
            swapped: finished || cleared,
        }
    }

    /// Start a build round level 0 voxel `centre`.
    fn begin(&mut self, centre: IVec3) {
        self.changed = false;
        let s = &mut self.stage;
        s.centre = Some(centre);
        s.building = true;
        s.cursor = None;
        s.back.clear();
        s.back.make_room(self.cap);
        s.edits.clear();
        std::mem::swap(&mut s.edits, &mut s.edits_next);
        s.mix = Mix::new(Some(centre), self.chunks.iter().map(|(&k, c)| (k, c.own)));
        self.stage.cut = self.plan_cut();
    }

    /// Run the build to its end (tests, and a caller that must have the
    /// list now).
    pub fn finish(&mut self, camera_m: DVec3) -> bool {
        let mut swapped = false;
        loop {
            let s = self.step(camera_m, usize::MAX);
            swapped |= s.swapped;
            if !self.stage.building {
                return swapped;
            }
        }
    }

    /// The lights the GPU samples (the front generation, at most
    /// [`MAX_LIGHTS`]).
    pub fn lights(&self) -> &[GpuLight] {
        &self.stage.front.flat
    }

    /// The front's burning lights (`FLAG_FIRE`), in list order.
    pub fn fire_lights(&self) -> &Arc<Vec<GpuLight>> {
        &self.stage.front.fire
    }

    /// Changes whenever the front generation (and with it
    /// [`LightList::fire_lights`]) does.
    pub fn generation(&self) -> u64 {
        self.stage.generation
    }

    /// Per light of [`LightList::lights`]: its cumulative draw weight and
    /// its own.
    pub fn draw(&self) -> &[[f32; 2]] {
        &self.stage.front.draw
    }

    /// The front's sum of draw weights (the shaders divide by it).
    pub fn draw_total(&self) -> f32 {
        self.stage.front.total as f32
    }

    /// Sum over the front's lights of emissive luminance times open faces.
    pub fn total_power(&self) -> f32 {
        self.stage.front.power as f32
    }

    /// The GPU region the front generation is in.
    pub fn slot(&self) -> u32 {
        self.stage.slot
    }

    /// The running build's lights `range` and their draw (to upload as
    /// [`Step::made`] says).
    pub fn made(&self, range: Range<usize>) -> (&[GpuLight], &[[f32; 2]]) {
        let g = if self.stage.building {
            &self.stage.back
        } else {
            &self.stage.front
        };
        (&g.flat[range.clone()], &g.draw[range])
    }

    /// Bricks of the emitter edits the front answers, the frame it went
    /// live (empty otherwise).
    pub fn live_edits(&self) -> &[(u8, IVec3)] {
        &self.stage.live_edits
    }

    /// Forget the live edits once handed over.
    pub fn take_live_edits(&mut self) {
        self.stage.live_edits.clear();
    }
}

const _: () = assert!(MAX_LIGHTS.is_power_of_two());
