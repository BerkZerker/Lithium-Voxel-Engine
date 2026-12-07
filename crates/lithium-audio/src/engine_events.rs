//! The engine's event side: turning what the world did into
//! [`SoundEvent`]s and playing them on the pooled event voices
//! (`docs/systems/audio.md` "Events").

use glam::{DVec3, IVec3, Vec3};
use lithium_core::World;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::destruct::ToolParams;
use lithium_core::observe::ObservedKind;

use crate::engine::{AudioEngine, AudioInputs};
use crate::events::SoundEvent;
use crate::footsteps::Gait;
use crate::mixer::EmitterState;

mod ground;
mod play;

/// Least seconds between two impact sounds of one object.
pub const IMPACT_INTERVAL_S: f64 = 0.15;
/// Least seconds between two sounds of one rule in one chunk.
pub const RULE_INTERVAL_S: f64 = 2.0;
/// Birds stay quiet this long after an explosion or near a fire, at
/// least (the rest of a hashed 20-60 s).
pub const STARTLE_MIN_S: f64 = 20.0;
/// Fire this close (metres) startles the birds.
pub const STARTLE_FIRE_M: f32 = 15.0;
/// Explosions this close (metres) startle the birds.
pub const STARTLE_EXPLOSION_M: f32 = 60.0;

/// Where the walking player is, for footsteps and splashes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Walker {
    /// The feet, world metres.
    pub feet: DVec3,
    /// Standing on something.
    pub on_ground: bool,
    /// Horizontal speed, m/s (the body's own, not the frame's
    /// displacement: against a wall it is zero).
    pub speed: f32,
    /// Vertical speed, m/s (up is positive).
    pub vertical_speed: f32,
    /// Airspeed of the glider while its wings are open, m/s (0 with them
    /// closed): the air rushing past (`glide_rush`).
    pub airspeed: f32,
}

/// One pooled event voice.
pub(crate) struct EventSlot {
    pub(crate) id: crate::mixer::EmitterId,
    pub(crate) controls: std::sync::Arc<crate::voice::VoiceControls>,
    pub(crate) ends_s: f64,
    pub(crate) started_s: f64,
    /// Whether its track runs.
    pub(crate) active: bool,
    /// The placement last sent.
    pub(crate) last: EmitterState,
}

/// Event bookkeeping the engine keeps between frames (fixed sizes, no
/// allocation per frame).
#[derive(Debug, Clone)]
pub(crate) struct EventState {
    /// (serial, time) of recent impacts.
    pub(crate) impacts: [(u64, f64); 64],
    /// (rule, chunk, time) of recent rule sounds.
    pub(crate) rules: [(usize, IVec3, f64); 64],
    /// Objects in water last frame (serials).
    pub(crate) wet: Vec<u64>,
    pub(crate) wet_next: Vec<u64>,
    pub(crate) last_feet: Option<DVec3>,
    pub(crate) feet_wet: bool,
    pub(crate) startle_until: f64,
    pub(crate) played: u64,
    pub(crate) played_events: u64,
}

impl Default for EventState {
    fn default() -> Self {
        Self {
            impacts: [(u64::MAX, f64::MIN); 64],
            rules: [(usize::MAX, IVec3::ZERO, f64::MIN); 64],
            wet: Vec::new(),
            wet_next: Vec::new(),
            last_feet: None,
            feet_wet: false,
            startle_until: f64::MIN,
            played: 0,
            played_events: 0,
        }
    }
}

pub use play::SAMPLE_LOG;

pub(crate) fn hash01(a: u64, b: u32) -> f32 {
    lithium_core::hash::unit(lithium_core::hash::hash_u32(
        (a as u32) ^ (a >> 32) as u32 ^ b.wrapping_mul(0x9E37_79B9),
    ))
}

impl AudioEngine {
    /// Queue `event` (it plays in the next [`AudioEngine::update`], with
    /// that frame's room and listener).
    pub fn emit(&mut self, event: SoundEvent) {
        if self.queue.len() < 256 {
            self.queue.push(event);
        }
    }

    /// Replace the tool presets that name a destroy's tool (and so pick
    /// its `[tool.NAME]` sound): for a game that registers tools after
    /// building the engine, which takes the pack's from
    /// [`crate::AudioContent::tools`].
    pub fn set_tools(&mut self, tools: Vec<(String, ToolParams)>) {
        self.tools = tools;
    }

    /// Events from what the world's observer recorded, objects entering
    /// water, the walker and the cave (called by `update`).
    pub(crate) fn gather_events(&mut self, inputs: &AudioInputs<'_>, listener: Vec3) {
        let world = inputs.world;
        let now = self.clock_s;
        let frame = self.frame;
        let commands = std::mem::take(&mut self.commands);
        for c in &commands {
            match c.kind {
                ObservedKind::Edit(e, previous) => {
                    let edit = e.to_edit();
                    let (lo, hi) = edit.bounds_m();
                    let (lo, hi) = (frame.to_frame(lo), frame.to_frame(hi));
                    let position = frame.to_world((lo + hi) * 0.5);
                    let voxels = ((hi - lo).max(Vec3::splat(0.0625)).element_product()
                        * (VOXELS_PER_METER as f32).powi(3))
                        as u32;
                    let ev = if e.material == 0 {
                        (previous != 0).then_some(SoundEvent::Dig {
                            position,
                            material: previous,
                            voxels,
                        })
                    } else {
                        Some(SoundEvent::Place {
                            position,
                            material: e.material,
                            voxels,
                        })
                    };
                    self.queue.extend(ev);
                }
                ObservedKind::Destroy {
                    origin,
                    tool,
                    by_material,
                    ..
                } => {
                    let position = frame.to_world(
                        ((origin - frame.anchor).as_vec3() + 0.5) / VOXELS_PER_METER as f32,
                    );
                    for (m, n) in by_material {
                        if n > 0 {
                            self.queue.push(SoundEvent::Break {
                                position,
                                material: m,
                                voxels: n,
                            });
                        }
                    }
                    if let Some((name, _)) = self.tools.iter().find(|(_, p)| *p == tool) {
                        let name = name.clone();
                        self.queue.push(SoundEvent::Tool { position, name });
                    }
                }
                ObservedKind::Place(position, material) => self.queue.push(SoundEvent::Place {
                    position,
                    material,
                    voxels: 128,
                }),
                ObservedKind::Gust(centre, strength) => self.queue.push(SoundEvent::Gust {
                    position: centre,
                    strength,
                }),
                ObservedKind::Cut => self.queue.push(SoundEvent::Custom {
                    name: "cut".into(),
                    position: inputs.listener.position,
                    gain: 0.5,
                }),
                _ => {}
            }
        }
        self.commands = commands;
        // Impacts, rate-limited per object.
        let impacts = std::mem::take(&mut self.impacts);
        for i in &impacts {
            let st = &mut self.event_state;
            let slot = (i.serial % st.impacts.len() as u64) as usize;
            let (serial, at) = st.impacts[slot];
            if serial == i.serial && now - at < IMPACT_INTERVAL_S {
                continue;
            }
            st.impacts[slot] = (i.serial, now);
            self.queue.push(SoundEvent::Impact {
                position: i.position,
                material: i.material,
                speed: i.speed,
            });
        }
        self.impacts = impacts;
        // Water falling into still water (the water simulation's impact
        // wakes): size from the energy, a 1 kJ fall about a thrown
        // stone's.
        let splashes = std::mem::take(&mut self.splashes);
        for s in &splashes {
            self.queue.push(SoundEvent::Splash {
                position: s.position,
                size: (0.7 * (s.energy / 1000.0).max(0.0).cbrt()).clamp(0.2, 2.0),
            });
        }
        self.splashes = splashes;
        // Rule triggers from the sound map's watched slots.
        for d in &self.map.deltas {
            let Some(rule) = self.rule_slots.iter().position(|&s| s == Some(d.slot)) else {
                continue;
            };
            let (_, appears, disappears, _) = &self.event_table.rules[rule];
            let fired = (!appears.is_empty() && d.after > d.before)
                || (!disappears.is_empty() && d.after < d.before);
            if !fired {
                continue;
            }
            let st = &mut self.event_state;
            let recent = st
                .rules
                .iter()
                .any(|&(r, c, t)| r == rule && c == d.chunk && now - t < RULE_INTERVAL_S);
            if recent {
                continue;
            }
            let k = (st.played as usize) % st.rules.len();
            st.rules[k] = (rule, d.chunk, now);
            st.played += 1;
            self.queue.push(SoundEvent::Rule {
                position: frame.to_world(d.position),
                rule,
            });
        }
        // Objects entering water.
        let st = &mut self.event_state;
        st.wet_next.clear();
        for (_, o) in world.objects.iter() {
            let v = frame.voxel(frame.to_frame(o.state.position));
            if world.materials.flows(world.get_voxel(0, v)) {
                st.wet_next.push(o.serial);
                if !st.wet.contains(&o.serial) {
                    let size = ((o.shape.voxel_count as f32).cbrt() / 16.0).clamp(0.3, 2.0);
                    self.queue.push(SoundEvent::Splash {
                        position: o.state.position,
                        size,
                    });
                }
            }
        }
        std::mem::swap(&mut st.wet, &mut st.wet_next);
        // The walker: footsteps by stride, splashes, landings.
        if let Some(w) = inputs.walker {
            self.walker_events(world, w, inputs.dt);
        } else {
            self.event_state.last_feet = None;
            self.cadence.reset();
        }
        // Drips under the cave's roof.
        if let Some(cave) = self.agg.plans.iter().position(|p| p.name == "cave") {
            let e = &self.agg.emitters[self.agg.plans[cave].first];
            let rate = e.params[0];
            if e.heard() > 0.01 && rate > 0.0 {
                let h = hash01(self.frames, 0xD41F);
                if h < rate * inputs.dt
                    && let Some(p) =
                        self.room.drips[(self.frames % 2) as usize].or(self.room.drips[0])
                {
                    self.queue.push(SoundEvent::Drip {
                        position: frame.to_world(p),
                    });
                }
            }
        }
        // Fire near the listener startles the birds.
        let fire_near = self.agg.plans.iter().any(|p| {
            p.name == "fire"
                && self.agg.emitters[p.first..p.first + p.count]
                    .iter()
                    .any(|e| e.energy > 0.0 && e.position.distance(listener) < STARTLE_FIRE_M)
        });
        if fire_near {
            self.startle_for(now, 0xF1E);
        }
    }

    pub(crate) fn startle_for(&mut self, now: f64, salt: u32) {
        let st = &mut self.event_state;
        let len = STARTLE_MIN_S + 40.0 * hash01(st.played, salt) as f64;
        st.startle_until = st.startle_until.max(now + len);
    }

    fn walker_events(&mut self, world: &World, w: Walker, dt: f32) {
        let frame = self.frame;
        let at = |p: Vec3| world.get_voxel(0, frame.voxel(p));
        let feet = frame.to_frame(w.feet);
        let st = &mut self.event_state;
        let wet = world.materials.flows(at(feet + Vec3::Y * 0.1));
        if wet && !st.feet_wet {
            self.queue.push(SoundEvent::Splash {
                position: w.feet,
                size: 0.6,
            });
        }
        st.feet_wet = wet;
        let Some(last) = st.last_feet.replace(w.feet) else {
            return;
        };
        let last = frame.to_frame(last);
        if Vec3::new(feet.x - last.x, 0.0, feet.z - last.z).length() > 2.0 {
            // A teleport (load, toggle): no steps.
            self.cadence.reset();
            return;
        }
        let gait = Gait {
            on_ground: w.on_ground,
            speed: w.speed,
            vertical: w.vertical_speed,
        };
        let Some(step) = self.cadence.update(dt, gait) else {
            return;
        };
        let ground = ground::probe(world, frame, feet);
        let material = if wet {
            at(feet + Vec3::Y * 0.1)
        } else {
            ground.material
        };
        self.queue.push(SoundEvent::Footstep {
            position: w.feet,
            material,
            speed: step.speed,
            foliage: ground.foliage,
            landing: step.fall,
            foot: step.foot,
        });
    }

    /// The material a walker at `feet` (world metres) sounds as
    /// standing on (diagnostics and tests).
    pub fn ground_under(&self, world: &World, feet: DVec3) -> u8 {
        ground::probe(world, self.frame, self.frame.to_frame(feet)).material
    }

    /// Pause the event voices that finished (kira skips paused tracks).
    pub(crate) fn rest_idle_voices(&mut self) {
        let now = self.clock_s;
        for s in &mut self.pool {
            if s.active && now > s.ends_s + 0.2 {
                s.active = false;
                self.backend.set_emitter(
                    s.id,
                    &EmitterState {
                        active: false,
                        ..s.last
                    },
                );
            }
        }
    }

    /// The startle level now (1 while scared, fading over 5 s).
    pub(crate) fn startle_now(&self) -> f32 {
        let left = self.event_state.startle_until - self.clock_s;
        (left / 5.0).clamp(0.0, 1.0) as f32
    }
}
