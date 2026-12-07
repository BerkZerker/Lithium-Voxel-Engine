//! The single mutation path (ARCHITECTURE §4.5 "Commands").
//!
//! Every change to world state that is not derivable (streaming inserts
//! and evictions are; loading a save is a snapshot, not a change) is a
//! [`Command`] applied by [`World::apply_command`] at a clock step. A
//! command is self-describing and integer: brushes, poses and velocities
//! are fixed point ([`fixed`]), objects are named by their serial, never
//! by a pool index or [`crate::ObjectId`] slot. The world appends every
//! applied command to its [`CommandLog`] while recording, so a session
//! can be replayed into a fresh world ([`crate::Session::replay`]) and
//! streamed to peers.
//!
//! Who decides: the *authority* (the local app, or the server in a
//! networked session) builds commands, assigns object serials
//! ([`World::allocate_object_serial`]) and stamps each command with the
//! step it applies at. Physics only proposes stamps and deletions; the
//! [`crate::Session`] turns proposals into commands.
//!
//! Commands are refused, never half applied: a command touching a level
//! 0 chunk that is not loaded fails with [`CommandError::Unloaded`]
//! instead of treating it as air.

use glam::IVec3;
use thiserror::Error;

use crate::brick::Brick;
use crate::destruct::{DestroyCommand, DestroyPlan, DestroyReport};
use crate::edit::ChunkRange;
use crate::object::{ObjectState, solid_sphere};
use crate::packed::PackedChunk;
use crate::place::{MaterialUse, PlaceCommand, PlaceRefusal, PlacementPatch, RemovePiece};
use crate::world::{World, WorldError};

pub mod codec;
pub mod custom;
pub mod deposit;
pub mod fixed;
pub mod gust;
mod limit;
pub(crate) mod restore;
mod time;

#[cfg(test)]
mod tests;

pub use custom::{
    CommandHandler, CommandRegistry, CommandRegistryError, CustomCommand, Payload, PayloadReader,
};
pub use deposit::{DepositCommand, MAX_DEPOSIT_VOXELS};
pub use fixed::{FixedEdit, FixedPose, FixedShape, FixedState};
pub use gust::{GustCommand, GustKind, GustPreset, GustRegistry};

/// Who issued a command. Unused until networking (always
/// [`ClientId::LOCAL`]); carried so logs and wire formats need no change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u16);

impl ClientId {
    /// This machine.
    pub const LOCAL: ClientId = ClientId(0);
}

/// One world mutation, as the authority issued it.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// Issuing client: [`ClientId::LOCAL`] on this machine; a server stamps
    /// the id of the client a request came from.
    pub origin: ClientId,
    /// Per-client sequence number, for acknowledging predicted requests
    /// (0 for commands issued locally).
    pub seq: u32,
    /// What to do.
    pub kind: CommandKind,
}

impl Command {
    /// A command from this machine.
    pub fn local(kind: CommandKind) -> Self {
        Self {
            origin: ClientId::LOCAL,
            seq: 0,
            kind,
        }
    }
}

/// The mutations. New world changes add a variant here.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandKind {
    /// A brush edit at level 0, propagated to the coarser levels.
    Edit(FixedEdit),
    /// Cut a brush region out of the world into a new object.
    Cut(CutCommand),
    /// Create an object that was not cut from the world (a thrown stone).
    Spawn(SpawnCommand),
    /// Write an object back into the world at `pose` and delete it.
    Stamp {
        /// The object.
        serial: u64,
        /// Where it rests (the authority's pose; every peer stamps the
        /// same voxels whatever its local physics did).
        pose: FixedPose,
    },
    /// Delete an object (it fell out of the world).
    Despawn {
        /// The object.
        serial: u64,
    },
    /// Write recorded values back: undo and redo are forward commands.
    Restore(Box<Restore>),
    /// A force event: a tool's force spreads from a voxel, breaking and
    /// damaging what it reaches (`crate::destruct`). The world it is
    /// computed against is the one at the step it applies.
    Destroy(DestroyCommand),
    /// Add a local wind emitter (`World::wind`) at this step: a gust that
    /// sways grass and, through wind drag, pushes objects.
    Gust(GustCommand),
    /// A game-defined change, applied by the handler registered in
    /// [`World::commands`] (`custom`).
    Custom(CustomCommand),
    /// Set the time of day: the overlay's slider, a scrub key, a game's
    /// script or admin tool.
    SetTime {
        /// The new time of day.
        hour: crate::clock::DayPhase,
    },
    /// Set the length of a day in seconds, keeping the hour where it is;
    /// 0 stops the time of day (the pause key).
    SetDayLength {
        /// Seconds per day (0: stopped).
        seconds: u32,
    },
    /// Set the weather for a while (`/weather`): a
    /// storm or a calm over the wind cycle's own storms
    /// ([`crate::wind::Weather`]).
    SetWeather(crate::wind::WeatherCommand),
    /// Set the world's sea ([`World::sea`]): every setting at once, in
    /// range ([`crate::sea::SeaSettings::check`]). The waves push what
    /// floats and swims, so a change is a command (a tuning panel, a
    /// game's script).
    SetSea(crate::sea::SeaSettings),
    /// Stamp landed remnants (`deposit`): the authority's record of where
    /// falling voxel particles came to rest.
    Deposit(DepositCommand),
    /// Check what burnt-out voxels held
    /// ([`crate::destruct::SettleCommand`]): issued by the simulation as
    /// a consequence, never logged.
    Settle(crate::destruct::SettleCommand),
    /// Lay a registered pattern of pieces ([`crate::place`]).
    Place(PlaceCommand),
    /// Drop the placed pieces past their materials' load limits in the
    /// structure next to some storage bricks
    /// ([`crate::destruct::LoadCheck`]): issued by the authority after a
    /// command that wrote near pieces.
    CheckLoad(crate::destruct::LoadCheck),
    /// Remove the placed piece holding a voxel, leaving its joints
    /// ([`crate::place`]).
    RemovePiece(RemovePiece),
    /// Start the fall of the foliage near some storage bricks that no
    /// wood holds any more ([`crate::foliage`]): issued by the authority
    /// after a command that wrote voxels.
    CheckFoliage(crate::foliage::FoliageCheck),
    /// Burst an object's generated foliage into falling leaves: physics
    /// proposes it when the object strikes something, the authority
    /// issues it.
    Shed {
        /// The object.
        serial: u64,
    },
}

/// [`CommandKind::Cut`]: the region, the serial the new object gets and
/// the velocities it starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CutCommand {
    /// The brush region (its material is ignored; the region is removed).
    pub region: FixedEdit,
    /// Serial of the new object (from [`World::allocate_object_serial`]).
    pub serial: u64,
    /// Initial linear velocity, 1/4096 m/s.
    pub velocity: IVec3,
    /// Initial angular velocity, 1/4096 rad/s.
    pub angular_velocity: IVec3,
}

impl CutCommand {
    /// Cut `region` into object `serial`, at rest.
    pub fn at_rest(region: FixedEdit, serial: u64) -> Self {
        Self {
            region,
            serial,
            velocity: IVec3::ZERO,
            angular_velocity: IVec3::ZERO,
        }
    }
}

/// [`CommandKind::Spawn`]: a new object from a described shape.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnCommand {
    /// Serial of the new object.
    pub serial: u64,
    /// Its voxels.
    pub shape: SpawnShape,
    /// Its initial state.
    pub state: FixedState,
}

/// The voxels of a spawned object.
#[derive(Debug, Clone, PartialEq)]
pub enum SpawnShape {
    /// A solid ball centred in the object grid ([`solid_sphere`]).
    Ball {
        /// Radius in fixed point (1/4096 m).
        radius: i32,
        /// Material.
        material: u8,
    },
    /// Any voxels (pool refs local to the packed chunk).
    Voxels(Box<PackedChunk>),
}

impl SpawnShape {
    /// The object's voxels.
    pub fn pack(&self) -> PackedChunk {
        match self {
            SpawnShape::Ball { radius, material } => {
                solid_sphere(fixed::metres(*radius), *material)
            }
            SpawnShape::Voxels(p) => (**p).clone(),
        }
    }
}

/// A brick's contents as recorded for a restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrickValue {
    /// All air.
    Empty,
    /// All one material.
    Uniform(u8),
    /// Mixed.
    Mixed(Box<Brick>),
}

impl BrickValue {
    /// The brick.
    pub fn brick(&self) -> Brick {
        match self {
            BrickValue::Empty => Brick::EMPTY,
            BrickValue::Uniform(m) => Brick::filled(*m),
            BrickValue::Mixed(b) => **b,
        }
    }
}

/// One brick to write back: level, level-local chunk coordinate, brick
/// index in the chunk, the value and (level 0) its structure page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrickPatch {
    /// Level index.
    pub level: u8,
    /// Level-local chunk coordinate.
    pub chunk: IVec3,
    /// Brick index in the chunk (`x + y*8 + z*64`).
    pub brick: u16,
    /// Value.
    pub value: BrickValue,
    /// The brick's structure page (`crate::attr::StructureLayer`), written
    /// back exactly: `None` means no page (all bytes zero). Always `None`
    /// above level 0.
    pub structure: Option<Box<[u8; crate::consts::BRICK_VOXELS]>>,
    /// The brick's wear (`World::wear`), written back exactly, voxel
    /// indices in `voxel.x`; empty above level 0.
    pub wear: Vec<crate::destruct::WearEntry>,
}

/// One whole coarse chunk to write back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPatch {
    /// Level index (at least 1).
    pub level: u8,
    /// Level-local chunk coordinate.
    pub coord: IVec3,
    /// Its contents, or `None`: it was unloaded before the recorded edit
    /// rebuilt it, so rebuild it again from the restored finer level.
    pub packed: Option<PackedChunk>,
}

/// An object to recreate, under its old serial.
#[derive(Debug, Clone, PartialEq)]
pub struct ObjectRecord {
    /// Serial it had (and keeps).
    pub serial: u64,
    /// Voxels.
    pub packed: PackedChunk,
    /// State.
    pub state: FixedState,
}

/// [`CommandKind::Restore`]: values to write back. Bricks and chunks are
/// written finest level first; then objects in `remove` are deleted and
/// those in `create` recreated; then placement records are written back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Restore {
    /// Bricks, sorted by level.
    pub bricks: Vec<BrickPatch>,
    /// Whole coarse chunks, sorted by level.
    pub chunks: Vec<ChunkPatch>,
    /// Serials of objects to delete (missing ones are skipped).
    pub remove: Vec<u64>,
    /// Objects to recreate.
    pub create: Vec<ObjectRecord>,
    /// Placement records to write back exactly.
    pub placements: Vec<PlacementPatch>,
    /// Falling-foliage jobs to write back exactly: undo of the step that
    /// detached leaves stops their fall (the bricks bring the leaves
    /// back).
    pub foliage: Vec<crate::foliage::FoliagePatch>,
}

impl Restore {
    /// Whether it writes nothing.
    pub fn is_empty(&self) -> bool {
        self.bricks.is_empty()
            && self.chunks.is_empty()
            && self.remove.is_empty()
            && self.create.is_empty()
            && self.placements.is_empty()
            && self.foliage.is_empty()
    }
}

/// What an applied command did (the results the wrapped functions
/// return).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandOutcome {
    /// An edit: the level 0 chunks it touched.
    Edited(Option<ChunkRange>),
    /// A cut: the new object's serial, or `None` if the region held no
    /// solid voxel.
    Cut(Option<u64>),
    /// A spawn: the new object's serial.
    Spawned(u64),
    /// A stamp: the object is now world voxels.
    Stamped,
    /// A despawn: the object is gone (or was already).
    Despawned,
    /// A restore was written.
    Restored,
    /// A destroy event was applied.
    Destroyed {
        /// Voxels broken.
        broken: u32,
        /// Voxels damaged.
        damaged: u32,
        /// Debris objects created (serials `serial..serial + objects`
        /// of the command, minus any the world had no room for).
        objects: u32,
    },
    /// A gust's emitter was added under this id.
    Gust(u64),
    /// A custom command's handler returned this value.
    Custom(u64),
    /// The time of day or the day length changed: the cycle from now on.
    Time(crate::clock::DayCycle),
    /// The weather was set (`World::wind`'s `weather` from now on).
    Weather,
    /// The sea was set (`World::sea` from now on).
    Sea,
    /// Landed remnants were stamped.
    Deposited {
        /// Voxels written.
        voxels: u32,
    },
    /// A load check ran.
    LoadChecked {
        /// Pieces past their limits that fell.
        dropped: u32,
        /// Debris objects created.
        objects: u32,
        /// Voxels removed as remnants.
        remnants: u32,
    },
    /// A foliage check ran.
    FoliageChecked {
        /// Voxels detached (they fall over the next ticks).
        detached: u32,
    },
    /// A burn-out settle ran.
    Settled {
        /// Debris objects created.
        objects: u32,
        /// Voxels removed as remnants.
        remnants: u32,
    },
    /// A pattern was placed.
    Placed {
        /// The placement record's serial.
        serial: u64,
        /// Pieces written.
        pieces: u32,
        /// Materials written and replaced (the survival hook).
        report: Box<MaterialUse>,
    },
    /// A piece was removed; the material recovered is in
    /// [`MaterialUse::replaced`].
    PieceRemoved(Box<MaterialUse>),
    /// An object shed its generated foliage.
    Shed {
        /// Voxels shed (they fall as leaves).
        leaves: u32,
    },
}

/// Why a command was refused. A refused command changed nothing and is
/// not logged.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum CommandError {
    /// The world refused a write (pool exhaustion, the object cap, ...).
    #[error(transparent)]
    World(#[from] WorldError),
    /// A level 0 chunk the command touches is outside the window or not
    /// loaded yet: refused instead of treated as air. Move closer or
    /// wait for streaming, then retry.
    #[error("the command touches level 0 terrain that is not loaded")]
    Unloaded,
    /// No object has this serial.
    #[error("no object with serial {0}")]
    NoSuchObject(u64),
    /// An object with this serial already exists.
    #[error("object serial {0} is already in use")]
    SerialInUse(u64),
    /// The command is stamped for another step than the world's clock.
    #[error("command for step {tick} applied at step {step}")]
    NotDue {
        /// The command's step.
        tick: u64,
        /// The world's step.
        step: u64,
    },
    /// A position the command carries lies past the world's edge
    /// ([`crate::consts::WORLD_LIMIT_M`]).
    #[error("the command lies past the world's edge")]
    OutsideWorld,
    /// The command is malformed (a non-positive radius, ...).
    #[error("malformed command: {0}")]
    Invalid(&'static str),
    /// A placement or piece removal was refused ([`crate::place`]).
    #[error("placement refused: {0}")]
    Place(#[from] PlaceRefusal),
}

/// The ordered, step-stamped record of applied commands. Recording is
/// off by default (undo commands carry their snapshots, so a long
/// session's log is large); `--record` turns it on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommandLog {
    /// `(step, command)` in application order.
    pub entries: Vec<(u64, Command)>,
    /// Commands applied through [`World::apply_command`] since the world
    /// began, logged or not: where in the command stream the world is
    /// (saves keep it, so a log's tail can be matched to a save).
    pub position: u64,
    recording: bool,
}

impl CommandLog {
    /// Start appending applied commands.
    pub fn start(&mut self) {
        self.recording = true;
    }

    /// Stop appending (entries are kept).
    pub fn stop(&mut self) {
        self.recording = false;
    }

    /// Whether applied commands are appended.
    pub fn is_recording(&self) -> bool {
        self.recording
    }

    /// Take the entries out, leaving the log empty (still recording if it
    /// was).
    pub fn take(&mut self) -> Vec<(u64, Command)> {
        std::mem::take(&mut self.entries)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl World {
    /// Apply `command` at step `tick`, which must be the world's current
    /// step ([`World::clock`]; schedule future commands with the session).
    /// On success the command is appended to [`World::log`] (while
    /// recording) and the outcome returned; on error nothing changed.
    pub fn apply_command(
        &mut self,
        command: &Command,
        tick: u64,
    ) -> Result<CommandOutcome, CommandError> {
        self.apply_command_planned(command, tick, None)
            .map(|(outcome, _)| outcome)
    }

    /// [`World::apply_command`], for a `Destroy` with a result computed
    /// ahead (on a worker, from a copy of the world): it is used if it
    /// answers this command and its region is unchanged, and recomputed
    /// otherwise, so the outcome is always what the command computes
    /// against the world at `tick`. Returns the destroy report too
    /// (`None` for other kinds).
    pub fn apply_command_planned(
        &mut self,
        command: &Command,
        tick: u64,
        plan: Option<DestroyPlan>,
    ) -> Result<(CommandOutcome, Option<DestroyReport>), CommandError> {
        self.apply_with(command, tick, |w| match &command.kind {
            CommandKind::Destroy(d) => w.apply_destroy(d, plan).map(|(o, r)| (o, Some(r))),
            kind => w.apply_kind(kind).map(|o| (o, None)),
        })
    }

    /// [`World::apply_command`] of a [`CommandKind::CheckLoad`] whose
    /// [`World::plan_load`] the caller computed just before, with nothing
    /// changing the world in between (the authority's history: the plan
    /// it snapshotted is the one applied, not computed twice). Other
    /// kinds apply as usual.
    pub(crate) fn apply_load_planned(
        &mut self,
        command: &Command,
        tick: u64,
        plan: crate::destruct::LoadPlan,
    ) -> Result<CommandOutcome, CommandError> {
        self.apply_with(command, tick, |w| match &command.kind {
            CommandKind::CheckLoad(c) => w.apply_load_plan(c, plan).map(|o| (o, None)),
            kind => w.apply_kind(kind).map(|o| (o, None)),
        })
        .map(|(o, _)| o)
    }

    /// [`World::apply_command`] of a [`CommandKind::CheckFoliage`] whose
    /// [`World::plan_foliage`] the caller computed just before, nothing
    /// changing the world in between (the history, as
    /// [`World::apply_load_planned`]). Other kinds apply as usual.
    pub(crate) fn apply_foliage_planned(
        &mut self,
        command: &Command,
        tick: u64,
        plan: crate::foliage::FoliagePlan,
    ) -> Result<CommandOutcome, CommandError> {
        self.apply_with(command, tick, |w| match &command.kind {
            CommandKind::CheckFoliage(_) => Ok((w.apply_foliage_plan(plan), None)),
            kind => w.apply_kind(kind).map(|o| (o, None)),
        })
        .map(|(o, _)| o)
    }

    /// The bookkeeping around applying `command` with `apply`: due step,
    /// world bounds, the after-command checks, the log and the observer.
    fn apply_with(
        &mut self,
        command: &Command,
        tick: u64,
        apply: impl FnOnce(&mut Self) -> Result<(CommandOutcome, Option<DestroyReport>), CommandError>,
    ) -> Result<(CommandOutcome, Option<DestroyReport>), CommandError> {
        if tick != self.clock.step {
            return Err(CommandError::NotDue {
                tick,
                step: self.clock.step,
            });
        }
        command.kind.check_inside_world()?;
        let previous = match &command.kind {
            CommandKind::Edit(e) => self.observe_region_material(e),
            _ => 0,
        };
        let applied = apply(self);
        self.after_command(&command.kind, applied.is_ok());
        let (outcome, report) = applied?;
        self.log.position += 1;
        if self.log.is_recording() {
            self.log.entries.push((tick, command.clone()));
        }
        self.observe_command(&command.kind, report.as_ref(), previous);
        Ok((outcome, report))
    }

    /// Apply `kind` at the current step **without logging it**: for
    /// commands that are consequences of the log rather than part of it
    /// (the tick simulation's settles and load checks), which a replay regenerates
    /// and would otherwise apply twice.
    pub fn apply_consequence(
        &mut self,
        kind: &CommandKind,
    ) -> Result<CommandOutcome, CommandError> {
        kind.check_inside_world()?;
        match kind {
            CommandKind::Destroy(d) => {
                let applied = self.apply_destroy(d, None);
                self.after_command(kind, applied.is_ok());
                let (outcome, report) = applied?;
                self.observe_command(kind, Some(&report), 0);
                Ok(outcome)
            }
            kind => {
                let previous = match kind {
                    CommandKind::Edit(e) => self.observe_region_material(e),
                    _ => 0,
                };
                let applied = self.apply_kind(kind);
                self.after_command(kind, applied.is_ok());
                let outcome = applied?;
                self.observe_command(kind, None, previous);
                Ok(outcome)
            }
        }
    }

    /// After a command: placement records whose storage bricks it wrote
    /// are checked for remaining pieces ([`crate::place::records`]). A
    /// restore writes its records exactly and a refused command wrote
    /// nothing, so neither checks.
    fn after_command(&mut self, kind: &CommandKind, ok: bool) {
        // The wear's GPU copy follows whatever the command wore or
        // rewrote (`destruct/wear_gpu.rs`).
        self.mirror_wear();
        if ok && !matches!(kind, CommandKind::Restore(_)) {
            self.reserve_named_serials(kind);
            self.check_placements();
        } else {
            self.placements.take_touched();
        }
    }

    /// An applied command takes the whole block of serials it names, made
    /// or not, so the authority's counters after it are the same where it
    /// was reserved and where it is only applied (a replay).
    fn reserve_named_serials(&mut self, kind: &CommandKind) {
        match kind {
            CommandKind::Destroy(d) => {
                if let Some(s) = d.serial {
                    let n = crate::destruct::MAX_DEBRIS_OBJECTS as u64;
                    self.objects.reserve_serials(s + n);
                }
            }
            CommandKind::Cut(c) => self.objects.reserve_serials(c.serial + 1),
            _ => {}
        }
    }

    /// [`World::apply_command`] of a local command at the current step:
    /// what single-player code calls.
    pub fn issue(&mut self, kind: CommandKind) -> Result<CommandOutcome, CommandError> {
        let step = self.clock.step;
        self.apply_command(&Command::local(kind), step)
    }

    /// A fresh object serial, never used in this world (the authority's
    /// counter; a command that carries a serial moves it past that one).
    pub fn allocate_object_serial(&mut self) -> u64 {
        self.objects.allocate_serial()
    }

    fn apply_kind(&mut self, kind: &CommandKind) -> Result<CommandOutcome, CommandError> {
        match kind {
            CommandKind::Edit(e) => {
                if !e.is_valid() {
                    return Err(CommandError::Invalid("edit shape"));
                }
                let edit = e.to_edit();
                if !self.edit_region_loaded(&edit) {
                    return Err(CommandError::Unloaded);
                }
                // Placed voxels get the structure layer's built bit; a
                // fill leaves occupied voxels as they are.
                let range = self.apply_edit_built(&edit, e.write)?;
                Ok(CommandOutcome::Edited(range))
            }
            CommandKind::Cut(c) => self.apply_cut(c),
            CommandKind::Spawn(s) => {
                if self.has_object(s.serial) {
                    return Err(CommandError::SerialInUse(s.serial));
                }
                let packed = s.shape.pack();
                self.add_object_with_serial(&packed, s.state.to_state(), s.serial)?;
                Ok(CommandOutcome::Spawned(s.serial))
            }
            CommandKind::Stamp { serial, pose } => {
                if self.far_objects.contains(*serial) {
                    // Parked: it is outside the level 0 window.
                    return Err(CommandError::Unloaded);
                }
                let id = self
                    .objects
                    .find(*serial)
                    .ok_or(CommandError::NoSuchObject(*serial))?;
                let o = self
                    .objects
                    .get_mut(id)
                    .ok_or(CommandError::NoSuchObject(*serial))?;
                let before = o.state;
                o.state = ObjectState {
                    position: pose.position_m(),
                    rotation: pose.rotation_quat(),
                    velocity: glam::Vec3::ZERO,
                    angular_velocity: glam::Vec3::ZERO,
                    voxel_origin: before.voxel_origin,
                };
                match self.stamp_object(id) {
                    Ok(true) => Ok(CommandOutcome::Stamped),
                    other => {
                        if let Some(o) = self.objects.get_mut(id) {
                            o.state = before;
                        }
                        match other {
                            Err(e) => Err(e.into()),
                            _ => Err(CommandError::Unloaded),
                        }
                    }
                }
            }
            CommandKind::Despawn { serial } => {
                self.delete_object(*serial);
                Ok(CommandOutcome::Despawned)
            }
            CommandKind::Restore(r) => {
                // Damage brought back by undo or redo heals like fresh
                // damage (D4): the simulation's on-place rule sees it.
                self.apply_restore(r)?;
                Ok(CommandOutcome::Restored)
            }
            CommandKind::Destroy(d) => Ok(self.apply_destroy(d, None)?.0),
            CommandKind::Gust(g) => {
                self.apply_gust(g)
                    .map(CommandOutcome::Gust)
                    .ok_or(CommandError::Invalid(
                        "gust: malformed or too many emitters",
                    ))
            }
            CommandKind::Custom(c) => self.apply_custom(c).map(CommandOutcome::Custom),
            CommandKind::SetTime { .. } | CommandKind::SetDayLength { .. } => {
                Ok(CommandOutcome::Time(self.apply_time(kind)))
            }
            CommandKind::SetWeather(c) => self.apply_weather(c),
            CommandKind::SetSea(s) => self.apply_sea(s),
            CommandKind::Deposit(d) => self.apply_deposit(d),
            CommandKind::Settle(s) => self.apply_settle(s),
            CommandKind::Place(p) => self.apply_place(p),
            CommandKind::RemovePiece(r) => self.apply_remove_piece(r),
            CommandKind::CheckLoad(c) => self.apply_check_load(c),
            CommandKind::CheckFoliage(c) => self.apply_check_foliage(c),
            CommandKind::Shed { serial } => self.apply_shed(*serial),
        }
    }

    fn apply_cut(&mut self, c: &CutCommand) -> Result<CommandOutcome, CommandError> {
        if !c.region.is_valid() {
            return Err(CommandError::Invalid("cut region"));
        }
        if self.has_object(c.serial) {
            return Err(CommandError::SerialInUse(c.serial));
        }
        let edit = c.region.to_edit().with_material(0);
        if !self.edit_region_loaded(&edit) {
            return Err(CommandError::Unloaded);
        }
        let Some(id) = self.object_from_region(&edit, c.serial)? else {
            return Ok(CommandOutcome::Cut(None));
        };
        if let Err(e) = self.apply_edit_propagated(&edit) {
            self.remove_object(id);
            return Err(e.into());
        }
        if let Some(o) = self.objects.get_mut(id) {
            o.state.velocity = fixed::velocity(c.velocity);
            o.state.angular_velocity = fixed::velocity(c.angular_velocity);
        }
        Ok(CommandOutcome::Cut(Some(c.serial)))
    }
}
