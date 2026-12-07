//! Game-defined commands: a world change the engine does not know, still
//! applied through the one command path, so it is logged, recorded,
//! replayed and sent to peers like every built-in kind.
//!
//! A game registers a [`CommandHandler`] in [`crate::World::commands`]
//! before the first step; the registry hands out a [`CustomCommand::kind`]
//! id. A command carries that id and an integer payload the handler
//! encodes and decodes ([`Payload`], [`PayloadReader`]). Ids are local to
//! a run; recordings store the registry's `(id, name)` table and replays
//! map ids by name, like saves map material and rule ids.

use std::sync::Arc;

use thiserror::Error;

use super::CommandError;
use crate::world::World;

/// A game's world change (see the module docs).
///
/// `apply` must be deterministic in the world and the payload (no wall
/// clock, no thread-local state, randomness only as a hash of the payload
/// and coordinates), must change the world only through the world's own
/// operations (edits, `World::apply_edit_propagated`, object calls), and
/// must refuse whole: when it returns an error, nothing may have changed
/// (check that the region is loaded first, `World::edit_region_loaded`).
pub trait CommandHandler: Send + Sync {
    /// Stable name, written to recordings (choose a prefix of your game's).
    fn name(&self) -> &str;

    /// Apply the command with `payload` to `world` at its current step.
    /// The returned value is the handler's own outcome
    /// ([`super::CommandOutcome::Custom`]).
    fn apply(&self, world: &mut World, payload: &[u8]) -> Result<u64, CommandError>;
}

/// [`super::CommandKind::Custom`]: a registered handler and its payload.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CustomCommand {
    /// The handler's id in [`CommandRegistry`].
    pub kind: u16,
    /// The handler's integer-encoded arguments.
    pub payload: Vec<u8>,
}

/// Why a handler could not be registered.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CommandRegistryError {
    /// Another handler has this name.
    #[error("command {0:?} is already registered")]
    Duplicate(String),
    /// Registration is closed (the world ran its first step).
    #[error("command {0:?}: the command registry is closed (register before the first step)")]
    Closed(String),
    /// 65536 handlers.
    #[error("the command registry is full")]
    Full,
}

/// The handlers of a world's custom commands, in registration order (the
/// index is the id).
#[derive(Clone, Default)]
pub struct CommandRegistry {
    handlers: Vec<Arc<dyn CommandHandler>>,
    closed: bool,
}

impl std::fmt::Debug for CommandRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandRegistry")
            .field("table", &self.table())
            .field("closed", &self.closed)
            .finish()
    }
}

impl CommandRegistry {
    /// Add `handler`; returns its id.
    pub fn register(
        &mut self,
        handler: impl CommandHandler + 'static,
    ) -> Result<u16, CommandRegistryError> {
        self.register_arc(Arc::new(handler))
    }

    /// Add a shared handler; returns its id.
    pub fn register_arc(
        &mut self,
        handler: Arc<dyn CommandHandler>,
    ) -> Result<u16, CommandRegistryError> {
        let name = handler.name().to_owned();
        if self.closed {
            return Err(CommandRegistryError::Closed(name));
        }
        if self.id_of(&name).is_some() {
            return Err(CommandRegistryError::Duplicate(name));
        }
        let id = u16::try_from(self.handlers.len()).map_err(|_| CommandRegistryError::Full)?;
        self.handlers.push(handler);
        Ok(id)
    }

    /// The handler with id `kind`.
    pub fn get(&self, kind: u16) -> Option<&Arc<dyn CommandHandler>> {
        self.handlers.get(kind as usize)
    }

    /// The id of the handler called `name`.
    pub fn id_of(&self, name: &str) -> Option<u16> {
        self.handlers
            .iter()
            .position(|h| h.name() == name)
            .map(|i| i as u16)
    }

    /// The command that runs handler `name` with `payload`, if registered.
    pub fn command(&self, name: &str, payload: Vec<u8>) -> Option<super::CommandKind> {
        let kind = self.id_of(name)?;
        Some(super::CommandKind::Custom(CustomCommand { kind, payload }))
    }

    /// `(id, name)` of every handler (what recordings store).
    pub fn table(&self) -> Vec<(u16, String)> {
        self.handlers
            .iter()
            .enumerate()
            .map(|(i, h)| (i as u16, h.name().to_owned()))
            .collect()
    }

    /// A stable hash of the table (saves record it).
    pub fn version(&self) -> u32 {
        let mut h = crate::hash::StableHasher::new();
        for (id, name) in self.table() {
            h.write_u32(id as u32);
            h.write_bytes(name.as_bytes());
        }
        let v = h.finish();
        (v ^ (v >> 32)) as u32
    }

    /// Number of handlers.
    pub fn len(&self) -> usize {
        self.handlers.len()
    }

    /// Whether no handler is registered.
    pub fn is_empty(&self) -> bool {
        self.handlers.is_empty()
    }

    /// Refuse further registration.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Whether [`CommandRegistry::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Map `commands`' custom kinds from a recording's `table` to this
    /// registry's ids, by name. Fails with the first name this registry
    /// lacks.
    pub fn map_recorded(
        &self,
        table: &[(u16, String)],
        commands: &mut [(u64, super::Command)],
    ) -> Result<(), String> {
        let mut map = std::collections::BTreeMap::new();
        for (id, name) in table {
            let cur = self.id_of(name).ok_or_else(|| name.clone())?;
            map.insert(*id, cur);
        }
        for (_, c) in commands {
            if let super::CommandKind::Custom(cc) = &mut c.kind {
                cc.kind = *map
                    .get(&cc.kind)
                    .ok_or_else(|| format!("custom command id {}", cc.kind))?;
            }
        }
        Ok(())
    }
}

impl World {
    /// Apply a custom command (the arm of `World::apply_command`).
    pub(crate) fn apply_custom(&mut self, c: &CustomCommand) -> Result<u64, CommandError> {
        let handler = self
            .commands
            .get(c.kind)
            .cloned()
            .ok_or(CommandError::Invalid("unregistered custom command"))?;
        handler.apply(self, &c.payload)
    }
}

/// Little-endian payload builder for [`CustomCommand::payload`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Payload(pub Vec<u8>);

impl Payload {
    /// An empty payload.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a byte.
    pub fn u8(mut self, v: u8) -> Self {
        self.0.push(v);
        self
    }

    /// Append a `u32`.
    pub fn u32(mut self, v: u32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Append an `i32`.
    pub fn i32(mut self, v: i32) -> Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// Append a voxel coordinate (three `i32`).
    pub fn ivec3(self, v: glam::IVec3) -> Self {
        self.i32(v.x).i32(v.y).i32(v.z)
    }

    /// The bytes.
    pub fn finish(self) -> Vec<u8> {
        self.0
    }
}

/// Reads what a [`Payload`] wrote; every read fails with
/// [`CommandError::Invalid`] past the end.
#[derive(Debug, Clone)]
pub struct PayloadReader<'a> {
    bytes: &'a [u8],
}

impl<'a> PayloadReader<'a> {
    /// Read `bytes` from the start.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N], CommandError> {
        if self.bytes.len() < N {
            return Err(CommandError::Invalid("custom command payload too short"));
        }
        let (a, rest) = self.bytes.split_at(N);
        self.bytes = rest;
        let mut out = [0; N];
        out.copy_from_slice(a);
        Ok(out)
    }

    /// A byte.
    pub fn u8(&mut self) -> Result<u8, CommandError> {
        Ok(self.take::<1>()?[0])
    }

    /// A `u32`.
    pub fn u32(&mut self) -> Result<u32, CommandError> {
        self.take().map(u32::from_le_bytes)
    }

    /// An `i32`.
    pub fn i32(&mut self) -> Result<i32, CommandError> {
        self.take().map(i32::from_le_bytes)
    }

    /// A voxel coordinate.
    pub fn ivec3(&mut self) -> Result<glam::IVec3, CommandError> {
        Ok(glam::IVec3::new(self.i32()?, self.i32()?, self.i32()?))
    }

    /// Whether everything was read.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}
