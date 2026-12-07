//! The engine's acoustics step and the water gathering (split from
//! `engine.rs`).

use std::sync::Arc;

use glam::{IVec3, Vec3};
use lithium_core::World;

use super::{AMBIENT_SEND_DISTANCE_M, AudioEngine, MAX_SEND, OCCLUSION_SHARE, ROOM_TAU_S};
use crate::acoustics::{Occlusion, OcclusionQuery};
use crate::aggregate::{Aggregator, SimChunk};
use crate::sample_set::SampleLibrary;
use crate::sound_ref::SoundRef;
use crate::voice::VoiceControls;
use crate::voices::{VoiceArgs, VoiceRegistry};

impl AudioEngine {
    /// One acoustics update: the room, and a third of the sounding
    /// spatial emitters occluded (round robin).
    pub(super) fn run_acoustics(&mut self, world: &World, listener: Vec3, dt: f32) {
        self.queries.clear();
        let n = self.agg.emitters.len();
        let share = n.div_ceil(OCCLUSION_SHARE).max(1);
        for k in 0..share {
            let i = (self.round_robin + k) % n.max(1);
            let Some(e) = self.agg.emitters.get(i) else {
                break;
            };
            if e.ambient || e.energy <= 0.0 {
                self.occl[i] = Occlusion::open(i);
                continue;
            }
            self.queries.push(OcclusionQuery {
                emitter: i,
                position: e.position,
                radius: 2.0,
            });
        }
        self.round_robin = (self.round_robin + share) % n.max(1);
        self.acoustics.update(
            world,
            self.frame,
            listener,
            &self.queries,
            self.acoustic_updates,
            &mut self.result,
        );
        self.acoustic_updates += 1;
        for o in &self.result.occlusion {
            if let Some(slot) = self.occl.get_mut(o.emitter) {
                *slot = *o;
            }
        }
        // Smooth the room over about half a second of updates.
        let interval = 1.0 / self.settings.acoustics_hz.max(0.5);
        let a = if self.acoustic_updates == 1 {
            1.0
        } else {
            1.0 - (-interval.max(dt) / ROOM_TAU_S).exp()
        };
        let r = self.result.room;
        self.room_raw = r;
        let m = &mut self.room;
        let mix = |x: &mut f32, y: f32| *x += (y - *x) * a;
        mix(&mut m.volume, r.volume);
        mix(&mut m.surface, r.surface);
        mix(&mut m.mean_free_path, r.mean_free_path);
        mix(&mut m.alpha, r.alpha);
        mix(&mut m.absorption_area, r.absorption_area);
        mix(&mut m.t60, r.t60);
        mix(&mut m.t60_raw, r.t60_raw);
        mix(&mut m.critical_distance, r.critical_distance);
        mix(&mut m.predelay, r.predelay);
        mix(&mut m.openness, r.openness);
        mix(&mut m.enclosure, r.enclosure);
        m.drips = r.drips;
        self.openness = m.openness;
        self.enclosure = m.enclosure;
        self.backend.set_room(&crate::mixer::RoomState {
            t60_s: m.t60,
            predelay_s: m.predelay,
        });
        self.timings.rays.push(self.result.ms);
        self.timings.ray_count.push(self.result.rays as f32);
        if self.result.rays > 0 {
            self.timings
                .per_ray_us
                .push(self.result.ray_us / self.result.rays as f32);
        }
    }

    /// Occlusion and sends into the emitters.
    pub(super) fn apply_acoustics(&mut self, listener: Vec3) {
        let dc = self.room.critical_distance.max(0.1);
        for (i, e) in self.agg.emitters.iter_mut().enumerate() {
            let o = self.occl[i];
            let d = if e.ambient {
                AMBIENT_SEND_DISTANCE_M
            } else {
                e.position.distance(listener)
            };
            e.occlusion = o.gain;
            e.cutoff_hz = o.cutoff_hz;
            // The diffuse-field ratio assumes a closed room; in a partly
            // open one only the share of rays that hit keeps energy.
            e.send = (d / dc).min(MAX_SEND) * self.room.enclosure * self.wetness;
        }
    }
}

/// Build `r`'s voice: its sample set looping when `library` holds it,
/// else its procedural voice (an unknown name warns and falls back to a
/// noise bed), else silence.
pub(super) fn build_voice(
    voices: &VoiceRegistry,
    r: &SoundRef,
    controls: Arc<VoiceControls>,
    seed: u32,
    library: &SampleLibrary,
) -> Box<dyn crate::voice::Voice> {
    if let Some(set) = r.samples.as_deref().and_then(|n| library.find(n)) {
        return Box::new(crate::voices::sample_loop::SampleLoop::new(
            controls,
            seed,
            library.bank.clone(),
            library.set(set),
        ));
    }
    let Some(name) = r.procedural.as_deref() else {
        return Box::new(crate::voices::Silence);
    };
    let args = VoiceArgs {
        controls: controls.clone(),
        seed,
        params: &r.params,
    };
    voices.build(name, &args).unwrap_or_else(|| {
        log::warn!("sounds: no procedural voice {name:?}; using a noise bed");
        Box::new(crate::voices::noise_bed::NoiseBed::new(
            controls, seed, 800.0, 0.7,
        ))
    })
}

/// Gather the water simulation's flux and foam per chunk within reach,
/// in the simulation's key order (chunks contiguous).
pub(super) fn gather_sim(
    sim: Option<&lithium_sim::Simulation>,
    frame: crate::frame::AudioFrame,
    listener: Vec3,
    radius: f32,
    agg: &mut Aggregator,
) {
    agg.flow.clear();
    agg.foam.clear();
    let Some(sim) = sim else {
        return;
    };
    let water = sim.water();
    // Bricks from the frame's anchor brick (a whole number of bricks).
    let fb = frame.anchor >> lithium_core::consts::BRICK_SHIFT as i32;
    let near = |gb: IVec3| {
        let p = ((gb - fb).as_vec3() + 0.5) * crate::soundmap::BRICK_M;
        (p.distance(listener) <= radius).then_some(p)
    };
    let push = |list: &mut Vec<SimChunk>, gb: IVec3, v: u32| {
        if v == 0 {
            return;
        }
        let Some(p) = near(gb) else {
            return;
        };
        let chunk = gb.div_euclid(IVec3::splat(lithium_core::consts::CHUNK_BRICKS as i32));
        let v = v as f32;
        match list.last_mut() {
            Some(s) if s.chunk == chunk => {
                s.centroid = (s.centroid * s.value + p * v) / (s.value + v);
                s.value += v;
            }
            _ => list.push(SimChunk {
                chunk,
                value: v,
                centroid: p,
            }),
        }
    };
    water.for_each_flow(|gb, v| push(&mut agg.flow, gb, v));
    water.for_each_foam(|gb, v| push(&mut agg.foam, gb, v));
}
