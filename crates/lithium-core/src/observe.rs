//! What the world did, for observers that must not change it (the sound
//! engine: the cosmetic particles).
//!
//! The [`Observer`] on [`World`] is presentation only: it records, while
//! enabled, every level 0 brick change (the same [`BrickChange`]s the
//! tick simulation's journal sees, but also without a simulation, and
//! never consumed by it), a summary of every applied command, and the
//! hard impacts physics found. Nothing here is saved, recorded, hashed or
//! read by any world rule; an observer drains it once per frame. Each
//! list is capped: past the cap entries are dropped and
//! [`Observer::overflowed`] is set, so a reader that fell behind rebuilds
//! from the world instead.

use glam::{DVec3, IVec3, Vec3};

use crate::command::{CommandKind, FixedEdit};
use crate::destruct::{DestroyCommand, DestroyReport, ToolParams};
use crate::journal::BrickChange;
use crate::world::World;

/// Brick changes kept between drains.
pub const MAX_CHANGES: usize = 1 << 16;
/// Commands kept between drains.
pub const MAX_COMMANDS: usize = 1024;
/// Impacts kept between drains.
pub const MAX_IMPACTS: usize = 256;
/// Water splashes kept between drains.
pub const MAX_SPLASHES: usize = 256;
/// Remnant voxels kept between drains (the particles'); older batches
/// are dropped first.
pub const MAX_REMNANT_VOXELS: usize = 1 << 14;

/// The largest broken-material counts a destroy summary keeps.
pub const BROKEN_KINDS: usize = 4;

/// A summary of an applied command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ObservedKind {
    /// A brush edit (material 0 removes) and the material most of the
    /// region held before it (0: air), for dig and place sounds.
    Edit(FixedEdit, u8),
    /// A break-tool event and what it broke.
    Destroy {
        /// The voxel the force started at.
        origin: IVec3,
        /// Force in Q10 units.
        force: u32,
        /// The tool's parameters (match them against the pack's presets
        /// to name the tool).
        tool: ToolParams,
        /// Voxels broken.
        broken: u32,
        /// The most broken materials, `(material, voxels)`, largest first
        /// (unused entries have 0 voxels).
        by_material: [(u8, u32); BROKEN_KINDS],
    },
    /// An object was cut out of the world.
    Cut,
    /// An object appeared.
    Spawn,
    /// An object was stamped back.
    Stamp,
    /// An object was deleted.
    Despawn,
    /// An undo restore.
    Restore,
    /// A gust at this centre (metres) with this peak speed (m/s).
    Gust(DVec3, f32),
    /// A game's command, by handler id.
    Custom(u16),
    /// The time of day or the day length was set (read the new hour
    /// from `World::clock`).
    Time,
    /// The weather was set (read it from `World::wind`).
    Weather,
    /// The sea was set (read it from `World::sea`).
    Sea,
    /// A pattern was placed: its anchor (metres) and its first material.
    Place(DVec3, u8),
    /// A placed piece was removed, picked at this voxel.
    PieceRemoved(IVec3),
}

/// An applied command as the observer saw it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObservedCommand {
    /// Clock step it applied at.
    pub step: u64,
    /// What it was.
    pub kind: ObservedKind,
}

/// A hard contact physics found this step (presentation only).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Impact {
    /// The moving object's serial.
    pub serial: u64,
    /// Where (world metres, approximately the contact point).
    pub position: glam::DVec3,
    /// Approach speed along the contact normal, m/s.
    pub speed: f32,
    /// The world material struck (0 for another object).
    pub material: u8,
    /// Clock step.
    pub step: u64,
}

/// Water falling into still water hard enough to wake a patch of it (the
/// water simulation records it, presentation only).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Splash {
    /// Where (world metres).
    pub position: glam::DVec3,
    /// Kinetic energy of the water that struck, joules.
    pub energy: f32,
    /// Clock step.
    pub step: u64,
}

/// A reaction's presentation (`docs/systems/heat.md` §6): a puff the
/// particle system shows at a voxel that reacted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Puff {
    /// The reacting voxel's centre, world metres.
    pub position: Vec3,
    /// What rises: [`PUFF_STEAM`].
    pub kind: u8,
    /// Clock step.
    pub step: u64,
}

/// [`Puff::kind`]: steam.
pub const PUFF_STEAM: u8 = 1;

/// Most puffs kept between two particle frames.
const MAX_PUFFS: usize = 4096;

/// Most fallen foliage voxels kept between two particle frames.
pub const MAX_LEAF_VOXELS: usize = 1 << 16;

/// Voxels an applied command removed from the world because nothing held
/// them: the small pieces a destroy event or a burn-out settle cut loose
/// and the foliage left hanging. The world already removed them; the
/// presentation's particle system drops them as falling voxels, and the
/// authority may stamp what lands ([`crate::command::DepositCommand`]).
#[derive(Debug, Clone, PartialEq)]
pub struct RemnantBatch {
    /// The level 0 voxel the event started at (a settle: its first seed).
    pub origin: IVec3,
    /// The event's force, Q10 units (0: a settle, nothing is thrown).
    pub force: u32,
    /// The tool's throw ([`ToolParams::throw`]; 0: dropped at rest).
    pub throw: u16,
    /// Clock step it applied at.
    pub step: u64,
    /// Global level 0 voxels and their materials, ascending `(z, y, x)`.
    pub voxels: Vec<(IVec3, u8)>,
}

/// Most chip batches kept between two particle frames (older ones are
/// dropped first).
pub const MAX_CHIP_BATCHES: usize = 64;

/// What a digging tool broke ([`crate::destruct::BrokenAs::Particles`];
/// `DestroyPlan::chips`): the voxels are gone from the world, and the
/// presentation throws chips and dust of their materials out of the face
/// toward the tool. Nothing lands as voxels.
#[derive(Debug, Clone, PartialEq)]
pub struct ChipBatch {
    /// The level 0 voxel the event started at.
    pub origin: IVec3,
    /// The tool's direction, length about 4096 ([`DestroyCommand::dir`];
    /// zero: no direction).
    pub dir: IVec3,
    /// The event's force, Q10 units.
    pub force: u32,
    /// Clock step it applied at.
    pub step: u64,
    /// A sample of the broken voxels and their materials, global
    /// and ascending `(z, y, x)`.
    pub voxels: Vec<(IVec3, u8)>,
    /// Base material of the voxel the event started at, before it (a tool
    /// striking tree wood shakes leaves loose).
    pub struck: u8,
}

/// What the particle system reads (presentation only): remnants of
/// commands and physics impacts, recorded while
/// [`Observer::enable_particles`] is on, independently of the sound's
/// record.
#[derive(Debug, Clone, Default)]
pub struct ParticleSources {
    /// Remnant batches in application order.
    pub remnants: Vec<RemnantBatch>,
    /// Digging tools' chips in application order.
    pub chips: Vec<ChipBatch>,
    /// Hard contacts physics found (dust where debris strikes).
    pub impacts: Vec<Impact>,
    /// Reactions' puffs (steam), in the order the ticks applied them.
    pub puffs: Vec<Puff>,
    /// Detached foliage that fell this frame (`crate::foliage`): global
    /// level 0 voxels and their materials, already air; the particles
    /// drop leaves from them.
    pub leaves: Vec<(IVec3, u8)>,
}

impl ParticleSources {
    /// Forget everything (keeps the allocations).
    pub fn clear(&mut self) {
        self.remnants.clear();
        self.chips.clear();
        self.impacts.clear();
        self.puffs.clear();
        self.leaves.clear();
    }
}

/// The record (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct Observer {
    enabled: bool,
    changes: Vec<BrickChange>,
    commands: Vec<ObservedCommand>,
    impacts: Vec<Impact>,
    splashes: Vec<Splash>,
    overflowed: bool,
    particles: bool,
    sources: ParticleSources,
    remnant_voxels: usize,
}

impl Observer {
    /// Start recording.
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// Stop recording and forget what was recorded.
    pub fn disable(&mut self) {
        self.enabled = false;
        self.clear();
    }

    /// Whether recording.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Start recording what the particle system reads
    /// ([`Observer::take_particle_sources`]).
    pub fn enable_particles(&mut self) {
        self.particles = true;
    }

    /// Whether the particle sources are recorded.
    pub fn particles_enabled(&self) -> bool {
        self.particles
    }

    /// Whether physics should report its impacts (the sound or the
    /// particles record them).
    pub fn wants_impacts(&self) -> bool {
        self.enabled || self.particles
    }

    /// Move the particle sources into `out` (cleared first; swaps, so
    /// draining every frame allocates nothing).
    pub fn take_particle_sources(&mut self, out: &mut ParticleSources) {
        out.clear();
        std::mem::swap(&mut self.sources, out);
        self.remnant_voxels = 0;
    }

    /// Record the remnants of an applied command (no-op unless the
    /// particles are enabled); past [`MAX_REMNANT_VOXELS`] the oldest
    /// batches are dropped.
    pub fn record_remnants(&mut self, batch: RemnantBatch) {
        if !self.particles || batch.voxels.is_empty() {
            return;
        }
        self.remnant_voxels += batch.voxels.len();
        self.sources.remnants.push(batch);
        while self.remnant_voxels > MAX_REMNANT_VOXELS && self.sources.remnants.len() > 1 {
            let old = self.sources.remnants.remove(0);
            self.remnant_voxels -= old.voxels.len();
        }
    }

    /// Record a digging tool's chips (no-op unless the particles are
    /// enabled; kept without chips when it struck something, which may
    /// shake leaves loose); past [`MAX_CHIP_BATCHES`] the oldest are
    /// dropped.
    pub fn record_chips(&mut self, batch: ChipBatch) {
        if !self.particles || (batch.voxels.is_empty() && batch.struck == 0) {
            return;
        }
        if self.sources.chips.len() == MAX_CHIP_BATCHES {
            self.sources.chips.remove(0);
        }
        self.sources.chips.push(batch);
    }

    /// Record fallen foliage (no-op unless the particles are enabled;
    /// past [`MAX_LEAF_VOXELS`] between frames the newest are dropped).
    pub fn record_leaves(&mut self, leaves: &[(IVec3, u8)]) {
        if !self.particles {
            return;
        }
        let room = MAX_LEAF_VOXELS.saturating_sub(self.sources.leaves.len());
        self.sources
            .leaves
            .extend_from_slice(&leaves[..leaves.len().min(room)]);
    }

    /// Record a reaction's puff (no-op unless the particles are enabled;
    /// past a few thousand between frames the newest are dropped).
    pub fn record_puff(&mut self, puff: Puff) {
        if self.particles && self.sources.puffs.len() < MAX_PUFFS {
            self.sources.puffs.push(puff);
        }
    }

    /// Whether entries were dropped since the last [`Observer::clear`].
    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    /// Brick changes since the last drain, in application order.
    pub fn changes(&self) -> &[BrickChange] {
        &self.changes
    }

    /// Commands since the last drain, in application order.
    pub fn commands(&self) -> &[ObservedCommand] {
        &self.commands
    }

    /// Impacts since the last drain.
    pub fn impacts(&self) -> &[Impact] {
        &self.impacts
    }

    /// Water splashes since the last drain.
    pub fn splashes(&self) -> &[Splash] {
        &self.splashes
    }

    /// Move the splashes into `out` (cleared first; swaps, so draining
    /// every frame allocates nothing).
    pub fn take_splashes(&mut self, out: &mut Vec<Splash>) {
        out.clear();
        std::mem::swap(&mut self.splashes, out);
    }

    /// Record a water splash (the water simulation's impact wakes).
    pub fn record_splash(&mut self, splash: Splash) {
        if !self.enabled {
            return;
        }
        if self.splashes.len() < MAX_SPLASHES {
            self.splashes.push(splash);
        } else {
            self.overflowed = true;
        }
    }

    /// Move everything recorded into the given buffers (cleared first)
    /// and return whether entries were dropped; swapping keeps both
    /// sides' allocations, so draining every frame allocates nothing.
    pub fn take_into(
        &mut self,
        changes: &mut Vec<BrickChange>,
        commands: &mut Vec<ObservedCommand>,
        impacts: &mut Vec<Impact>,
    ) -> bool {
        changes.clear();
        commands.clear();
        impacts.clear();
        std::mem::swap(&mut self.changes, changes);
        std::mem::swap(&mut self.commands, commands);
        std::mem::swap(&mut self.impacts, impacts);
        std::mem::take(&mut self.overflowed)
    }

    /// Forget everything recorded (keeps the allocations).
    pub fn clear(&mut self) {
        self.changes.clear();
        self.commands.clear();
        self.impacts.clear();
        self.splashes.clear();
        self.overflowed = false;
    }

    pub(crate) fn record_change(&mut self, change: BrickChange) {
        if self.changes.len() < MAX_CHANGES {
            self.changes.push(change);
        } else {
            self.overflowed = true;
        }
    }

    /// Record a physics impact (called by the physics step).
    pub(crate) fn record_impact(&mut self, impact: Impact) {
        if self.particles && self.sources.impacts.len() < MAX_IMPACTS {
            self.sources.impacts.push(impact);
        }
        if !self.enabled {
            return;
        }
        if self.impacts.len() < MAX_IMPACTS {
            self.impacts.push(impact);
        } else {
            self.overflowed = true;
        }
    }

    fn record_command(&mut self, step: u64, kind: ObservedKind) {
        if self.commands.len() < MAX_COMMANDS {
            self.commands.push(ObservedCommand { step, kind });
        } else {
            self.overflowed = true;
        }
    }
}

/// The summary of `kind` (a destroy's comes with its report).
fn summarise(kind: &CommandKind) -> Option<ObservedKind> {
    Some(match kind {
        CommandKind::Edit(e) => ObservedKind::Edit(*e, 0),
        CommandKind::Cut(_) => ObservedKind::Cut,
        CommandKind::Spawn(_) => ObservedKind::Spawn,
        CommandKind::Stamp { .. } => ObservedKind::Stamp,
        CommandKind::Despawn { .. } => ObservedKind::Despawn,
        CommandKind::Restore(_) => ObservedKind::Restore,
        CommandKind::Gust(g) => {
            ObservedKind::Gust(g.centre.as_dvec3() / 4096.0, g.strength as f32 / 4096.0)
        }
        CommandKind::Custom(c) => ObservedKind::Custom(c.kind),
        CommandKind::SetTime { .. } | CommandKind::SetDayLength { .. } => ObservedKind::Time,
        CommandKind::SetWeather(_) => ObservedKind::Weather,
        CommandKind::SetSea(_) => ObservedKind::Sea,
        CommandKind::Place(p) => ObservedKind::Place(p.anchor.as_dvec3() / 4096.0, p.materials[0]),
        CommandKind::RemovePiece(r) => ObservedKind::PieceRemoved(r.voxel),
        // Destroys are summarised with their report; deposits,
        // settles, load checks and sheds reach the presentation as
        // particles and objects, not commands.
        CommandKind::Destroy(_)
        | CommandKind::Deposit(_)
        | CommandKind::Settle(_)
        | CommandKind::CheckLoad(_)
        | CommandKind::CheckFoliage(_)
        | CommandKind::Shed { .. } => {
            return None;
        }
    })
}

fn destroy_summary(d: &DestroyCommand, broken: u32, by: &[u32; 256]) -> ObservedKind {
    let mut by_material = [(0u8, 0u32); BROKEN_KINDS];
    for (m, &n) in by.iter().enumerate() {
        if n == 0 {
            continue;
        }
        // Insert keeping the largest first (ties: lower id first).
        if let Some(at) = by_material.iter().position(|&(_, c)| n > c) {
            by_material.copy_within(at..BROKEN_KINDS - 1, at + 1);
            by_material[at] = (m as u8, n);
        }
    }
    ObservedKind::Destroy {
        origin: d.origin,
        force: d.force,
        tool: d.tool,
        broken,
        by_material,
    }
}

impl World {
    /// The material most of `edit`'s region holds (a 3x3x3 sample of its
    /// bounds inside the shape; ties to the lower id; 0 when all air).
    /// Read before an edit applies, for the observer.
    pub(crate) fn observe_region_material(&self, edit: &FixedEdit) -> u8 {
        if !self.observe.is_enabled() {
            return 0;
        }
        let e = edit.to_edit().local();
        let (lo, hi) = e.bounds_rel();
        let mut counts = [0u8; 256];
        for k in 0..27 {
            let f = Vec3::new((k % 3) as f32, ((k / 3) % 3) as f32, (k / 9) as f32) * 0.25 + 0.25;
            let p = lo + (hi - lo) * f;
            let v = (p * crate::consts::VOXELS_PER_METER as f32)
                .floor()
                .as_ivec3()
                + e.anchor;
            if e.contains_voxel(v) {
                let m = self.get_voxel(0, v);
                counts[m as usize] = counts[m as usize].saturating_add(1);
            }
        }
        let mut best = (0u8, 0u8);
        for (m, &n) in counts.iter().enumerate().skip(1) {
            if n > best.1 {
                best = (m as u8, n);
            }
        }
        best.0
    }

    /// Note an applied command for the observer (no-op while disabled);
    /// `previous` is [`World::observe_region_material`] of an edit.
    pub(crate) fn observe_command(
        &mut self,
        kind: &CommandKind,
        report: Option<&DestroyReport>,
        previous: u8,
    ) {
        if !self.observe.is_enabled() {
            return;
        }
        let step = self.clock.step;
        let summary = match (kind, report) {
            (CommandKind::Edit(e), _) => Some(ObservedKind::Edit(*e, previous)),
            (CommandKind::Destroy(d), Some(r)) => {
                Some(destroy_summary(d, r.broken, &r.broken_by_material))
            }
            (k, _) => summarise(k),
        };
        if let Some(s) = summary {
            self.observe.record_command(step, s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destroy_summary_keeps_the_largest_materials() {
        let mut by = [0u32; 256];
        for (m, n) in [(1u8, 5u32), (2, 50), (3, 7), (4, 1), (5, 50), (9, 3)] {
            by[m as usize] = n;
        }
        let d = DestroyCommand {
            origin: IVec3::ZERO,
            force: 1024,
            dir: IVec3::ZERO,
            tool: ToolParams::ROUND,
            seed: 0,
            serial: None,
        };
        let ObservedKind::Destroy { by_material, .. } = destroy_summary(&d, 116, &by) else {
            panic!("not a destroy summary");
        };
        assert_eq!(by_material, [(2, 50), (5, 50), (3, 7), (1, 5)]);
    }
}
