//! Force-based destruction (ARCHITECTURE §4.9;
//! `docs/systems/destruction.md` and `destruction-math.md`).
//!
//! A tool pushes a force into the world at a voxel; the force spreads
//! through solid voxels (and water), drained by each material; voxels
//! break, crack, or are left alone. The model is a max-path force fill
//! generalised to 3D micro-voxels:
//!
//! - [`material`]: the per-material physics table (with
//!   [`crate::MaterialRegistry`]).
//! - [`tool`]: tool presets ([`ToolRegistry`]) and the integer
//!   [`ToolParams`] a command carries.
//! - [`DestroyCommand`]: one event, integer and self-describing, applied
//!   through the command path (`CommandKind::Destroy`).
//! - [`DestroyJob`]: the event plus a copy of the bricks it reads
//!   ([`Region`]); [`DestroyJob::run`] is a pure function of it
//!   (any thread), giving a [`DestroyPlan`]: the brick writes, the
//!   worn voxels and a [`DestroyReport`].
//! - The fill itself (engine internals, private modules): `fill` (exact,
//!   bucket queue) behind `coarse` (a lower bound that clears whole
//!   bricks for large events).
//! - `wear`: what the voxels took without breaking, fading a stage at a
//!   time (`World::wear`).
//! - After the fill (`post`): `connect` finds the pieces cut loose,
//!   [`debris`] classifies them and cuts brittle chunks from the broken
//!   volume into [`DebrisPiece`]s, `granular` drops and relaxes loose
//!   material.
//!
//! Flow: `World::destroy_job` copies the region (main thread, cheap);
//! the job runs here or on a worker; the result applies at a step through
//! `World::apply_command_planned` (or `EditHistory::destroy`, which also
//! records undo), which first checks that the region is unchanged and
//! otherwise recomputes, so the applied result is always what the command
//! computes against the world at its apply step and a replay of the log
//! is exact on any thread count.

use glam::IVec3;

use crate::brick::Brick;
use crate::command::CommandError;
use crate::world::World;

mod coarse;
mod connect;
mod crown;
pub mod debris;
pub mod fell;
mod fill;
pub mod fixed;
pub mod fracture;
pub(crate) mod grain;
mod granular;
pub(crate) mod load;
pub mod mask;
pub mod material;
mod post;
mod prepare;
pub mod props;
mod queue;
mod region;
pub mod settle;
mod split;
mod tables;
pub mod tool;
pub mod tools_file;

mod aim;
mod apply;
mod wear;
mod wear_gpu;
mod work;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_brute;
#[cfg(test)]
#[cfg(test)]
mod tests_debris;
#[cfg(test)]
mod tests_dig;
#[cfg(test)]
mod tests_grain;
#[cfg(test)]
mod tests_many;
#[cfg(test)]
mod tests_pieces;
#[cfg(test)]
mod tests_seams;
#[cfg(test)]
mod tests_settle;
#[cfg(test)]
mod tests_structure;
#[cfg(test)]
mod tests_wear;
#[cfg(test)]
mod tests_world;

pub use coarse::{COARSE_MIN_REACH_M, CoarseScratch};
pub use connect::MAX_COMPONENT_VOXELS;
pub use crown::{CROWN_REACH, MAX_CROWN_VISITS, crown_reach};
pub use debris::{DebrisKind, DebrisPiece, MAX_DEBRIS_OBJECTS, ORPHAN_VOXELS};
pub use fill::{FillScratch, MAX_FINE_POPS, Outcome};
pub use fixed::{MAX_FORCE, MAX_FORCE_Q10, Q10};
pub use granular::MAX_SETTLE_MOVES;
pub use load::{
    LoadCheck, LoadPlan, MAX_LOAD_BRICKS, MAX_LOAD_CHECK_BRICKS, MAX_LOAD_PIECES, SIM_CHECK_BRICKS,
};
pub use material::{DebrisMode, Grain, MaterialPhysics, ToolClass};
pub use post::{MAX_PLAN_CHIPS, MAX_PLAN_REMNANTS, PostScratch};
pub use prepare::PreparedObject;
pub use props::PostTables;
pub use region::Region;
pub use settle::{MAX_SETTLE_SEEDS, SettleCommand};
pub use tables::FillTables;
pub use tool::{BrokenAs, TOOL_ONE, ToolParams, ToolPreset, ToolRegistry, quantise_dir};
pub use tools_file::{
    MIN_SWING_S, ToolFileError, carry_from_toml, tools_from_toml, torch_from_toml,
};
pub use wear::{WEAR_STAGES, WearEntry, WearLayer, WearStats, fade_due, faded, wear_stage};
pub use wear_gpu::{WEAR_LAYER, WEAR_SPECKLE, wear_share, wear_value};

/// Largest reach of any event in metres (`R = min(1.5 F, 8 m)`).
pub const MAX_REACH_M: f32 = 8.0;
/// Voxels beyond the reach the region copies: a pushed voxel just past
/// the reach, its 26 neighbours (confinement), rounded out.
const REGION_MARGIN_VOX: i32 = 3;
/// The connectivity search box reaches this far past the reach (4 m,
/// `destruction-math.md` §10): a floating piece spans less than an object
/// grid, so any piece touching the removed voxels lies inside it.
pub const SEARCH_MARGIN_VOX: i32 = 64;

/// Force events the world keeps for the water simulation at most
/// ([`crate::World::take_blasts`]); older ones are dropped.
pub const MAX_PENDING_BLASTS: usize = 64;

/// A force event as the water simulation sees it (water.md "Objects, players,
/// blasts and water"): it wakes the still water in the blast's reach and pushes the
/// water outward. Integer, from the command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Blast {
    /// The level 0 voxel the force started at.
    pub origin: IVec3,
    /// Force, Q10 force units ([`DestroyCommand::force`]).
    pub force: u32,
    /// The clock step it applied at.
    pub step: u64,
}

/// One destruction event (`CommandKind::Destroy`): integer, so every
/// machine computes the same voxels from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DestroyCommand {
    /// The level 0 voxel the force starts at (the picked voxel).
    pub origin: IVec3,
    /// Force in Q10 force units (1024 = one unit, which drains a metre of
    /// dirt), at most [`MAX_FORCE_Q10`].
    pub force: u32,
    /// Tool direction, a vector of length about 4096 (zero: no bias).
    pub dir: IVec3,
    /// The tool's integer parameters.
    pub tool: ToolParams,
    /// Seed of the break noise (the authority picks it).
    pub seed: u32,
    /// Serial of the first debris object; the event's `i`-th piece gets
    /// `serial + i`. The authority reserves [`MAX_DEBRIS_OBJECTS`]
    /// serials ([`World::allocate_object_serials`]). `None`: the event
    /// makes no objects (pieces that would become objects are deleted).
    pub serial: Option<u64>,
}

impl DestroyCommand {
    /// Whether the fields are in range.
    pub fn is_valid(&self) -> bool {
        self.force <= MAX_FORCE_Q10
            && self.tool.is_valid()
            && self.dir.abs().cmple(IVec3::splat(1 << 16)).all()
    }

    /// The force in force units.
    pub fn force_units(&self) -> f32 {
        self.force as f32 / Q10 as f32
    }

    /// Reach `R = min(1.5 F, 8 m)` in metres: force fades linearly with
    /// straight-line distance to zero there.
    pub fn reach_m(&self) -> f32 {
        (self.force as u64 * 6).min(8 * 16 * 256) as f32 / (16.0 * 256.0)
    }

    /// Whether the coarse pass runs (reach over
    /// [`COARSE_MIN_REACH_M`], a force tool: a hits tool breaks no whole
    /// brick at once).
    pub fn uses_coarse(&self) -> bool {
        self.reach_m() > COARSE_MIN_REACH_M && !self.tool.hits()
    }

    /// The same command naming its debris objects from `serial` on.
    pub fn with_serial(mut self, serial: u64) -> Self {
        self.serial = Some(serial);
        self
    }

    /// The level 0 bricks the connectivity search reads (global brick
    /// coordinates, inclusive): the reach plus [`SEARCH_MARGIN_VOX`]
    /// around the origin, and the fill's [`DestroyCommand::brick_box`].
    /// Bricks outside the fill's box may be unloaded (they anchor).
    pub fn search_box(&self) -> (IVec3, IVec3) {
        let r = (self.force as i32 * 6).min(8 * 16 * 256).div_euclid(256) + 1 + SEARCH_MARGIN_VOX;
        let (flo, fhi) = self.brick_box();
        (
            ((self.origin - r) >> 3i32).min(flo),
            ((self.origin + r) >> 3i32).max(fhi),
        )
    }

    /// The level 0 bricks the fill reads (global brick coordinates,
    /// inclusive): the reach plus a margin, plus one brick for grain
    /// inference. They must be loaded.
    pub fn brick_box(&self) -> (IVec3, IVec3) {
        let r = (self.force as i32 * 6).min(8 * 16 * 256).div_euclid(256) + 1 + REGION_MARGIN_VOX;
        let lo = ((self.origin - r) >> 3i32) - 1;
        let hi = ((self.origin + r) >> 3i32) + 1;
        (lo, hi)
    }
}

/// A destroy command with the copy of the world it reads: everything the
/// fill needs, owned, so it can run on any thread.
#[derive(Debug, Clone)]
pub struct DestroyJob {
    /// The command.
    pub command: DestroyCommand,
    /// The bricks it reads.
    pub region: Region<'static>,
    tables: FillTables,
    post: PostTables,
}

/// Reusable memory for running jobs (one per thread that runs them).
#[derive(Debug, Default)]
pub struct DestroyScratch {
    /// The fine fill's pages and queue.
    pub fill: FillScratch,
    /// The coarse pass's arrays.
    pub coarse: CoarseScratch,
    /// The steps after the fill.
    pub post: PostScratch,
}

/// What an event did, for overlays, sounds, particles and drops.
#[derive(Debug, Clone, PartialEq)]
pub struct DestroyReport {
    /// Voxels broken (became air).
    pub broken: u32,
    /// Voxels worn (not broken).
    pub damaged: u32,
    /// Uniform bricks the coarse pass cleared whole.
    pub interior_bricks: u32,
    /// Voxels the fine fill popped.
    pub pops: u32,
    /// The fine fill stopped at [`MAX_FINE_POPS`] (the result is still
    /// deterministic, but smaller than the exact answer).
    pub capped: bool,
    /// The coarse pass ran.
    pub coarse: bool,
    /// Broken voxels per material id (before breaking).
    pub broken_by_material: Box<[u32; 256]>,
    /// Wall-clock time of the fill and plan, ms (presentation only).
    pub compute_ms: f32,
    /// Of which everything after the fill: connectivity, debris, the
    /// settle and the brick writes, ms (presentation
    /// only).
    pub plan_ms: f32,
    /// Floating components the event cut loose.
    pub floating: u32,
    /// Debris objects in the plan.
    pub objects: u32,
    /// Of which brittle chunks of the broken volume.
    pub chunks: u32,
    /// Voxels of cut-loose pieces deleted (small, foliage, over budget).
    pub deleted: u32,
    /// Voxels re-deposited by the granular settle.
    pub deposited: u32,
    /// Relax moves of the granular settle.
    pub settle_moves: u32,
    /// Leaves that joined a felled tree's object (its crown,
    /// `destruct::crown`).
    pub crown_leaves: u32,
}

/// Level 0 bricks to write: global brick coordinate and new value, in
/// ascending (z, y, x) order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrickWrites {
    /// The bricks.
    pub bricks: Vec<(IVec3, Brick)>,
}

impl BrickWrites {
    /// Number of bricks.
    pub fn len(&self) -> usize {
        self.bricks.len()
    }

    /// True when nothing is written.
    pub fn is_empty(&self) -> bool {
        self.bricks.is_empty()
    }

    /// The global brick coordinates, in order.
    pub fn keys(&self) -> impl Iterator<Item = IVec3> + '_ {
        self.bricks.iter().map(|(gb, _)| *gb)
    }
}

/// The result of a destroy job: what applying the command writes.
#[derive(Debug, Clone)]
pub struct DestroyPlan {
    /// The command it answers.
    pub command: DestroyCommand,
    /// The copy it was computed from (checked against the world before
    /// applying).
    pub region: Region<'static>,
    /// New values of the level 0 bricks that change.
    pub writes: BrickWrites,
    /// The voxels the event wore (global, in brick order), their material
    /// and their wear after it (`World::wear`; a voxel the rest of the
    /// event removed, moved or cut loose keeps none).
    pub wear: Vec<(IVec3, u8, u8)>,
    /// Per brick the fill changed, the voxels that broke (bit `x + y*8 +
    /// z*64` of eight words): the removed set connectivity starts from.
    /// Ascending brick order. (Later steps change more; `writes` has
    /// everything.)
    pub removed: Vec<(IVec3, [u64; 8])>,
    /// Debris objects to create, at most [`MAX_DEBRIS_OBJECTS`]: piece
    /// `i` gets serial `command.serial + i`.
    pub debris: Vec<DebrisPiece>,
    /// Voxels deleted because nothing held them (small pieces, hanging
    /// foliage), global and ascending `(z, y, x)`, at most
    /// [`MAX_PLAN_REMNANTS`]: presentation only, they fall as particles
    /// ([`crate::observe::RemnantBatch`]).
    pub remnants: Vec<(IVec3, u8)>,
    /// A tool whose broken volume becomes particles
    /// ([`BrokenAs::Particles`]): a sample of the voxels it broke and
    /// their materials, global and ascending `(z, y, x)`, at most
    /// [`MAX_PLAN_CHIPS`] by an even stride. Presentation only: the
    /// voxels are gone from the world; the particles show chips and dust
    /// ([`crate::observe::ChipBatch`]). Empty for a chunks tool.
    pub chips: Vec<(IVec3, u8)>,
    /// Counts and timings.
    pub report: DestroyReport,
    /// Per debris piece, its object packed and measured by the job (the
    /// main thread only inserts it); `None` falls back to packing at
    /// apply.
    pub prepared: Vec<Option<PreparedObject>>,
    /// The history has just checked that the region matches the world
    /// (apply skips the second check).
    pub(crate) verified: bool,
    /// Seeds of grown-wood components the region could not resolve,
    /// global voxels in discovery order: [`World::fell_tall`] follows
    /// them in the world.
    pub tall: Vec<IVec3>,
    /// [`World::fell_tall`] ran on it.
    pub(crate) felled: bool,
}

impl World {
    /// Copy what `cmd` reads into a job (main thread; cheap). Refused with
    /// [`CommandError::Unloaded`] if the event's box touches a level 0
    /// chunk that is outside the window or not loaded, and with
    /// [`CommandError::Invalid`] for out-of-range fields.
    pub fn destroy_job(&self, cmd: &DestroyCommand) -> Result<DestroyJob, CommandError> {
        if !cmd.is_valid() {
            return Err(CommandError::Invalid("destroy fields"));
        }
        let (lo, hi) = cmd.brick_box();
        let (slo, shi) = cmd.search_box();
        let region =
            Region::capture_around(self, slo, shi, lo, hi).ok_or(CommandError::Unloaded)?;
        let tables = FillTables::new(&self.materials, cmd, region.voxel_min())
            .with_fracture_seed(self.config.fracture_seed);
        Ok(DestroyJob {
            command: *cmd,
            region,
            tables,
            post: PostTables::new(&self.materials),
        })
    }

    /// Whether `plan` still answers its command against this world (its
    /// region is unchanged).
    pub fn destroy_plan_current(&self, plan: &DestroyPlan) -> bool {
        plan.region.matches(self)
    }
}

impl DestroyJob {
    /// Compute the event: the coarse pass when the reach calls for it,
    /// the fine fill, then the brick writes. Pure: the same job gives the
    /// same plan on every thread and machine.
    pub fn run(&self, scratch: &mut DestroyScratch) -> DestroyPlan {
        let start = std::time::Instant::now();
        let coarse = self.command.uses_coarse();
        if coarse {
            scratch
                .coarse
                .run(&mut scratch.fill, &self.region, &self.tables);
        } else {
            scratch.coarse.interior.clear();
            scratch
                .fill
                .run_fine(&self.region, &self.tables, MAX_FINE_POPS);
        }
        let plan_start = std::time::Instant::now();
        let mut plan = post::build_plan(self, scratch);
        plan.report.coarse = coarse;
        plan.report.plan_ms = plan_start.elapsed().as_secs_f32() * 1000.0;
        plan.report.compute_ms = start.elapsed().as_secs_f32() * 1000.0;
        plan
    }

    /// Bytes of world data the job copied.
    pub fn region_bytes(&self) -> usize {
        self.region.bytes()
    }
}
