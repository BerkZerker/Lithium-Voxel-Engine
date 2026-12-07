//! Playing events (split from `engine_events.rs`): the queued
//! [`SoundEvent`]s become one-shots on the pooled event voices, each
//! with its file picked from its sample set (or its procedural kind),
//! one occlusion ray and the room's send.

use glam::Vec3;
use lithium_core::World;

use super::{STARTLE_EXPLOSION_M, hash01};
use crate::acoustics::{HIGH, MID};
use crate::aggregate::attenuation;
use crate::engine::{AudioEngine, AudioInputs};
use crate::events::{EventSpec, MaterialEvent, Shaping, SoundEvent};
use crate::mixer::{EmitterState, OPEN_CUTOFF_HZ};

/// Plays the sample log remembers ([`AudioEngine::recent_samples`]).
pub const SAMPLE_LOG: usize = 64;

/// Seconds a procedural event of `spec` keeps its voice.
fn duration(spec: &EventSpec, size: f32) -> f64 {
    use crate::voices::event::EventKind as K;
    match spec.kind {
        K::Explosion => 3.0 + size as f64,
        K::Crumble | K::Splash => 1.2,
        _ => 0.8,
    }
}

/// One play: what, where, how loud and how softened.
struct Shot {
    spec: EventSpec,
    position: Vec3,
    gain: f32,
    size: Option<f32>,
    strength: f32,
    shape: Shaping,
}

impl Shot {
    fn new(spec: EventSpec, position: Vec3, gain: f32, strength: f32) -> Self {
        Self {
            spec,
            position,
            gain,
            size: None,
            strength,
            shape: Shaping::default(),
        }
    }

    fn shaped(mut self, shape: Shaping) -> Self {
        self.shape = shape;
        self
    }
}

impl AudioEngine {
    /// Play the queued events (called by `update` after the acoustics).
    pub(crate) fn play_events(&mut self, inputs: &AudioInputs<'_>, listener: Vec3) {
        let queue = std::mem::take(&mut self.queue);
        let none = EventSpec::none();
        for ev in &queue {
            let pos = self.frame.to_frame(ev.position());
            let mut size = None;
            let table = &self.event_table;
            let named = |n: &str| table.named(n).copied().unwrap_or(none);
            let mut shape = Shaping::default();
            // (spec, gain, strength 0..1 for `pick = "strength"`)
            let (spec, gain, strength) = match ev {
                SoundEvent::Footstep {
                    material,
                    speed,
                    foliage,
                    landing,
                    foot,
                    ..
                } => {
                    let cfg = &self.cadence.config();
                    let g = cfg.gain(*speed, *landing, *foot);
                    shape = Shaping {
                        tone_hz: cfg.tone(*speed, landing.is_some()),
                        attack_s: cfg.attack_ms * 1e-3,
                        tail_s: cfg.max_s,
                    };
                    if *foliage {
                        let swish = named("swish");
                        let brush = Shot::new(swish, pos, g * 0.6, g).shaped(shape);
                        self.play(brush, inputs.world, listener);
                    }
                    let spec = *self
                        .event_table
                        .material(*material, MaterialEvent::Footstep);
                    (spec, g, g)
                }
                SoundEvent::Dig {
                    material, voxels, ..
                } => {
                    let s = ((*voxels as f32).ln().max(0.0) / 10.0).min(1.0);
                    let spec = *table.material(*material, MaterialEvent::Dig);
                    (spec, 0.4 + 0.3 * s, s)
                }
                SoundEvent::Place {
                    material, voxels, ..
                } => {
                    let s = ((*voxels as f32).ln().max(0.0) / 10.0).min(1.0);
                    let spec = *table.material(*material, MaterialEvent::Place);
                    (spec, 0.4 + 0.3 * s, s)
                }
                SoundEvent::Break {
                    material, voxels, ..
                } => {
                    let s = ((*voxels as f32).ln().max(0.0) / 8.0).clamp(0.2, 2.0);
                    size = Some(s);
                    let spec = *table.material(*material, MaterialEvent::Break);
                    (spec, 0.8, s / 2.0)
                }
                SoundEvent::Impact {
                    material, speed, ..
                } => {
                    let g = ((speed - 0.5) / 6.0).clamp(0.05, 1.5);
                    let spec = *table.material(*material, MaterialEvent::Impact);
                    (spec, g, g / 1.5)
                }
                SoundEvent::Splash { size: s, .. } => {
                    size = Some(*s);
                    (named("splash"), 0.5 + 0.3 * s, s / 2.0)
                }
                SoundEvent::Explosion { size: s, .. } => {
                    size = Some(*s);
                    if pos.distance(listener) < STARTLE_EXPLOSION_M {
                        self.startle_for(self.clock_s, 0xE4B);
                    }
                    (self.explosion, 1.0, s / 2.0)
                }
                SoundEvent::Tool { name, .. } => match table.tool(name) {
                    Some(s) => (*s, 1.0, 0.5),
                    None => continue,
                },
                SoundEvent::Rule { rule, .. } => match table.rules.get(*rule) {
                    Some(r) => (r.3, 0.7, 0.5),
                    None => continue,
                },
                SoundEvent::Drip { .. } => (named("drip"), 0.5, 0.5),
                SoundEvent::Gust { strength, .. } => {
                    let g = (strength / 12.0).clamp(0.2, 1.5);
                    (named("gust"), g, g / 1.5)
                }
                SoundEvent::Custom { name, gain, .. } => match table.named(name) {
                    Some(s) => (*s, *gain, (*gain).clamp(0.0, 1.0)),
                    None => {
                        log::debug!("sounds: no [event.{name}]");
                        continue;
                    }
                },
            };
            let shot = Shot {
                size,
                ..Shot::new(spec, pos, gain, strength).shaped(shape)
            };
            self.play(shot, inputs.world, listener);
        }
        self.queue = queue;
        self.queue.clear();
    }

    /// Start `spec` at `position` on the free (or oldest) event voice;
    /// `strength` (0..1) picks the file of a `pick = "strength"` set.
    fn play(&mut self, shot: Shot, world: &World, listener: Vec3) {
        let Shot {
            spec,
            position,
            gain,
            size,
            strength,
            shape,
        } = shot;
        if spec.kind == crate::voices::event::EventKind::None || self.pool.is_empty() {
            return;
        }
        let d = position.distance(listener);
        let played = self.event_state.played;
        let jitter_db = spec.gain_jitter_db * (hash01(played, 0x33) * 2.0 - 1.0);
        let mut level = gain * spec.gain * attenuation(d).sqrt() * 10f32.powf(jitter_db / 20.0);
        if level < 1e-3 {
            return;
        }
        // One occlusion ray (about a microsecond).
        let mut cutoff = OPEN_CUTOFF_HZ;
        if d > 0.5 {
            let dir = (position - listener) / d;
            if let Some(h) = world.trace(self.frame.ray(listener, dir), 0.0, d - 0.3).hit {
                let band = &self.acoustic_materials.transmission[h.material as usize];
                level *= band[MID].max(0.08);
                cutoff = crate::acoustics::cutoff(0.0, band[HIGH]);
            }
        }
        let now = self.clock_s;
        let i = self
            .pool
            .iter()
            .position(|s| s.ends_s <= now)
            .unwrap_or_else(|| {
                self.pool
                    .iter()
                    .enumerate()
                    .min_by(|a, b| a.1.started_s.total_cmp(&b.1.started_s))
                    .map_or(0, |(i, _)| i)
            });
        self.event_state.played += 1;
        let sample = spec.set.map(|set| {
            let k = self.library.pick(
                set,
                &mut self.pick_state[set],
                hash01(played, 0x5A),
                strength,
            );
            self.sample_log[(self.sample_plays % SAMPLE_LOG as u64) as usize] = k as u32;
            self.sample_plays += 1;
            k
        });
        let params = spec.controls(sample, hash01(played, 0x77), size, shape);
        let len = match sample.and_then(|k| self.library.bank.get(k)) {
            Some(s) => (s.seconds() / params[crate::voices::event::slot::PITCH].max(0.1)) as f64,
            None => duration(&spec, size.unwrap_or(0.5)),
        };
        let len = if shape.tail_s > 0.0 {
            len.min(shape.tail_s as f64)
        } else {
            len
        };
        let dc = self.room.critical_distance.max(0.1);
        let send = (d.max(1.0) / dc).min(2.0) * self.room.enclosure * self.wetness;
        let s = &mut self.pool[i];
        s.controls.set_level(level);
        for (k, v) in params.iter().enumerate() {
            s.controls.set_param(k, *v);
        }
        s.controls.trigger();
        s.started_s = now;
        s.ends_s = now + len;
        s.active = true;
        s.last = EmitterState {
            position,
            cutoff_hz: cutoff,
            send,
            active: true,
        };
        let id = s.id;
        self.backend.set_emitter(
            id,
            &EmitterState {
                position,
                cutoff_hz: cutoff,
                send,
                active: true,
            },
        );
        self.event_state.played_events += 1;
    }

    /// The files the last sample plays used, oldest first (at most
    /// [`SAMPLE_LOG`]; diagnostics and the capture tests).
    pub fn recent_samples(&self) -> Vec<&str> {
        let n = self.sample_plays.min(SAMPLE_LOG as u64);
        (self.sample_plays - n..self.sample_plays)
            .filter_map(|k| {
                let i = self.sample_log[(k % SAMPLE_LOG as u64) as usize];
                self.library.bank.get(i as usize).map(|s| s.file.as_str())
            })
            .collect()
    }

    /// Sample-based event plays so far.
    pub fn sample_plays(&self) -> u64 {
        self.sample_plays
    }
}
