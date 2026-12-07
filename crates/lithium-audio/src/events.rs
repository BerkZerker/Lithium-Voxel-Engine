//! Event sounds (`docs/systems/audio.md` "Events"): what happened, as a
//! [`SoundEvent`], turned into a one-shot on a pooled event voice by
//! [`crate::AudioEngine::emit`].
//!
//! The engine emits most events itself from what the world's observer
//! recorded (applied edits, destroys, physics impacts), the sound map
//! (rule triggers such as fire catching), the walker (footsteps), objects
//! entering water (splashes) and the acoustics (drips). A game emits its
//! own, [`SoundEvent::Custom`] by name from `sounds.toml`'s `[event.*]`.

use glam::DVec3;
use lithium_core::World;

use crate::sample_set::SampleLibrary;
use crate::sound_ref::SoundRef;
use crate::table::SoundTable;
use crate::voice::PARAMS;
use crate::voices::event::{EventKind, slot};

/// Something that sounds once.
#[derive(Debug, Clone, PartialEq)]
pub enum SoundEvent {
    /// A footstep of the walker on `material`, at `speed` m/s; `foliage`
    /// when walking through grass or flowers.
    Footstep {
        /// Where (the feet).
        position: DVec3,
        /// The ground's material.
        material: u8,
        /// Walking speed, m/s (the step's loudness and tone follow it).
        speed: f32,
        /// Brushing through foliage.
        foliage: bool,
        /// How fast the body came down, m/s, when this is a landing.
        landing: Option<f32>,
        /// Which foot (alternates).
        foot: bool,
    },
    /// Voxels dug away with a brush.
    Dig {
        /// Where.
        position: DVec3,
        /// The material removed.
        material: u8,
        /// Rough size of the edit, voxels.
        voxels: u32,
    },
    /// Voxels placed with a brush.
    Place {
        /// Where.
        position: DVec3,
        /// The material placed.
        material: u8,
        /// Rough size of the edit, voxels.
        voxels: u32,
    },
    /// Voxels broken by the break tool.
    Break {
        /// Where.
        position: DVec3,
        /// The material broken.
        material: u8,
        /// How many.
        voxels: u32,
    },
    /// An object struck something.
    Impact {
        /// Where.
        position: DVec3,
        /// The material struck (0: another object).
        material: u8,
        /// Approach speed, m/s.
        speed: f32,
    },
    /// Something entered water.
    Splash {
        /// Where.
        position: DVec3,
        /// Size, 0..2 (a footstep 0.3, a thrown stone 0.7, a log 1.5).
        size: f32,
    },
    /// An explosion (a game's; the engine emits none).
    Explosion {
        /// Where.
        position: DVec3,
        /// Size, 0..2.
        size: f32,
    },
    /// A rule of `sounds.toml` fired (fire catching, fire dying).
    Rule {
        /// Where.
        position: DVec3,
        /// Index of the rule in the table's `[rule.*]` order.
        rule: usize,
    },
    /// A tool's own sound (`[tool.NAME]`).
    Tool {
        /// Where.
        position: DVec3,
        /// The tool's name.
        name: String,
    },
    /// A drop of water in a cave.
    Drip {
        /// Where.
        position: DVec3,
    },
    /// A gust of wind.
    Gust {
        /// Where.
        position: DVec3,
        /// Peak speed, m/s.
        strength: f32,
    },
    /// A game's event, by `[event.NAME]` in `sounds.toml`.
    Custom {
        /// The event's name.
        name: String,
        /// Where.
        position: DVec3,
        /// Linear gain.
        gain: f32,
    },
}

impl SoundEvent {
    /// Where it happens.
    pub fn position(&self) -> DVec3 {
        match self {
            Self::Footstep { position, .. }
            | Self::Dig { position, .. }
            | Self::Place { position, .. }
            | Self::Break { position, .. }
            | Self::Impact { position, .. }
            | Self::Splash { position, .. }
            | Self::Explosion { position, .. }
            | Self::Rule { position, .. }
            | Self::Tool { position, .. }
            | Self::Drip { position }
            | Self::Gust { position, .. }
            | Self::Custom { position, .. } => *position,
        }
    }
}

/// A sound reference compiled for an event voice (`Copy`: playing one
/// allocates nothing).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EventSpec {
    /// What the voice synthesises ([`EventKind::Sample`] for a sample
    /// set).
    pub kind: EventKind,
    /// Hardness, size, grit, ring.
    pub params: [f32; 4],
    /// Linear gain (the set's `gain_db` for samples).
    pub gain: f32,
    /// The sample set, an index into the engine's
    /// [`crate::sample_set::SampleLibrary`] (for [`EventKind::Sample`]).
    pub set: Option<usize>,
    /// Random pitch change per play, fraction.
    pub pitch_jitter: f32,
    /// Random gain change per play, +- dB.
    pub gain_jitter_db: f32,
    /// Low-pass in Hz over every play (0: none).
    pub lowpass_hz: f32,
}

/// How one play is softened beyond its spec: the engine sets it per
/// event (footsteps), zeros are "as recorded".
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shaping {
    /// Low-pass in Hz (0: none).
    pub tone_hz: f32,
    /// Fade-in, seconds.
    pub attack_s: f32,
    /// Longest the play lasts, seconds, fading out (0: its own length).
    pub tail_s: f32,
}

impl EventSpec {
    /// A silent spec.
    pub fn none() -> Self {
        Self {
            kind: EventKind::None,
            params: [0.0; 4],
            gain: 0.0,
            set: None,
            pitch_jitter: 0.0,
            gain_jitter_db: 0.0,
            lowpass_hz: 0.0,
        }
    }

    /// Compile `r`: its sample set when `library` holds it (some file
    /// loaded), else its procedural kind (an unknown name warns and falls
    /// back to a knock), else silence.
    pub fn compile(r: &SoundRef, library: &SampleLibrary) -> Self {
        if let Some(i) = r.samples.as_deref().and_then(|n| library.find(n)) {
            let s = &library.set(i).set;
            return Self {
                kind: EventKind::Sample,
                params: [0.0; 4],
                gain: 10f32.powf(s.gain_db / 20.0),
                set: Some(i),
                pitch_jitter: s.pitch_jitter,
                gain_jitter_db: s.gain_jitter_db,
                lowpass_hz: s.lowpass_hz,
            };
        }
        let Some(procedural) = r.procedural.as_deref() else {
            return Self::none();
        };
        let kind = EventKind::from_name(procedural).unwrap_or_else(|| {
            log::warn!("sounds: no event sound {procedural:?}; using a knock");
            EventKind::Knock
        });
        Self {
            kind,
            params: [
                r.param("hardness", 0.5),
                r.param("size", 0.5),
                r.param("grit", 0.0),
                r.param("ring", 0.0),
            ],
            gain: r.param("gain", 1.0),
            set: None,
            pitch_jitter: r.param("pitch_jitter", 0.06),
            gain_jitter_db: 0.0,
            lowpass_hz: r.param("lowpass_hz", 0.0),
        }
    }

    /// The controls' parameters for one play: `sample` is the bank index
    /// the set picked (samples), `jitter` a stable hash in 0..1 for the
    /// pitch.
    pub fn controls(
        &self,
        sample: Option<usize>,
        jitter: f32,
        size: Option<f32>,
        shape: Shaping,
    ) -> [f32; PARAMS] {
        let mut p = [0.0; PARAMS];
        p[slot::KIND] = self.kind as u32 as f32;
        p[slot::HARDNESS] = self.params[0];
        p[slot::SIZE] = size.unwrap_or(self.params[1]);
        p[slot::GRIT] = self.params[2];
        p[slot::RING] = self.params[3];
        p[slot::PITCH] = 1.0 + self.pitch_jitter * (jitter * 2.0 - 1.0);
        p[slot::TONE] = match (self.lowpass_hz > 0.0, shape.tone_hz > 0.0) {
            (true, true) => self.lowpass_hz.min(shape.tone_hz),
            (true, false) => self.lowpass_hz,
            _ => shape.tone_hz,
        };
        p[slot::ATTACK] = shape.attack_s;
        p[slot::TAIL] = shape.tail_s;
        if let Some(i) = sample {
            p[slot::HARDNESS] = i as f32;
        }
        p
    }
}

/// Which of a material's sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialEvent {
    /// Walking on it.
    Footstep = 0,
    /// Something hitting it.
    Impact = 1,
    /// Breaking it.
    Break = 2,
    /// Digging it.
    Dig = 3,
    /// Placing it.
    Place = 4,
}

/// Per material id, the five compiled material sounds; plus rules, tools
/// and named events.
#[derive(Debug, Clone)]
pub struct EventTable {
    /// `[material][MaterialEvent]`.
    pub materials: Vec<[EventSpec; 5]>,
    /// `[rule.*]` in table order: (name, appears, disappears, spec).
    pub rules: Vec<(String, Vec<String>, Vec<String>, EventSpec)>,
    /// `[tool.*]` by name.
    pub tools: Vec<(String, EventSpec)>,
    /// `[event.*]` by name.
    pub named: Vec<(String, EventSpec)>,
}

impl EventTable {
    /// Compile `table` for `world`'s materials, with the sample sets
    /// resolved in `library`.
    pub fn new(world: &World, table: &SoundTable, library: &SampleLibrary) -> Self {
        let c = |r: &Option<SoundRef>| {
            r.as_ref()
                .map_or_else(EventSpec::none, |r| EventSpec::compile(r, library))
        };
        let mut materials = Vec::with_capacity(256);
        for m in 0..=255u8 {
            let name = world.materials.name(m).unwrap_or("");
            let s = table.material_sound(name);
            materials.push([
                c(&s.footstep),
                c(&s.impact),
                c(&s.breaking),
                c(&s.dig),
                c(&s.place),
            ]);
        }
        let rules = table
            .rule
            .iter()
            .map(|(n, r)| {
                (
                    n.clone(),
                    r.appears.clone(),
                    r.disappears.clone(),
                    EventSpec::compile(&r.event, library),
                )
            })
            .collect();
        let tools = table
            .tool
            .iter()
            .map(|(n, t)| (n.clone(), EventSpec::compile(&t.event, library)))
            .collect();
        let named = table
            .event
            .iter()
            .map(|(n, e)| (n.clone(), EventSpec::compile(&e.sound, library)))
            .collect();
        Self {
            materials,
            rules,
            tools,
            named,
        }
    }

    /// Material `m`'s sound `which`.
    pub fn material(&self, m: u8, which: MaterialEvent) -> &EventSpec {
        &self.materials[m as usize][which as usize]
    }

    /// The named event `name`.
    pub fn named(&self, name: &str) -> Option<&EventSpec> {
        self.named.iter().find(|(n, _)| n == name).map(|(_, s)| s)
    }

    /// The tool sound `name`.
    pub fn tool(&self, name: &str) -> Option<&EventSpec> {
        self.tools.iter().find(|(n, _)| n == name).map(|(_, s)| s)
    }
}
