//! [`AudioEngine`]: the per-frame driver (`docs/systems/audio.md`
//! "Frame").
//!
//! Once per frame, after `Session::update` returned (a tick boundary):
//! [`AudioEngine::collect`] takes what the world's observer recorded,
//! then [`AudioEngine::update`] patches the sound map, aggregates the
//! virtual emitters, lets the layers drive them, and pushes levels,
//! parameters and placements to the backend. Nothing here writes the
//! world.

use std::sync::Arc;
use std::time::Instant;

use lithium_core::World;
use lithium_core::journal::BrickChange;
use lithium_core::observe::{Impact, ObservedCommand, Observer};

use crate::acoustics::{
    AcousticMaterials, AcousticResult, Acoustics, Occlusion, OcclusionQuery, RayAcoustics,
    RoomEstimate,
};
use crate::aggregate::Aggregator;
use crate::category::{AmbienceRegistry, DriveContext};
use crate::mixer::{
    AudioBackend, AudioError, CaptureBackend, EmitterDesc, EmitterId, EmitterState, Group,
    Placement,
};
use crate::sample_set::SampleLibrary;
use crate::settings::AudioSettings;
use crate::sound_ref::SoundRef;
use crate::soundmap::{CHUNK_M, SlotTable, SoundMap};
use crate::table::SoundTable;
use crate::timing::Timings;

mod content;
mod music;
mod step;
use crate::voice::VoiceControls;
use crate::voices::VoiceRegistry;
pub use content::{AudioContent, AudioInputs};
use step::{build_voice, gather_sim};

/// One emitter the engine drives.
struct Slot {
    id: EmitterId,
    controls: Arc<VoiceControls>,
}

/// How often the water simulation's flux and foam are gathered, Hz.
const SIM_GATHER_HZ: f32 = 10.0;

/// The sound engine (see the module docs).
pub struct AudioEngine {
    pub(crate) backend: Box<dyn AudioBackend>,
    settings: AudioSettings,
    table: SoundTable,
    registry: AmbienceRegistry,
    pub(crate) map: SoundMap,
    pub(crate) agg: Aggregator,
    slots: Vec<Slot>,
    changes: Vec<BrickChange>,
    pub(crate) commands: Vec<ObservedCommand>,
    pub(crate) impacts: Vec<Impact>,
    pub(crate) splashes: Vec<lithium_core::observe::Splash>,
    overflowed: bool,
    sim_due: f32,
    /// Sky openness at the listener (acoustics).
    pub openness: f32,
    /// Enclosure at the listener (acoustics).
    pub enclosure: f32,
    /// Birds' fear, 0..1.
    pub startle: f32,
    /// Main-thread and worker timings.
    pub timings: Timings,
    pub(crate) frames: u64,
    /// `LITHIUM_AUDIO_SOLO=NAME`: only this category plays (tuning).
    solo: Option<usize>,
    acoustics: Box<dyn Acoustics>,
    acoustic_due: f32,
    acoustic_updates: u64,
    queries: Vec<OcclusionQuery>,
    result: AcousticResult,
    occl: Vec<Occlusion>,
    round_robin: usize,
    /// The smoothed room estimate.
    pub room: RoomEstimate,
    /// The last update's raw estimate.
    pub room_raw: RoomEstimate,
    /// Scale of every reverb send (1: the critical-distance ratio).
    pub wetness: f32,
    pub(crate) acoustic_materials: AcousticMaterials,
    pub(crate) queue: Vec<crate::events::SoundEvent>,
    pub(crate) tools: Vec<(String, lithium_core::destruct::ToolParams)>,
    pub(crate) event_state: crate::engine_events::EventState,
    pub(crate) cadence: crate::footsteps::Cadence,
    pub(crate) music: Option<crate::music::MusicService>,
    pub(crate) event_table: crate::events::EventTable,
    pub(crate) library: SampleLibrary,
    /// Per sample set, its pick state (the last file, the round-robin
    /// position).
    pub(crate) pick_state: Vec<u32>,
    /// The bank indices of the last sample plays (a ring).
    pub(crate) sample_log: [u32; crate::engine_events::SAMPLE_LOG],
    pub(crate) sample_plays: u64,
    /// The explosion's sound ([`crate::SoundEvent::Explosion`], which a
    /// game emits).
    pub(crate) explosion: crate::events::EventSpec,
    pub(crate) pool: Vec<crate::engine_events::EventSlot>,
    pub(crate) rule_slots: Vec<Option<usize>>,
    /// Engine time: the sum of the updates' `dt`, seconds.
    pub(crate) clock_s: f64,
    /// Seconds each ambience emitter has been silent.
    quiet: Vec<f32>,
    /// Where every position the engine keeps is measured from (moves with
    /// the listener a lattice step at a time).
    pub(crate) frame: crate::frame::AudioFrame,
}

/// Emitters occluded per acoustics update: a third of them.
const OCCLUSION_SHARE: usize = 3;
/// Smoothing of the room estimate, seconds.
const ROOM_TAU_S: f32 = 0.5;
/// Distance an ambient emitter's send is computed at, metres.
const AMBIENT_SEND_DISTANCE_M: f32 = 4.0;
/// Most send over direct (+6 dB).
const MAX_SEND: f32 = 2.0;
/// A silent emitter pauses after this long (its level has faded out).
const QUIET_PAUSE_S: f32 = 0.5;

/// A stable seed for emitter `index` of category `id`.
fn seed(id: u16, index: usize) -> u32 {
    lithium_core::hash::hash_u32(((id as u32) << 8) ^ index as u32 ^ 0xA0D1_0000)
}

impl AudioEngine {
    /// An engine playing `content` through `backend`, with `voices`;
    /// turns the world's observer on (presentation only).
    pub fn new(
        backend: Box<dyn AudioBackend>,
        settings: AudioSettings,
        content: AudioContent,
        voices: &VoiceRegistry,
        world: &mut World,
    ) -> Result<Self, AudioError> {
        let registry = content
            .table
            .registry()
            .map_err(|e| AudioError::Output(format!("sound table: {e}")))?;
        Self::with_registry(backend, settings, content, registry, voices, world)
    }

    /// [`AudioEngine::new`] with a registry a game built (its own
    /// categories and layers on top of, or instead of, the table's).
    pub fn with_registry(
        mut backend: Box<dyn AudioBackend>,
        settings: AudioSettings,
        content: AudioContent,
        registry: AmbienceRegistry,
        voices: &VoiceRegistry,
        world: &mut World,
    ) -> Result<Self, AudioError> {
        let AudioContent {
            table,
            samples,
            use_samples,
            tools,
            music,
        } = content;
        // Rule triggers count their materials in slots of their own.
        let extra: Vec<(String, Vec<String>)> = table
            .rule
            .iter()
            .map(|(n, r)| {
                let mut m = r.appears.clone();
                m.extend(r.disappears.iter().cloned());
                (format!("rule:{n}"), m)
            })
            .collect();
        let slots_table = SlotTable::build(&world.materials, &registry, &extra);
        let rule_slots: Vec<Option<usize>> =
            extra.iter().map(|(n, _)| slots_table.slot(n)).collect();
        // The sample sets the table's sounds and the registry's voices
        // name, decoded once.
        let library = if use_samples {
            let mut wanted = table.referenced_sets();
            wanted.extend(
                registry
                    .categories()
                    .iter()
                    .filter_map(|c| c.def.voice.samples.clone()),
            );
            SampleLibrary::load(&table.sample_set, &wanted, &samples)
        } else {
            log::info!("sounds: samples off; procedural voices only");
            SampleLibrary::default()
        };
        let event_table = crate::events::EventTable::new(world, &table, &library);

        let radius = registry
            .categories()
            .iter()
            .map(|c| c.def.radius_m)
            .fold(0.0f32, f32::max)
            .max(CHUNK_M);
        let mut map = SoundMap::new(slots_table, radius, true);
        for s in rule_slots.iter().flatten() {
            map.watch(*s);
        }
        let agg = Aggregator::new(&registry, map.table());
        let mut slots = Vec::with_capacity(agg.emitters.len());
        for (i, e) in agg.emitters.iter().enumerate() {
            let plan = &agg.plans[e.category];
            let def = registry
                .get(&plan.name)
                .map(|c| c.def.voice.clone())
                .unwrap_or_else(|| SoundRef::procedural("rustle", &[]));
            let controls = VoiceControls::new();
            let voice = build_voice(
                voices,
                &def,
                controls.clone(),
                seed(plan.id, e.index),
                &library,
            );
            let id = backend.add_emitter(
                &EmitterDesc {
                    name: agg.emitter_name(i),
                    placement: if e.ambient {
                        Placement::Ambient
                    } else {
                        Placement::Spatial
                    },
                    group: Group::Ambience,
                },
                voice,
            )?;
            slots.push(Slot { id, controls });
        }
        let mut pool = Vec::with_capacity(settings.event_voices as usize);
        for k in 0..settings.event_voices.clamp(1, 64) {
            let controls = VoiceControls::new();
            let voice = crate::voices::event::EventVoice::new(
                controls.clone(),
                seed(0xEEEE, k as usize),
                Some(library.bank.clone()),
            );
            let id = backend.add_emitter(
                &EmitterDesc {
                    name: format!("event.{k}"),
                    placement: Placement::Spatial,
                    group: Group::Events,
                },
                Box::new(voice),
            )?;
            pool.push(crate::engine_events::EventSlot {
                id,
                controls,
                ends_s: f64::MIN,
                started_s: f64::MIN,
                active: false,
                last: EmitterState {
                    active: false,
                    ..Default::default()
                },
            });
            backend.set_emitter(
                id,
                &EmitterState {
                    active: false,
                    ..Default::default()
                },
            );
        }
        backend.set_volumes(&settings.volumes());
        world.observe.enable();
        let acoustic_materials = AcousticMaterials::new(world, &table);
        let cadence = crate::footsteps::Cadence::new(table.footsteps.clone());
        let acoustics = Box::new(RayAcoustics::new(acoustic_materials.clone()));
        let n = agg.emitters.len();
        Ok(Self {
            backend,
            settings,
            table,
            registry,
            map,
            agg,
            slots,
            changes: Vec::new(),
            commands: Vec::new(),
            impacts: Vec::new(),
            splashes: Vec::new(),
            overflowed: false,
            sim_due: 0.0,
            openness: 1.0,
            enclosure: 0.0,
            startle: 0.0,
            timings: Timings::default(),
            frames: 0,
            solo: None,
            acoustics,
            acoustic_due: 0.0,
            acoustic_updates: 0,
            queries: Vec::new(),
            result: AcousticResult::default(),
            occl: (0..n).map(Occlusion::open).collect(),
            round_robin: 0,
            room: RoomEstimate::default(),
            room_raw: RoomEstimate::default(),
            wetness: 0.5,
            acoustic_materials,
            queue: Vec::new(),
            tools,
            event_state: Default::default(),
            cadence,
            music: crate::music::MusicService::new(&music, 0x6D15_7000),
            event_table,
            pick_state: vec![0; library.sets.len()],
            sample_log: [0; crate::engine_events::SAMPLE_LOG],
            sample_plays: 0,
            explosion: crate::events::EventSpec::compile(
                &SoundRef::procedural("explosion", &[]),
                &SampleLibrary::default(),
            ),
            library,
            pool,
            rule_slots,
            clock_s: 0.0,
            quiet: vec![QUIET_PAUSE_S; n],
            frame: crate::frame::AudioFrame::default(),
        }
        .with_solo_from_env())
    }

    fn with_solo_from_env(mut self) -> Self {
        if let Ok(name) = std::env::var("LITHIUM_AUDIO_SOLO") {
            self.solo = self.agg.plans.iter().position(|p| p.name == name);
            log::info!("audio: solo {name:?} ({:?})", self.solo);
        }
        self
    }

    /// Replace the acoustics estimator (a game's own, or a fixed one).
    pub fn set_acoustics(&mut self, acoustics: Box<dyn Acoustics>) {
        self.acoustics = acoustics;
    }

    /// The sample sets that loaded (empty with samples off or no files).
    pub fn samples(&self) -> &SampleLibrary {
        &self.library
    }

    /// The acoustic material table.
    pub fn acoustic_materials(&self) -> &AcousticMaterials {
        &self.acoustic_materials
    }

    /// Event sounds played so far.
    pub fn events_played(&self) -> u64 {
        self.event_state.played_events
    }

    /// The output.
    pub fn backend(&self) -> &dyn AudioBackend {
        self.backend.as_ref()
    }

    /// The output, mutable.
    pub fn backend_mut(&mut self) -> &mut dyn AudioBackend {
        self.backend.as_mut()
    }

    /// The capture output, when the backend is a [`CaptureBackend`].
    pub fn capture_output(&mut self) -> Option<&mut crate::mixer::capture::CaptureOutput> {
        self.backend
            .as_any_mut()?
            .downcast_mut::<CaptureBackend>()
            .map(|c| c.output())
    }

    /// The settings.
    pub fn settings(&self) -> &AudioSettings {
        &self.settings
    }

    /// The sound table.
    pub fn table(&self) -> &SoundTable {
        &self.table
    }

    /// The categories.
    pub fn registry(&self) -> &AmbienceRegistry {
        &self.registry
    }

    /// The sound map.
    pub fn map(&self) -> &SoundMap {
        &self.map
    }

    /// The aggregator and its emitters.
    pub fn aggregator(&self) -> &Aggregator {
        &self.agg
    }

    /// Change the volumes (machine settings).
    pub fn set_settings(&mut self, settings: AudioSettings) {
        self.settings = settings;
        self.backend.set_volumes(&settings.volumes());
    }

    /// Silence everything (or not) without changing the settings.
    pub fn set_muted(&mut self, muted: bool) {
        let mut v = self.settings.volumes();
        if muted {
            v.master_db = -60.0;
        }
        self.backend.set_volumes(&v);
    }

    /// Updates run so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Forget the world (it was replaced by a load): recount everything.
    pub fn reset(&mut self) {
        self.map.reset();
    }

    /// Take what the world's observer recorded since the last frame
    /// (swaps buffers: no allocation, no world state touched).
    pub fn collect(&mut self, observer: &mut Observer) {
        self.overflowed |=
            observer.take_into(&mut self.changes, &mut self.commands, &mut self.impacts);
        observer.take_splashes(&mut self.splashes);
    }

    /// Wait until every chunk within reach is counted (reports, tests).
    pub fn settle(&mut self, inputs: &AudioInputs<'_>) {
        let centre = self.reframe(inputs.listener.position);
        self.map
            .update(inputs.world, self.frame, centre, &[], false, true);
    }

    /// The frame the engine's positions are in.
    pub fn frame(&self) -> crate::frame::AudioFrame {
        self.frame
    }

    /// Move the frame to the listener at world point `listener` when it
    /// left its lattice cell, carrying every kept position along; returns
    /// the listener in the frame.
    fn reframe(&mut self, listener: glam::DVec3) -> glam::Vec3 {
        let to = crate::frame::AudioFrame::at(listener);
        // Before the first update nothing is placed yet: no carrying.
        if to != self.frame && self.frames == 0 {
            self.frame = to;
        }
        if to != self.frame {
            let d = self.frame.shift_to(to);
            for e in &mut self.agg.emitters {
                e.position += d;
            }
            for r in [&mut self.room, &mut self.room_raw, &mut self.result.room] {
                for p in r.drips.iter_mut().flatten() {
                    *p += d;
                }
            }
            for o in self.occl.iter_mut().chain(&mut self.result.occlusion) {
                if let Some(p) = &mut o.detour {
                    *p += d;
                }
            }
            for s in &mut self.pool {
                s.last.position += d;
                if s.active {
                    self.backend.set_emitter(s.id, &s.last);
                }
            }
            self.frame = to;
        }
        to.to_frame(listener)
    }

    /// Read the world and steer the voices (once per frame, after
    /// [`AudioEngine::collect`]).
    pub fn update(&mut self, inputs: &AudioInputs<'_>) {
        let start = Instant::now();
        let listener = self.reframe(inputs.listener.position);
        self.clock_s += inputs.dt as f64;
        self.startle = self.startle_now();
        self.backend
            .set_listener(listener, inputs.listener.rotation());
        let changes = std::mem::take(&mut self.changes);
        self.map.update(
            inputs.world,
            self.frame,
            listener,
            &changes,
            std::mem::take(&mut self.overflowed),
            false,
        );
        self.changes = changes;
        self.timings
            .map
            .push(start.elapsed().as_secs_f32() * 1000.0);
        let t_agg = Instant::now();
        self.sim_due -= inputs.dt;
        if self.sim_due <= 0.0 {
            self.sim_due = 1.0 / SIM_GATHER_HZ;
            gather_sim(
                inputs.sim,
                self.frame,
                listener,
                self.map.radius_m,
                &mut self.agg,
            );
        }
        let cx = DriveContext {
            wind: &inputs.world.wind,
            time_s: inputs.time_s,
            hour: inputs.hour,
            frame: self.frame,
            listener,
            openness: self.openness,
            enclosure: self.enclosure,
            startle: self.startle,
            rush: inputs.walker.map_or(0.0, |w| w.airspeed),
        };
        self.agg
            .update(&self.map, &cx, self.frame.chunk(), inputs.dt);
        self.timings
            .aggregate
            .push(t_agg.elapsed().as_secs_f32() * 1000.0);
        self.acoustic_due -= inputs.dt;
        if self.acoustic_due <= 0.0 {
            self.acoustic_due = 1.0 / self.settings.acoustics_hz.max(0.5);
            self.run_acoustics(inputs.world, listener, inputs.dt.max(1.0 / 120.0));
        }
        self.apply_acoustics(listener);
        self.gather_events(inputs, listener);
        let t_push = Instant::now();
        self.play_events(inputs, listener);
        self.update_music(inputs, listener);
        for (i_emit, (e, s)) in self.agg.emitters.iter().zip(&self.slots).enumerate() {
            let solo = self.solo.is_none_or(|c| c == e.category);
            s.controls.set_level(if solo { e.heard() } else { 0.0 });
            for (i, &v) in e.params.iter().enumerate() {
                s.controls.set_param(i, v);
            }
            // Silent emitters pause (after their level has faded out).
            let heard = e.heard() > 1e-4 && solo;
            let quiet_for = if heard {
                0.0
            } else {
                self.quiet[i_emit] + inputs.dt
            };
            self.quiet[i_emit] = quiet_for;
            self.backend.set_emitter(
                s.id,
                &EmitterState {
                    position: e.position,
                    cutoff_hz: e.cutoff_hz,
                    send: e.send,
                    active: quiet_for < QUIET_PAUSE_S,
                },
            );
        }
        self.rest_idle_voices();
        self.timings
            .push
            .push(t_push.elapsed().as_secs_f32() * 1000.0);
        self.frames += 1;
        self.timings
            .main
            .push(start.elapsed().as_secs_f32() * 1000.0);
    }
}
