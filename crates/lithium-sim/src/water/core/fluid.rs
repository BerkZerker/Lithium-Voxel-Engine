//! The fluid registry of the water core: per fluid, its
//! material, its column settings ([`FluidParams`]) and its flux law
//! ([`FluxLaw`]), so lava, mud or a sky-wind layer plug into the column
//! solver without touching it. Water is the only fluid registered.
//!
//! Units (water-core): volumes are integer fill units ([`FILL`] per voxel);
//! a cell's surface level is fill units per sub-column, so one voxel of
//! height is [`FILL`] and the volume under a level in one sub-column is
//! exactly `level - floor * FILL`; face fluxes are fill units per water
//! step, integers, so every transfer is exact.

pub(crate) mod pack;
mod set;

use std::sync::Arc;

pub use set::{FluidSetError, FluidValue};

use crate::water::FILL;

/// The column solver's settings for one fluid. Integers, so they stay `Eq`
/// and hash exactly. The defaults balance realistic settling with low
/// simulation cost (no fixed rest target).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FluidParams {
    /// Voxels per water cell edge at the finest level (4: 0.25 m cells).
    pub cell_voxels: u32,
    /// Water steps per world second (30).
    pub steps_per_second: u32,
    /// The CFL number α of `Δt ≤ α Δx / √(g h_max)`, per mille (0.7, de
    /// Almeida 2012): a tile's substep count comes from it.
    pub cfl_per_mille: u32,
    /// The q-centring weight θ of de Almeida 2012, per mille (0.8).
    pub theta_per_mille: u32,
    /// Manning's n, s/m^(1/3), per ten thousand (provisional 0.02).
    pub manning_e4: u32,
    /// Friction's flow depth floor, voxels (1: friction stays finite at a
    /// thin front).
    pub depth_floor_voxels: u32,
    /// Cap the flux at the critical flux `h √(g h)` (Froude 1).
    pub critical_cap: bool,
    /// Upwind momentum advection runs on cells faster than this, mm/s, so
    /// rivers swirl (provisional 500).
    pub advect_speed_mm_s: u32,
    /// The advection's along-face term in conservative form.
    pub advect_conservative: bool,
    /// Dead-band: a head difference under this, fill units per sub-column,
    /// pushes nothing: a face at rest stays at rest and a moving one coasts
    /// on its momentum (provisional 1/64 voxel; a dead-band that also
    /// stopped moving faces left a lake a stair of one dead-band a cell,
    /// relaxing for 20 s and more).
    pub dead_band: i32,
    /// Equalisation cap: the most of a face's level difference one step may
    /// close, per mille (starts at 1/2: water cannot overshoot in one
    /// step); 0 turns it off (the default): a cap on the local level
    /// difference throttles long waves into slow diffusion.
    pub equalise_per_mille: u32,
    /// Reversal damping `k_rev` on flux running against the surface slope,
    /// per mille per second (3 s⁻¹, the middle of 's 2-5); downhill flow is
    /// never damped.
    pub reversal_per_mille_s: u32,
    /// The film, fill units per sub-column (provisional 1/8 voxel):
    /// surface tension keeps this much over a sill (a body's
    /// outlet, a column face over a drop), and the quiet clock's band: a
    /// still span's level stays within a film of where its still time
    /// began.
    pub film: i32,
    /// World milliseconds a group of column spans must stay still before
    /// it snaps to a body (or its tiles may bake): still is one test a
    /// step (water.md "Rest and settling"), the span's water unchanged and
    /// its faces' law giving nothing (it rests by `rest_reach`, or no
    /// face carries a whole fill unit a substep).
    pub snap_quiet_ms: u32,
    /// A quiet part of moving water snaps on its own (beside the water
    /// still moving) when it has this many spans; a smaller one waits for
    /// all its water to be quiet.
    pub snap_min_spans: u32,
    /// Wake: column water standing this far above a body's level beside
    /// it, or joining it from above this much per sub-column in a water
    /// step, turns the body's water near it back into columns (fill
    /// units per sub-column; 0 never).
    pub wake_head: i32,
    /// Wake: column water standing this far under a body's level beside it
    /// (woken tiles draining into a pit) turns the body's water near it
    /// back into columns, so the step between them moves out with the drop
    /// instead of standing on the woken tiles' edge (fill units per
    /// sub-column; 0 never).
    pub wake_drop: i32,
    /// Tiles around a wake's tile (each way) whose body water wakes.
    pub wake_tiles: u32,
    /// Seam: a column span in contact with a body's water beside it moves
    /// this much of the way to the body's level each water step, per
    /// mille (an absorbing border: waves end there; 0 off).
    pub seam_per_mille: u32,
    /// The wave cap (water-math §23), per mille of the step's damping
    /// bound: a face's gravity term is cut where a span's wave stiffness
    /// (its faces' `g A Δt² / Δx` over its surface) passes this share of
    /// `(1 + √(2θ - 1))²`, the bound past which the q-centred explicit step
    /// damps a checkerboard slower than its best rate (it grows past `4 θ`;
    /// deep still water at the top of its substep band, and cells cut by
    /// walls off the cell grid, sooner). The default 940 keeps a margin for
    /// the stiffness taken once a water step. 0 turns it off.
    pub wave_cap_per_mille: u32,
    /// Fall streams: water crossing a face falls through a stream (it lands
    /// after the fall time) where the far side's level stands under the
    /// face's sill by more than this, fill units per sub-column, and by
    /// more than the water's depth over the sill.
    pub fall_min_drop: i32,
    /// Sheets settle into voxels: column water no deeper than this over
    /// its floor, fill units per sub-column (1/4 voxel; at least 1), does
    /// not pour off a lip while nothing outside it feeds it, and when it
    /// snaps away from a body its partial layer gathers, mass exact, into
    /// whole voxels at its lowest and deepest spots, which rest as a
    /// puddle.
    pub settle_depth: i32,
    /// Rest on gentle ground: water standing no more than a voxel over its
    /// floor looks this many voxels per voxel of its depth across ground
    /// of its own height for lower ground, and with none in reach it rests
    /// (its side faces pass nothing out), so a sheet on a terrace stops
    /// where it lies. A thicker fluid sets less (lava rests sooner); 0
    /// turns it off.
    pub rest_reach: u32,
    /// Still water out of the solver: the wet tiles are checked this
    /// often, milliseconds of water time; a group whose wet spans are all
    /// quiet with no momentum on its faces freezes (0: never).
    pub bake_ms: u32,
    /// Tiles whose water all rests with nothing moving about them leave
    /// the solver, each alone, this often, milliseconds of water time (0:
    /// never). Each freeze builds the solver's form again, so they go in
    /// batches.
    pub rest_freeze_ms: u32,
    /// The least step count split into per-tile time classes (each tile
    /// takes the fewest substeps its own CFL allows, `K / 2^j` of the
    /// step's `K`, and still tiles none): a step of fewer substeps runs
    /// every face at its count (a deep lake whose tiles need 1 or 2
    /// substeps would otherwise fail to rest when split).
    pub classes_from: u32,
    /// The columns' work a water step may take (span-substeps; 0: no
    /// budget): past it the farthest wet tiles are snapped to bodies and
    /// far wakes wait (`budget.rs`).
    pub budget_work: u32,
    /// Metres from the players inside which water always wakes. Water
    /// whose work still passes `budget_work` after the far groups are
    /// held runs whole without artificial time dilation.
    pub budget_near_m: u32,
    /// Stray water dries: world milliseconds a lone voxel of it lasts on
    /// open sealed ground (stone, wood), its five open faces each drying a
    /// fifth of it in this time; a voxel with fewer open faces lasts
    /// longer, a sheet's top layer five times as long. Over porous ground
    /// it soaks at the ground's rate instead. Stray water is a finite body
    /// of at most `stray_voxels` voxels standing at most `stray_depth`
    /// voxels over its lowest layer, and column water lying on the ground
    /// (the soak's rule). 0: never.
    pub dry_ms: u32,
    /// The voxels of stray water a tick may dry or soak away, all of it
    /// together (0: no budget; with a budget the soak shares it).
    pub dry_budget: u32,
    /// The largest body that counts as stray water, voxels.
    pub stray_voxels: u32,
    /// The deepest body that counts as stray water, voxels of its level
    /// over its lowest layer.
    pub stray_depth: u32,
}

impl Default for FluidParams {
    /// Default settings for water.
    fn default() -> Self {
        Self {
            cell_voxels: 4,
            steps_per_second: 30,
            cfl_per_mille: 700,
            theta_per_mille: 800,
            manning_e4: 200,
            depth_floor_voxels: 1,
            critical_cap: true,
            advect_speed_mm_s: 500,
            advect_conservative: true,
            dead_band: FILL / 64,
            equalise_per_mille: 0,
            reversal_per_mille_s: 3000,
            film: FILL / 8,
            snap_quiet_ms: 500,
            snap_min_spans: 64,
            wake_head: FILL / 4,
            wake_drop: FILL / 2,
            wake_tiles: 1,
            seam_per_mille: 125,
            wave_cap_per_mille: 940,
            fall_min_drop: 4 * FILL,
            settle_depth: FILL / 4,
            rest_reach: 5,
            bake_ms: 5000,
            rest_freeze_ms: 1000,
            classes_from: 4,
            budget_work: 24_000,
            budget_near_m: 32,
            dry_ms: 0,
            dry_budget: 0,
            stray_voxels: 1024,
            stray_depth: 2,
        }
    }
}

impl FluidParams {
    /// The water steps a span must stay still before it counts as quiet
    /// (`snap_quiet_ms` of water time, at least one): the snap, the group
    /// bake and the frozen boundary all read the quiet clock against it.
    pub fn quiet_steps(&self) -> u32 {
        (self.snap_quiet_ms as u64 * self.steps_per_second as u64 / 1000).clamp(1, u32::MAX as u64)
            as u32
    }

    /// Steps at `per_second` steps a second one open face of a voxel of
    /// stray water takes to dry (`dry_ms` times the five faces a lone voxel
    /// has open; 0: never).
    pub fn dry_face(&self, per_second: u32) -> u64 {
        DRY_FACES * self.dry_ms as u64 * per_second as u64 / 1000
    }
}

/// The open faces of a lone voxel, which dries in `dry_ms`.
pub(crate) const DRY_FACES: u64 = 5;

/// The old state of one face between two water cells, as a flux law sees
/// it (water-math §23). The solver is Jacobi: a law reads only
/// this, so faces can be evaluated in any order and on any thread.
///
/// Units: levels are fill units above `y = 0` ([`FILL`] per voxel of
/// height); areas are sub-rows (one voxel wide) times fill units of
/// height; fluxes are fill units per substep, positive toward the high
/// side of the axis; widths are open sub-rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Face {
    /// Levels of the low and the high side.
    pub level: [i64; 2],
    /// Open area of the face under the upper of the two levels.
    pub area: i64,
    /// Open sub-rows of the face under the upper level (its wet width).
    pub width: u32,
    /// The face's lowest open level (its sill): water running toward a
    /// side whose level is under it falls over the sill (an overfall).
    pub sill: i64,
    /// Wet surface of the low and the high side at their levels,
    /// sub-columns (0: unbounded, a body).
    pub surface: [i64; 2],
    /// Last substep's fluxes on this axis: the face behind (into the low
    /// side), this face, the face ahead (out of the high side), and the
    /// parallel faces beside it at minus and plus the other axis.
    pub flux: [i64; 5],
    /// This face's flux below the fill unit at the last substep, Q16
    /// (`flux[1] · 2^16 + carry` is its momentum: a thin sheet's flow of
    /// less than a fill unit a substep builds up instead of truncating
    /// to nothing).
    pub carry: i64,
    /// Wet widths of those five faces (0: closed).
    pub widths: [u32; 5],
    /// Open areas of those five faces at the last substep.
    pub areas: [i64; 5],
    /// Mean unit discharge across the face along the other axis, fill
    /// units per sub-row per substep, Q16 (for the upwind advection).
    pub across: i64,
    /// Substeps in this water step (the CFL count).
    pub substeps: u32,
    /// The share of the gravity term the wave cap removes, Q16 (0: the
    /// full term; [`FluidParams::wave_cap_per_mille`]).
    pub gravity_cut: i64,
}

/// How a fluid moves between columns: the face update of the column solver.
/// The solver then applies the outflow limiter (no cell gives more than it
/// holds) and the integer transfers, so a law never has to conserve
/// anything itself. Laws must be deterministic functions of their inputs:
/// integer or fixed-point maths, tables for powers and roots, no `powf`,
/// `exp` or FMA.
pub trait FluxLaw: std::fmt::Debug + Send + Sync {
    /// The face's new flux, fill units per substep in Q16 (`2^16` per
    /// fill unit), positive toward the high side, before the outflow
    /// limiter. The solver transfers its whole fill units and keeps the
    /// rest as the face's [`Face::carry`] while the limiter leaves the
    /// face alone.
    fn flux(&self, face: &Face, params: &FluidParams) -> i64;
}

/// Water's flux law: the local-inertial update (q-centred,
/// semi-implicit Manning friction with a depth floor, the reversal
/// damping, the equalisation cap, a critical-flux cap, first-order upwind advection on fast faces), in
/// integers. The implementation is in `column/law.rs` (water-math §23).
#[derive(Debug, Clone, Copy, Default)]
pub struct WaterLaw;

/// One registered fluid.
#[derive(Debug, Clone)]
pub struct Fluid {
    /// Its name (the identity in saves and settings; material ids
    /// renumber freely).
    pub name: String,
    /// The material the column solver moves.
    pub material: u8,
    /// Its column settings.
    pub params: FluidParams,
    /// Its face update.
    pub law: Arc<dyn FluxLaw>,
}

/// The fluids the core moves, in registry order (the tick and hash
/// order).
#[derive(Debug, Clone, Default)]
pub struct Fluids {
    list: Vec<Fluid>,
}

impl Fluids {
    /// Water alone: `material` with the default settings and
    /// [`WaterLaw`].
    pub fn water(material: u8) -> Self {
        let mut f = Self::default();
        f.register(Fluid {
            name: "water".to_owned(),
            material,
            params: FluidParams::default(),
            law: Arc::new(WaterLaw),
        });
        f
    }

    /// Add `fluid` after the others; `false` (and nothing added) when its
    /// material or name already has a fluid.
    pub fn register(&mut self, fluid: Fluid) -> bool {
        if self
            .list
            .iter()
            .any(|f| f.material == fluid.material || f.name == fluid.name)
        {
            return false;
        }
        self.list.push(fluid);
        true
    }

    /// The fluid moving `material`, if any.
    pub fn of(&self, material: u8) -> Option<&Fluid> {
        self.list.iter().find(|f| f.material == material)
    }

    /// The fluid moving `material`, to change its settings (e.g. a game
    /// tuning its fluids or a test harness overriding parameters).
    pub fn of_mut(&mut self, material: u8) -> Option<&mut Fluid> {
        self.list.iter_mut().find(|f| f.material == material)
    }

    /// The fluids in registry order.
    pub fn iter(&self) -> impl Iterator<Item = &Fluid> {
        self.list.iter()
    }

    /// How many fluids are registered.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether no fluid is registered.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_holds_water_once() {
        let mut f = Fluids::water(5);
        assert_eq!(f.len(), 1);
        assert_eq!(f.of(5).map(|w| w.name.as_str()), Some("water"));
        let again = Fluid {
            name: "water".to_owned(),
            material: 9,
            params: FluidParams::default(),
            law: Arc::new(WaterLaw),
        };
        assert!(!f.register(again.clone()));
        assert!(f.register(Fluid {
            name: "lava".to_owned(),
            ..again
        }));
        assert_eq!(f.iter().map(|w| w.material).collect::<Vec<_>>(), vec![5, 9]);
    }
}
