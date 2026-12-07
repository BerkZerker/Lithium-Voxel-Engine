//! The procedural voices and their registry (`docs/systems/audio.md`
//! "Voices").
//!
//! Every default sound is synthesised: fundsp noise colours and
//! state-variable filters, envelopes and grains, steered by the
//! parameters their layer writes. A voice is built by name from a
//! [`crate::sound_ref::SoundRef`]; a game registers its own with
//! [`VoiceRegistry::register`] and refers to it from `sounds.toml`.

pub mod ambience;
pub mod dsp;
pub mod event;
pub mod life;
pub mod noise_bed;
pub mod sample_loop;
pub mod water;
pub mod wind;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::voice::{Voice, VoiceControls};

/// A voice that plays nothing (a sound with neither a loaded sample set
/// nor a procedural voice).
pub struct Silence;

impl Voice for Silence {
    fn set_sample_rate(&mut self, _: f32) {}
    fn render(&mut self, _: &mut [crate::voice::StereoFrame]) {}
}

/// What a voice is built from.
pub struct VoiceArgs<'a> {
    /// The controls the engine writes.
    pub controls: Arc<VoiceControls>,
    /// A stable seed (category id and emitter index).
    pub seed: u32,
    /// The sound reference's parameters (`brightness`, `hardness`, ...).
    pub params: &'a BTreeMap<String, f32>,
}

impl VoiceArgs<'_> {
    /// Parameter `key` or `default`.
    pub fn param(&self, key: &str, default: f32) -> f32 {
        self.params.get(key).copied().unwrap_or(default)
    }
}

/// Builds a voice.
pub type VoiceFactory = Arc<dyn Fn(&VoiceArgs<'_>) -> Box<dyn Voice> + Send + Sync>;

/// Procedural ambience voices by name.
#[derive(Clone, Default)]
pub struct VoiceRegistry {
    voices: BTreeMap<String, VoiceFactory>,
}

impl std::fmt::Debug for VoiceRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.voices.keys()).finish()
    }
}

impl VoiceRegistry {
    /// The built-in voices.
    pub fn with_builtins() -> Self {
        let mut r = Self::default();
        r.register(
            "wind",
            Arc::new(|a| Box::new(wind::WindVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "rustle",
            Arc::new(|a| {
                Box::new(ambience::Rustle::new(
                    a.controls.clone(),
                    a.seed,
                    a.param("brightness", 0.7),
                ))
            }),
        );
        r.register(
            "grass",
            Arc::new(|a| Box::new(ambience::GrassRustle::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "fire",
            Arc::new(|a| Box::new(ambience::FireVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "stream",
            Arc::new(|a| Box::new(water::Stream::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "whitewater",
            Arc::new(|a| Box::new(water::WhiteWaterVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "lapping",
            Arc::new(|a| Box::new(water::Lapping::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "birds",
            Arc::new(|a| Box::new(life::BirdsVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "insects",
            Arc::new(|a| Box::new(life::InsectsVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "cave",
            Arc::new(|a| Box::new(life::CaveVoice::new(a.controls.clone(), a.seed))),
        );
        r.register(
            "noise",
            Arc::new(|a| {
                Box::new(noise_bed::NoiseBed::new(
                    a.controls.clone(),
                    a.seed,
                    a.param("centre_hz", 800.0),
                    a.param("q", 0.7),
                ))
            }),
        );
        r
    }

    /// Add or replace a voice under `name`.
    pub fn register(&mut self, name: &str, factory: VoiceFactory) {
        self.voices.insert(name.to_string(), factory);
    }

    /// Whether `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.voices.contains_key(name)
    }

    /// Build voice `name`, or `None` if unknown.
    pub fn build(&self, name: &str, args: &VoiceArgs<'_>) -> Option<Box<dyn Voice>> {
        self.voices.get(name).map(|f| f(args))
    }

    /// Registered names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.voices.keys().map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::StereoFrame;

    /// Every built-in voice at level 1 with lively parameters renders a
    /// second of finite, audible, bounded sound, and nothing at level 0.
    #[test]
    fn every_voice_sounds_and_stays_bounded() {
        let r = VoiceRegistry::with_builtins();
        let params = BTreeMap::new();
        for name in r.names() {
            let controls = VoiceControls::new();
            let mut v = r
                .build(
                    name,
                    &VoiceArgs {
                        controls: controls.clone(),
                        seed: 7,
                        params: &params,
                    },
                )
                .expect("registered");
            v.set_sample_rate(48_000.0);
            let mut buf = vec![StereoFrame::ZERO; 256];
            v.render(&mut buf);
            assert!(
                buf.iter().all(|f| *f == StereoFrame::ZERO),
                "{name} sounds at level 0"
            );
            controls.set_level(1.0);
            for (i, p) in [6.0, 0.8, 0.7, 0.5, 0.5, 0.5].into_iter().enumerate() {
                controls.set_param(i, p);
            }
            // Birds and fire read calls and crackles per second.
            if name == "birds" {
                controls.set_param(0, 120.0);
            }
            if name == "fire" {
                controls.set_param(0, 0.8);
                controls.set_param(1, 30.0);
            }
            if name == "cave" {
                controls.set_param(0, 2.0);
            }
            let mut energy = 0.0f64;
            let mut peak = 0.0f32;
            for _ in 0..(48_000 / 256) {
                buf.fill(StereoFrame::ZERO);
                v.render(&mut buf);
                for f in &buf {
                    assert!(f.left.is_finite() && f.right.is_finite(), "{name}: NaN");
                    energy += (f.left * f.left) as f64;
                    peak = peak.max(f.left.abs());
                }
            }
            let rms = (energy / 48_000.0).sqrt();
            assert!(rms > 1e-3, "{name} is silent at level 1 (rms {rms})");
            assert!(peak < 8.0, "{name} peaks at {peak}");
        }
    }
}
