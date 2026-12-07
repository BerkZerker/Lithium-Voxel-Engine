//! The 256-entry material registry: GPU palette entries and destruction
//! physics (§4.6).

use bytemuck::Zeroable;
use thiserror::Error;

use crate::destruct::material::MaterialPhysics;

mod look;
pub use look::*;

/// Air. Never rendered; slot 0 is reserved.
pub const AIR: u8 = 0;

/// The palette is full, a name is already taken, or a material a
/// registration needs is missing.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum PaletteError {
    /// All 255 non-air slots are used.
    #[error("material palette is full")]
    Full,
    /// A material with this name already exists.
    #[error("material {0:?} is already registered")]
    Duplicate(String),
    /// A material a registration relies on is not registered.
    #[error("material {0:?} is not registered")]
    Missing(String),
    /// Registration is closed: the world ran its first step
    /// ([`crate::World::close_registration`]).
    #[error("material {0:?}: the material registry is closed (register before the first step)")]
    Closed(String),
}

/// The material registry: 256 materials indexed by voxel value, each with
/// its GPU palette entry ([`GpuMaterial`], uploaded) and its destruction
/// physics ([`MaterialPhysics`], CPU only). Names are the identity:
/// ids follow the order of registration (a content pack's
/// `materials.toml` order), and engine code looks materials up by name
/// ([`MaterialRegistry::id_of`]); generators, mods and games add more with
/// [`MaterialRegistry::register`].
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialRegistry {
    entries: Vec<GpuMaterial>,
    /// `entries[i].extinction()`, kept with the entries (the CPU tracer
    /// reads it per translucent crossing).
    extinction: Vec<[f32; 3]>,
    /// How each entry was authored, when it was authored in sRGB (data
    /// files), so it is written back the same way.
    looks: Vec<Option<Look>>,
    names: Vec<Option<String>>,
    physics: Vec<MaterialPhysics>,
    next: usize,
    /// Materials that set their own `transmission` (256-bit set, as
    /// [`MaterialRegistry::translucent_set`]): a pack's tree foliage value
    /// leaves them as they are ([`MaterialRegistry::own_transmission`]).
    own_transmission: [u64; 4],
    /// Some material is a fixture ([`MaterialPhysics::attached`]).
    fixtures: bool,
    /// No more registration (the world started stepping).
    closed: bool,
}

/// The neutral table: only air ([`MaterialRegistry::empty`]); a content
/// pack's `materials.toml` supplies the rest.
impl Default for MaterialRegistry {
    fn default() -> Self {
        Self::empty()
    }
}

impl MaterialRegistry {
    /// A registry with only air registered.
    pub fn empty() -> Self {
        let mut names = vec![None; 256];
        names[0] = Some("air".to_owned());
        Self {
            entries: vec![GpuMaterial::zeroed(); 256],
            extinction: vec![[0.0; 3]; 256],
            looks: vec![None; 256],
            names,
            physics: vec![MaterialPhysics::AIR; 256],
            next: 1,
            own_transmission: [0; 4],
            fixtures: false,
            closed: false,
        }
    }

    /// Refuse further registration (called by
    /// [`crate::World::close_registration`] before the first step, so every
    /// participant simulates the same table).
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Whether [`MaterialRegistry::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// A version of the table: a stable hash of every registered `(id,
    /// name)`, written to saves (saves map materials by name; the version
    /// tells a reader at a glance whether the tables differ).
    pub fn version(&self) -> u32 {
        let mut h = crate::hash::StableHasher::new();
        for (id, name) in self.names.iter().enumerate() {
            if let Some(n) = name {
                h.write_u32(id as u32);
                h.write_bytes(n.as_bytes());
            }
        }
        let v = h.finish();
        (v ^ (v >> 32)) as u32
    }

    /// Add a material with its look and its physics and return its id.
    /// A `transmission` above 0 is the material's own; at 0 an opaque
    /// tree leaf (`FLAG_FOLIAGE` and `FLAG_TREE`) takes the pack's
    /// `look.toml` `[foliage] tree_transmission` in the renderer, since
    /// code cannot say "0 of its own" ([`MaterialRegistry::own_transmission`]).
    pub fn register(
        &mut self,
        name: &str,
        material: GpuMaterial,
        physics: MaterialPhysics,
    ) -> Result<u8, PaletteError> {
        if self.closed {
            return Err(PaletteError::Closed(name.to_owned()));
        }
        let id = self.claim(name, material)?;
        self.physics[id as usize] = physics;
        self.fixtures |= physics.attached;
        Ok(id)
    }

    /// Take the next free id for `name`.
    fn claim(&mut self, name: &str, material: GpuMaterial) -> Result<u8, PaletteError> {
        if self.id_of(name).is_some() {
            return Err(PaletteError::Duplicate(name.to_owned()));
        }
        while self.next < 256 && self.names[self.next].is_some() {
            self.next += 1;
        }
        if self.next >= 256 {
            return Err(PaletteError::Full);
        }
        let id = self.next;
        self.set_entry(id, material);
        if material.transmission > 0.0 {
            self.mark_own_transmission(id);
        }
        self.names[id] = Some(name.to_owned());
        self.next += 1;
        Ok(id as u8)
    }

    /// Write palette entry `id` (and its cached extinction).
    fn set_entry(&mut self, id: usize, material: GpuMaterial) {
        self.entries[id] = material;
        self.extinction[id] = material.extinction();
    }

    /// Whether material `id` is translucent ([`FLAG_TRANSLUCENT`]).
    #[inline]
    pub fn is_translucent(&self, id: u8) -> bool {
        self.entries[id as usize].is_translucent()
    }

    /// Extinction per metre of light crossing material `id`
    /// ([`GpuMaterial::extinction`]; zero for opaque materials).
    #[inline]
    pub fn extinction(&self, id: u8) -> [f32; 3] {
        self.extinction[id as usize]
    }

    /// Whether material `id` flows ([`MaterialPhysics::flows`]): not solid
    /// to physics, moved by the water simulation.
    #[inline]
    pub fn flows(&self, id: u8) -> bool {
        self.physics[id as usize].flows
    }

    /// Whether material `id` is ground cover a placement builds over
    /// ([`MaterialPhysics::replaceable`]).
    #[inline]
    pub fn replaceable(&self, id: u8) -> bool {
        self.physics[id as usize].replaceable
    }

    /// Whether material `id` is a fixture ([`MaterialPhysics::attached`]).
    pub fn attached(&self, id: u8) -> bool {
        self.physics[id as usize].attached
    }

    /// Whether any registered material is a fixture (a pack without
    /// torches never checks for popped fixtures).
    pub fn has_attached(&self) -> bool {
        self.fixtures
    }

    /// Whether material `id` can hold a fixture: solid, not ground cover
    /// ([`MaterialRegistry::replaceable`]) and not a fixture itself.
    pub fn holds_fixture(&self, id: u8) -> bool {
        let p = &self.physics[id as usize];
        id != AIR && !p.flows && !p.replaceable && !p.attached
    }

    /// Whether material `id` is solid to physics: not air and not flowing.
    #[inline]
    pub fn solid(&self, id: u8) -> bool {
        id != AIR && !self.physics[id as usize].flows
    }

    /// The entry for material `id`.
    pub fn get(&self, id: u8) -> &GpuMaterial {
        &self.entries[id as usize]
    }

    /// How material `id` was authored in sRGB, if it was (`None` for
    /// entries registered as a linear [`GpuMaterial`]).
    pub fn look(&self, id: u8) -> Option<&Look> {
        self.looks[id as usize].as_ref()
    }

    /// Add a material authored as a [`Look`] (kept, so data files write
    /// it back in sRGB). Like [`MaterialRegistry::register`].
    pub fn register_look(
        &mut self,
        name: &str,
        look: Look,
        physics: MaterialPhysics,
    ) -> Result<u8, PaletteError> {
        let id = self.register(name, look.gpu(), physics)?;
        self.looks[id as usize] = Some(look);
        Ok(id)
    }

    /// The physics of material `id`.
    pub fn physics(&self, id: u8) -> &MaterialPhysics {
        &self.physics[id as usize]
    }

    /// Set material `id`'s toughness (at least 1): a game tuning how many
    /// hits its materials take at run time, as `materials.toml`
    /// `toughness` does at load.
    pub fn set_toughness(&mut self, id: u8, toughness: u8) {
        self.physics[id as usize].toughness = toughness.max(1);
    }

    /// The name of material `id`, if registered.
    pub fn name(&self, id: u8) -> Option<&str> {
        self.names[id as usize].as_deref()
    }

    /// Look a material up by name.
    pub fn id_of(&self, name: &str) -> Option<u8> {
        self.names
            .iter()
            .position(|n| n.as_deref() == Some(name))
            .map(|i| i as u8)
    }

    /// The first registered material that is solid to physics
    /// ([`MaterialRegistry::solid`]): the neutral choice where the engine
    /// needs "some solid" without naming a material (the water's stand-in
    /// for unloaded chunks, a tool's starting material). `None` when the
    /// table has no solid.
    pub fn first_solid(&self) -> Option<u8> {
        (1..=255u8).find(|&id| self.names[id as usize].is_some() && self.solid(id))
    }

    /// The first material that flows ([`MaterialPhysics::flows`]): the
    /// liquid the water simulation moves. `None` when nothing flows.
    pub fn first_liquid(&self) -> Option<u8> {
        (1..=255u8).find(|&id| self.flows(id))
    }

    /// All 256 entries, for upload.
    pub fn as_slice(&self) -> &[GpuMaterial] {
        &self.entries
    }

    /// Whether material `id` sets its own transmission (a `transmission`
    /// in `materials.toml`, 0 too, or a [`GpuMaterial`] registered with
    /// one above 0): a pack's `look.toml` `[foliage] tree_transmission`
    /// is for the others.
    pub fn own_transmission(&self, id: u8) -> bool {
        self.own_transmission[id as usize >> 6] & (1 << (id & 63)) != 0
    }

    fn mark_own_transmission(&mut self, id: usize) {
        self.own_transmission[id >> 6] |= 1 << (id & 63);
    }

    /// The translucent materials ([`FLAG_TRANSLUCENT`]) as a 256-bit set
    /// (bit `m` of word `m >> 6`).
    pub fn translucent_set(&self) -> [u64; 4] {
        let mut s = [0u64; 4];
        for (m, e) in self.entries.iter().enumerate() {
            if e.is_translucent() {
                s[m >> 6] |= 1 << (m & 63);
            }
        }
        s
    }
}

pub mod data;

#[cfg(test)]
mod tests;
