//! A sound reference: a registered procedural voice with parameters, a
//! named sample set, or both (`sounds.toml`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What plays: `{ procedural = NAME, ...params }`, `{ samples = SET }`
/// or both. With both, the set's files play and the procedural voice is
/// the fallback when none of them loads (or with `--audio-samples off`),
/// so a pack that ships no files still sounds. The same reference works
/// for a material's events, a category's voice, a rule's event or a
/// tool's event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SoundRef {
    /// A procedural voice registered in the [`crate::voices::VoiceRegistry`]
    /// (ambience) or an event kind (events), by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedural: Option<String>,
    /// A `[sample_set.NAME]` of the same table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<String>,
    /// The procedural voice's parameters (names per voice; unknown ones
    /// are ignored).
    #[serde(flatten)]
    pub params: BTreeMap<String, f32>,
}

impl SoundRef {
    /// A procedural reference with `params`.
    pub fn procedural(name: &str, params: &[(&str, f32)]) -> Self {
        Self {
            procedural: Some(name.to_string()),
            samples: None,
            params: params.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }

    /// A reference to sample set `set` alone (no procedural fallback).
    pub fn samples(set: &str) -> Self {
        Self {
            procedural: None,
            samples: Some(set.to_string()),
            params: BTreeMap::new(),
        }
    }

    /// This reference with sample set `set` in front of its procedural
    /// voice.
    pub fn with_samples(mut self, set: &str) -> Self {
        self.samples = Some(set.to_string());
        self
    }

    /// Parameter `key` of the procedural voice, or `default`.
    pub fn param(&self, key: &str, default: f32) -> f32 {
        self.params.get(key).copied().unwrap_or(default)
    }

    /// The procedural voice's name, if any.
    pub fn voice_name(&self) -> Option<&str> {
        self.procedural.as_deref()
    }

    /// The reference without its sample set (what plays with
    /// `--audio-samples off`, or when no file of the set loads).
    pub fn procedural_only(&self) -> Self {
        Self {
            samples: None,
            ..self.clone()
        }
    }
}
