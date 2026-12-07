//! [`EntitySystem`]: the player entities and their per-step work,
//! plugged into the session as its [`EntityStep`] (characters.md §3).
//! Each step, in serial order: take in the players the spawn and despawn
//! commands queued and the inputs and carry orders sent, move each by the
//! pack's controller, put its hold on what it carries (`crate::carry`),
//! and fold their state into [`World::entity_hash`].

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use glam::DVec3;
use lithium_core::command::CommandError;
use lithium_core::command::custom::CommandRegistryError;
use lithium_core::hash::StableHasher;
use lithium_core::session::{EntityStep, Push};
use lithium_core::sweep::Sweep;
use lithium_core::{SaveSection, World};

use crate::command::{
    self, DESPAWN_ENTITY, DespawnEntityHandler, Event, GLIDER_TUNE, GliderTuneHandler,
    PlayerInputHandler, SPAWN_ENTITY, SharedState, SpawnEntity, SpawnEntityHandler,
    TELEPORT_ENTITY, TeleportEntityHandler, despawn_payload, teleport_payload,
};
use crate::config::PlayerConfig;
use crate::glider::GliderParams;
use crate::player::PLAYER_INPUT;
use crate::player::{Control, Controller, ControllerRegistry, MoveMode, PlayerInput, PlayerState};
use crate::save::{self, EntitySaveError};
use crate::store::{Entities, EntityId, Transform};

/// Why an entity system could not be made.
#[derive(Debug, thiserror::Error)]
pub enum EntitySystemError {
    /// The player config names a controller nobody registered.
    #[error("player: no controller {0:?}")]
    NoController(String),
    /// The world's command registry refused the entity commands.
    #[error(transparent)]
    Commands(#[from] CommandRegistryError),
}

/// CPU cost of the entity steps (wall time; presentation, never state).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EntityStats {
    /// Steps run.
    pub steps: u64,
    /// Entity updates run (entities times steps).
    pub entity_steps: u64,
    /// Microseconds spent in them.
    pub micros: f64,
}

impl EntityStats {
    /// Mean microseconds per entity per step.
    pub fn micros_per_entity_step(&self) -> f64 {
        if self.entity_steps == 0 {
            0.0
        } else {
            self.micros / self.entity_steps as f64
        }
    }
}

/// A checked entity section, ready to install.
struct LoadedEntities {
    store: Entities,
    live: BTreeSet<u64>,
    next_serial: u64,
    entity_hash: u64,
}

/// The players of a world and their per-step work.
pub struct EntitySystem {
    /// The store.
    pub entities: Entities,
    /// The pack's player.
    config: Arc<PlayerConfig>,
    /// The controller that moves the players.
    controller: Arc<dyn Controller>,
    /// Sweep scratch for the controller.
    sweep: Sweep,
    shared: SharedState,
    events: Vec<Event>,
    /// CPU cost so far.
    pub stats: EntityStats,
}

impl std::fmt::Debug for EntitySystem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntitySystem")
            .field("entities", &self.entities.len())
            .field("controller", &self.config.controller)
            .finish()
    }
}

impl EntitySystem {
    /// A system for players of `config`, moved by the built-in
    /// controller it names ([`ControllerRegistry`]).
    pub fn new(config: Arc<PlayerConfig>) -> Result<Self, EntitySystemError> {
        Self::with_controllers(config, &ControllerRegistry::default())
    }

    /// [`EntitySystem::new`] with a game's `controllers`: the config's
    /// `controller` field names the one that moves the players.
    pub fn with_controllers(
        config: Arc<PlayerConfig>,
        controllers: &ControllerRegistry,
    ) -> Result<Self, EntitySystemError> {
        let controller = controllers
            .get(&config.controller)
            .ok_or_else(|| EntitySystemError::NoController(config.controller.clone()))?
            .clone();
        Ok(Self {
            entities: Entities::default(),
            config,
            controller,
            sweep: Sweep::default(),
            shared: Arc::new(Mutex::new(Default::default())),
            events: Vec::new(),
            stats: EntityStats::default(),
        })
    }

    /// Register `lithium.spawn_entity`, `lithium.despawn_entity` and
    /// `lithium.player_input` in `world` (before its first step), handled
    /// for this system.
    pub fn register_commands(&self, world: &mut World) -> Result<(), CommandRegistryError> {
        world
            .commands
            .register(SpawnEntityHandler::new(self.shared.clone()))?;
        world
            .commands
            .register(DespawnEntityHandler::new(self.shared.clone()))?;
        world
            .commands
            .register(TeleportEntityHandler::new(self.shared.clone()))?;
        world
            .commands
            .register(PlayerInputHandler::new(self.shared.clone()))?;
        world
            .commands
            .register(GliderTuneHandler::new(self.shared.clone()))?;
        // Last: the ids above keep their numbers (networking).
        world
            .commands
            .register(crate::correct::PlayerStateHandler::new(self.shared.clone()))?;
        world
            .commands
            .register(crate::carry::CarryObjectHandler::new(self.shared.clone()))?;
        Ok(())
    }

    /// Issue `lithium.carry_object`: player `id` picks an object up,
    /// throws it or drops it (`order`) at its next step.
    pub fn carry(
        &mut self,
        world: &mut World,
        id: EntityId,
        order: crate::carry::CarryOrder,
    ) -> Result<(), CommandError> {
        let kind = world
            .commands
            .command(
                crate::carry::CARRY_OBJECT,
                crate::carry::carry_payload(id, order),
            )
            .ok_or(CommandError::Invalid(
                "lithium.carry_object is not registered",
            ))?;
        world.issue(kind).map(|_| ())
    }

    /// The pack's player.
    pub fn config(&self) -> &PlayerConfig {
        &self.config
    }

    /// Issue the command that spawns a player standing at `transform`
    /// (its feet), moved by the controller from the inputs
    /// [`EntitySystem::send_input`] sends. The player joins the store at
    /// the next step.
    pub fn spawn_player(
        &mut self,
        world: &mut World,
        transform: Transform,
    ) -> Result<EntityId, CommandError> {
        let serial = command::allocate_serial(&self.shared);
        let cmd = SpawnEntity { serial, transform };
        let kind =
            world
                .commands
                .command(SPAWN_ENTITY, cmd.encode())
                .ok_or(CommandError::Invalid(
                    "lithium.spawn_entity is not registered",
                ))?;
        world.issue(kind)?;
        Ok(serial)
    }

    /// Issue `lithium.player_input`: player `id` acts on `input` from the
    /// next step on (until the next input). Send it when the input
    /// changes; the angles go quantised (2^-16 turns).
    pub fn send_input(
        &mut self,
        world: &mut World,
        id: EntityId,
        input: &PlayerInput,
    ) -> Result<(), CommandError> {
        let kind = world
            .commands
            .command(PLAYER_INPUT, input.encode(id.0))
            .ok_or(CommandError::Invalid(
                "lithium.player_input is not registered",
            ))?;
        world.issue(kind).map(|_| ())
    }

    /// Issue the command that flies every player's glider with `glider`
    /// from the next step on (the A/B panel's live tuning).
    pub fn tune_glider(
        &self,
        world: &mut World,
        glider: &GliderParams,
    ) -> Result<(), CommandError> {
        let kind = world
            .commands
            .command(GLIDER_TUNE, command::glider_tune_payload(glider))
            .ok_or(CommandError::Invalid(
                "lithium.glider_tune is not registered",
            ))?;
        world.issue(kind).map(|_| ())
    }

    /// Issue the command that puts entity `id`'s feet at `feet` (from
    /// the next step; quantised to 1/4096 m).
    pub fn teleport(
        &mut self,
        world: &mut World,
        id: EntityId,
        feet: DVec3,
    ) -> Result<(), CommandError> {
        let kind = world
            .commands
            .command(TELEPORT_ENTITY, teleport_payload(id, feet))
            .ok_or(CommandError::Invalid(
                "lithium.teleport_entity is not registered",
            ))?;
        world.issue(kind).map(|_| ())
    }

    /// Issue the command that removes entity `id`.
    pub fn despawn(&mut self, world: &mut World, id: EntityId) -> Result<(), CommandError> {
        let kind = world
            .commands
            .command(DESPAWN_ENTITY, despawn_payload(id))
            .ok_or(CommandError::Invalid(
                "lithium.despawn_entity is not registered",
            ))?;
        world.issue(kind).map(|_| ())
    }

    /// The entity save section: the store, the serial counter and
    /// `world`'s [`World::entity_hash`]. Takes in queued spawns and
    /// despawns first (as the next step would), so nothing applied is
    /// lost.
    pub fn save_section(&mut self, world: &World) -> SaveSection {
        self.take_events();
        let mut out = save::Out::default();
        save::begin(
            &mut out,
            command::next_serial(&self.shared),
            world.entity_hash,
        );
        out.u32(self.entities.len() as u32);
        for (id, t, p) in self.entities.iter() {
            save::write_entity(&mut out, id, t, p);
        }
        save::section(out)
    }

    /// Replace the entities with a save's section (`None`: the save had
    /// no players) after [`World::apply_save`],
    /// and set [`World::entity_hash`] to what the saving world had, so
    /// the next step's state hash matches an unsaved run's. On error
    /// nothing changed ([`EntitySystem::check_section`] finds every such
    /// error before a caller replaces its world).
    pub fn load_section(
        &mut self,
        world: &mut World,
        bytes: Option<&[u8]>,
    ) -> Result<(), EntitySaveError> {
        let loaded = self.read_section(bytes)?;
        self.entities = loaded.store;
        command::restore(&self.shared, loaded.live, loaded.next_serial);
        world.entity_hash = loaded.entity_hash;
        Ok(())
    }

    /// Whether [`EntitySystem::load_section`] would take `bytes`.
    pub fn check_section(&self, bytes: Option<&[u8]>) -> Result<(), EntitySaveError> {
        self.read_section(bytes).map(|_| ())
    }

    /// The store, live set, counter and digest a section holds.
    fn read_section(&self, bytes: Option<&[u8]>) -> Result<LoadedEntities, EntitySaveError> {
        let data = match bytes {
            Some(b) => save::read(b)?,
            None => save::SectionData {
                next_serial: 0,
                entity_hash: 0,
                entities: Vec::new(),
            },
        };
        let mut store = Entities::default();
        let mut live = BTreeSet::new();
        for e in data.entities {
            live.insert(e.id.0);
            store.insert(e.id, e.transform, e.player);
        }
        Ok(LoadedEntities {
            store,
            live,
            next_serial: data.next_serial,
            entity_hash: data.entity_hash,
        })
    }

    /// Take in the queued spawns, despawns and inputs.
    fn take_events(&mut self) {
        command::take_events(&self.shared, &mut self.events);
        for e in self.events.drain(..) {
            match e {
                Event::Spawn(c) => {
                    let p = PlayerState::new(c.transform.position);
                    self.entities.insert(c.serial, c.transform, p);
                }
                Event::Despawn(id) => {
                    self.entities.remove(id);
                }
                Event::Teleport(id, feet) => {
                    if let Some(t) = self.entities.transform(id) {
                        let at = Transform {
                            position: feet,
                            ..*t
                        };
                        self.entities.set_transform(id, at);
                    }
                }
                Event::Input(id, input) => {
                    self.entities.set_input(id, input);
                }
                Event::State(id, transform, player) => {
                    self.entities.set_state(id, transform, *player);
                }
                Event::Tune(glider) => {
                    Arc::make_mut(&mut self.config).glider = glider;
                }
                Event::Carry(id, order) => {
                    if let Some(p) = self.entities.player_mut(id) {
                        crate::carry::take_order(p, order);
                    }
                }
            }
        }
    }

    /// One step of every entity on `world` itself: its pushes applied
    /// (with the default physics' gravity) and its digest set (tests,
    /// tools; a session steps through [`EntityStep`]).
    pub fn update(&mut self, world: &mut World) {
        let mut pushes = Vec::new();
        world.entity_hash = self.step_on(world, &mut pushes);
        world.carried.clear();
        let gravity = lithium_core::object::physics::PhysicsSettings::default().gravity;
        for p in &pushes {
            world.apply_push(p, gravity);
        }
    }

    /// One step of every entity (see the module docs) reading `view`;
    /// returns the digest for [`World::entity_hash`].
    fn step_on(&mut self, view: &World, pushes: &mut Vec<Push>) -> u64 {
        self.take_events();
        if self.entities.is_empty() {
            return 0;
        }
        let start = Instant::now();
        let config = &*self.config;
        let controller = &*self.controller;
        let sweep = &mut self.sweep;
        let mut hash = StableHasher::new();
        let mut count = 0u64;
        self.entities.for_each_mut(|id, transform, player| {
            count += 1;
            controller.step(&mut Control {
                world: view,
                pushes: &mut *pushes,
                transform,
                player,
                config,
                serial: id.0,
                sweep,
            });
            crate::carry::step(config, transform, player, pushes);
            hash_entity(&mut hash, id, transform);
            hash_player(&mut hash, player);
        });
        self.stats.steps += 1;
        self.stats.entity_steps += count;
        self.stats.micros += start.elapsed().as_secs_f64() * 1e6;
        hash.finish() | 1
    }

    /// The `lithium.player_state` command carrying player `id`'s current
    /// transform and movement state (networking.md §9), after the queued
    /// events this step would take in; `None` without that player or the
    /// command registered in `world`.
    pub fn correction(&mut self, world: &World, id: EntityId) -> Option<lithium_core::CommandKind> {
        self.take_events();
        let t = self.entities.transform(id)?;
        let p = self.entities.player(id)?;
        let payload = crate::correct::state_payload(id, t, p);
        world
            .commands
            .command(crate::correct::PLAYER_STATE, payload)
    }

    /// One step of player `id`'s controller on copies of its `transform`
    /// and `player` state, reading `view` and changing nothing else (the
    /// pushes it would make are dropped): a client's prediction of its
    /// own player (networking.md §9). `serial` names the player so its
    /// own box is not an obstacle; `sweep` is the caller's scratch.
    pub fn step_detached(
        &self,
        view: &World,
        id: EntityId,
        transform: &mut Transform,
        player: &mut PlayerState,
        sweep: &mut Sweep,
    ) {
        let mut pushes = Vec::new();
        self.controller.step(&mut Control {
            world: view,
            pushes: &mut pushes,
            transform,
            player,
            config: &self.config,
            serial: id.0,
            sweep,
        });
    }
}

impl EntityStep for EntitySystem {
    fn step(&mut self, world: &World, pushes: &mut Vec<Push>) -> u64 {
        self.step_on(world, pushes)
    }
}

/// A player's state in the digest: the input (quantised as sent), the
/// mode, the vertical speed at 2^-10 m/s, the contact flags (the
/// position is the transform's) and the glider (attitude at 2^-16,
/// speeds at 2^-10).
fn hash_player(h: &mut StableHasher, p: &PlayerState) {
    let i = &p.input;
    h.write_i64(i.forward as i64);
    h.write_i64(i.right as i64);
    h.write_u32(i.up as u32 | (i.down as u32) << 1 | (i.sprint as u32) << 2);
    h.write_u32((i.mode == MoveMode::Fly) as u32 | ((p.mode == MoveMode::Fly) as u32) << 1);
    h.write_i64((i.yaw as f64 * 65536.0).round() as i64);
    h.write_i64((i.pitch as f64 * 65536.0).round() as i64);
    h.write_i64((p.vertical_speed as f64 * 1024.0).round() as i64);
    h.write_u32(p.on_ground as u32 | (p.in_liquid as u32) << 1 | (p.body.is_some() as u32) << 2);
    h.write_u32(i.steering as u32);
    h.write_i64(i.stick[0] as i64);
    h.write_i64(i.stick[1] as i64);
    let g = &p.glider;
    h.write_u32(g.open as u32 | (g.held as u32) << 1);
    let q = |v: f32, scale: f64| (v as f64 * scale).round() as i64;
    for v in g.attitude.to_array() {
        h.write_i64(q(v, 65536.0));
    }
    for v in [g.spin, g.velocity, g.carry, p.water]
        .iter()
        .flat_map(|v| v.to_array())
    {
        h.write_i64(q(v, 1024.0));
    }
    // What it carries: nothing hashes as before (a world without carrying
    // keeps its hashes).
    use crate::carry::Holding;
    match p.holding {
        Holding::Nothing => {}
        Holding::Object { object, distance } => {
            h.write_u32(1);
            h.write_u64(object);
            h.write_u32(distance);
        }
        Holding::Releasing { object, speed } => {
            h.write_u32(2);
            h.write_u64(object);
            h.write_u32(speed);
        }
    }
}

/// Quantised (characters-math §3): positions 2^-12 m, the heading
/// 2^-16 rad.
fn hash_entity(h: &mut StableHasher, id: EntityId, t: &Transform) {
    h.write_u64(id.0);
    for v in (t.position * 4096.0).round().as_i64vec3().to_array() {
        h.write_i64(v);
    }
    h.write_i64((t.yaw as f64 * 65536.0).round() as i64);
}

#[cfg(test)]
mod carry_tests;
#[cfg(test)]
mod player_tests;
#[cfg(test)]
mod save_tests;
