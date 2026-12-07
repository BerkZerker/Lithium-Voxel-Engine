//! Sample sets (`[sample_set.NAME]` in `sounds.toml`): a named group of
//! files with how one is picked per play and how much it varies,
//! referenced from any sound by `samples = "NAME"`.
//!
//! ```toml
//! [sample_set.step_stone]
//! files = ["sounds/step/stone_1.ogg", "sounds/step/stone_2.ogg"]
//! gain_db = -4.0          # on top of the event's own gain
//! gain_jitter_db = 1.5    # +- per play
//! pitch_jitter = 0.05     # +- 5 % per play
//! pick = "shuffle"        # shuffle | random | round_robin | strength | layers
//!
//! [sample_set.stream]
//! files = ["sounds/water/trickle.ogg", "sounds/water/stream.ogg"]
//! loop = true
//! crossfade_s = 2.0
//! pick = "layers"         # every file plays, crossfaded by a voice parameter
//! layer_param = 0
//! layer_range = [0.0, 1.0]
//! ```
//!
//! [`SampleLibrary`] is a table's sets resolved against a
//! [`SampleBank`]: the files that loaded, by set. A set none of whose
//! files loaded resolves to nothing, and its sounds play their
//! procedural voice.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::samples::{SampleBank, SampleSource};

/// How a set picks the file of one play.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    /// At random, never the same file twice in a row (with two or more).
    #[default]
    Shuffle,
    /// At random.
    Random,
    /// In order.
    RoundRobin,
    /// Events: files ordered soft to loud, picked by the event's strength
    /// (an impact's speed, a break's size), with a neighbour at random.
    Strength,
    /// Loops: every file plays at once, crossfaded by voice parameter
    /// `layer_param` across `layer_range` (light wind to gale, trickle to
    /// torrent).
    Layers,
}

/// Most files a `pick = "layers"` set crossfades.
pub const MAX_LAYERS: usize = 8;

fn default_crossfade() -> f32 {
    1.5
}

fn unit_range() -> [f32; 2] {
    [0.0, 1.0]
}

fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn is_shuffle(p: &Pick) -> bool {
    *p == Pick::Shuffle
}

fn is_default_crossfade(v: &f32) -> bool {
    *v == default_crossfade()
}

fn is_unit_range(v: &[f32; 2]) -> bool {
    *v == unit_range()
}

/// One `[sample_set.NAME]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SampleSet {
    /// Files relative to the pack (Ogg Vorbis, WAV or FLAC), each listed
    /// in `sounds/LICENSES.toml`.
    pub files: Vec<String>,
    /// Gain in dB on top of the sound's own level.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_db: f32,
    /// Random gain change per play, +- dB (events).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gain_jitter_db: f32,
    /// Random pitch change, +- fraction: per play for events, per emitter
    /// for loops.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pitch_jitter: f32,
    /// Low-pass in Hz over every play of the set (0: none): takes the
    /// edge off a recording that is too bright for its surface.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub lowpass_hz: f32,
    /// How a play picks its file.
    #[serde(default, skip_serializing_if = "is_shuffle")]
    pub pick: Pick,
    /// Loop (ambience) rather than play once (events).
    #[serde(default, rename = "loop", skip_serializing_if = "is_false")]
    pub looped: bool,
    /// Loops: seconds over which one file hands over to the next (or to
    /// its own start), equal power.
    #[serde(
        default = "default_crossfade",
        skip_serializing_if = "is_default_crossfade"
    )]
    pub crossfade_s: f32,
    /// `pick = "layers"`: the voice parameter (0..6, the category layer's
    /// parameter order) that crossfades the files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer_param: Option<usize>,
    /// `pick = "layers"`: the parameter values at the first and the last
    /// file.
    #[serde(default = "unit_range", skip_serializing_if = "is_unit_range")]
    pub layer_range: [f32; 2],
}

impl SampleSet {
    /// A set of `files` with default settings.
    pub fn new(files: &[&str]) -> Self {
        Self {
            files: files.iter().map(|s| s.to_string()).collect(),
            gain_db: 0.0,
            gain_jitter_db: 0.0,
            pitch_jitter: 0.0,
            lowpass_hz: 0.0,
            pick: Pick::Shuffle,
            looped: false,
            crossfade_s: default_crossfade(),
            layer_param: None,
            layer_range: unit_range(),
        }
    }

    /// Why this set is malformed, if it is.
    pub fn check(&self) -> Result<(), String> {
        if self.files.is_empty() {
            return Err("no files".into());
        }
        if !(self.crossfade_s >= 0.0 && self.crossfade_s.is_finite()) {
            return Err(format!("crossfade_s {} is negative", self.crossfade_s));
        }
        if !(0.0..1.0).contains(&self.pitch_jitter) {
            return Err(format!(
                "pitch_jitter {} is outside 0..1",
                self.pitch_jitter
            ));
        }
        if self.pick == Pick::Layers {
            if !self.looped {
                return Err("pick = \"layers\" needs loop = true".into());
            }
            match self.layer_param {
                Some(p) if p < crate::voice::PARAMS => {}
                _ => return Err("pick = \"layers\" needs layer_param 0..5".into()),
            }
            if self.files.len() > MAX_LAYERS {
                return Err(format!(
                    "pick = \"layers\" takes at most {MAX_LAYERS} files"
                ));
            }
            if self.layer_range[0] == self.layer_range[1] {
                return Err("layer_range is empty".into());
            }
        }
        Ok(())
    }
}

/// A set resolved against the bank: the indices of its files that
/// loaded, in the set's order.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSet {
    /// The set's name.
    pub name: String,
    /// Its definition.
    pub set: SampleSet,
    /// Bank indices of the files that loaded (never empty).
    pub ids: Vec<usize>,
    /// The longest file, seconds.
    pub longest_s: f32,
}

/// A table's sample sets resolved against a [`SampleBank`] (see the
/// module docs).
#[derive(Debug, Clone, Default)]
pub struct SampleLibrary {
    /// The decoded files.
    pub bank: Arc<SampleBank>,
    /// Sets with at least one loaded file.
    pub sets: Vec<LoadedSet>,
    by_name: BTreeMap<String, usize>,
}

impl SampleLibrary {
    /// Load the files of the sets named in `wanted` (each set once) from
    /// `source` and resolve them. A set without a loaded file is logged
    /// once and left out.
    pub fn load(
        sets: &BTreeMap<String, SampleSet>,
        wanted: &[String],
        source: &SampleSource,
    ) -> Self {
        let start = std::time::Instant::now();
        let mut names: Vec<&String> = wanted.iter().collect();
        names.sort();
        names.dedup();
        let files: Vec<String> = names
            .iter()
            .filter_map(|n| sets.get(*n))
            .flat_map(|s| s.files.iter().cloned())
            .collect();
        let mut bank = SampleBank::new();
        if !files.is_empty() {
            if matches!(source, SampleSource::None) {
                log::info!(
                    "sounds: {} sample sets named but no sample source; procedural voices play",
                    names.len()
                );
            } else {
                bank.load_many(source, &files);
            }
        }
        let mut out = Self::default();
        for name in names {
            let Some(set) = sets.get(name) else {
                continue;
            };
            let ids: Vec<usize> = set.files.iter().filter_map(|f| bank.find(f)).collect();
            if ids.is_empty() {
                if !matches!(source, SampleSource::None) {
                    log::warn!(
                        "sounds: sample set {name:?} has no playable file; its sounds use the procedural voice"
                    );
                }
                continue;
            }
            let longest_s = ids
                .iter()
                .filter_map(|&i| bank.get(i))
                .map(|s| s.seconds())
                .fold(0.0, f32::max);
            out.by_name.insert(name.clone(), out.sets.len());
            out.sets.push(LoadedSet {
                name: name.clone(),
                set: set.clone(),
                ids,
                longest_s,
            });
        }
        log::info!(
            "sounds: {} sample sets, {} files ({:.1} MB decoded) in {:.2} s from {}",
            out.sets.len(),
            bank.len(),
            bank.bytes() as f64 / 1e6,
            start.elapsed().as_secs_f64(),
            source.describe()
        );
        out.bank = Arc::new(bank);
        out
    }

    /// The resolved set `name`'s index, if any of its files loaded.
    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    /// Set `i`.
    pub fn set(&self, i: usize) -> &LoadedSet {
        &self.sets[i]
    }

    /// The bank index of one play of set `set`: `state` is the set's pick
    /// state (the last pick, or the round-robin position), `u` a stable
    /// hash in 0..1, `strength` the event's strength in 0..1.
    pub fn pick(&self, set: usize, state: &mut u32, u: f32, strength: f32) -> usize {
        let s = &self.sets[set];
        let n = s.ids.len();
        let k = match s.set.pick {
            _ if n == 1 => 0,
            Pick::Random => ((u * n as f32) as usize).min(n - 1),
            Pick::Shuffle => {
                // One of the other n - 1 files.
                let last = (*state as usize).min(n - 1);
                let j = ((u * (n - 1) as f32) as usize).min(n - 2);
                if j >= last { j + 1 } else { j }
            }
            Pick::RoundRobin => (*state as usize + 1) % n,
            Pick::Strength | Pick::Layers => {
                let centre = strength.clamp(0.0, 1.0) * (n - 1) as f32;
                let off = if u < 0.25 {
                    -1.0
                } else if u > 0.75 {
                    1.0
                } else {
                    0.0
                };
                ((centre.round() + off).clamp(0.0, (n - 1) as f32)) as usize
            }
        };
        *state = k as u32;
        s.ids[k]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::Sample;

    fn library(pick: Pick, n: usize) -> SampleLibrary {
        let mut bank = SampleBank::new();
        let mut set = SampleSet::new(&[]);
        for i in 0..n {
            let file = format!("f{i}.wav");
            bank.insert(Sample {
                file: file.clone(),
                frames: vec![0; 100 * (i + 1)],
                rate: 100,
            });
            set.files.push(file);
        }
        set.pick = pick;
        let ids = (0..n).collect();
        let mut lib = SampleLibrary {
            bank: Arc::new(bank),
            ..Default::default()
        };
        lib.by_name.insert("s".into(), 0);
        lib.sets.push(LoadedSet {
            name: "s".into(),
            set,
            ids,
            longest_s: n as f32,
        });
        lib
    }

    #[test]
    fn shuffle_never_repeats_and_reaches_every_file() {
        let lib = library(Pick::Shuffle, 4);
        let mut state = 0;
        let mut last = usize::MAX;
        let mut seen = [0; 4];
        for i in 0..400 {
            let u = lithium_core::hash::unit(lithium_core::hash::hash_u32(i));
            let k = lib.pick(0, &mut state, u, 0.5);
            assert_ne!(k, last);
            seen[k] += 1;
            last = k;
        }
        assert!(seen.iter().all(|&c| c > 60), "{seen:?}");
    }

    #[test]
    fn round_robin_cycles_and_strength_orders() {
        let lib = library(Pick::RoundRobin, 3);
        let mut state = 2;
        let picks: Vec<usize> = (0..6).map(|_| lib.pick(0, &mut state, 0.5, 0.0)).collect();
        assert_eq!(picks, [0, 1, 2, 0, 1, 2]);
        let lib = library(Pick::Strength, 5);
        let mut state = 0;
        assert_eq!(lib.pick(0, &mut state, 0.5, 0.0), 0);
        assert_eq!(lib.pick(0, &mut state, 0.5, 1.0), 4);
        assert_eq!(lib.pick(0, &mut state, 0.9, 0.5), 3);
    }

    #[test]
    fn malformed_sets_are_refused() {
        assert!(SampleSet::new(&[]).check().is_err());
        let mut s = SampleSet::new(&["a.ogg"]);
        assert!(s.check().is_ok());
        s.pick = Pick::Layers;
        assert!(s.check().is_err(), "layers without a loop");
        s.looped = true;
        assert!(s.check().is_err(), "layers without a parameter");
        s.layer_param = Some(0);
        assert!(s.check().is_ok());
    }
}
