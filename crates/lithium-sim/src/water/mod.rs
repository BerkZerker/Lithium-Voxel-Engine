//! The water simulation (`docs/systems/water.md`, `water-math.md`): bodies
//! hold still water, columns move water on floors and in caves, and fall
//! streams carry it through the air ([`core::WaterCore`], without
//! simulated particles).
//!
//! - **Still water** is `WATER` voxels in the world, each body's level
//!   and volume kept by the core; it costs nothing while it rests.
//! - **Moving water** lives in the core's columns and streams, outside
//!   the world's voxels: [`WaterSim::is_owned`] says where, the flow
//!   snapshot ([`WaterSim::flow_sampler`]) gives buoyancy, drag, swimming
//!   and sound its velocity, and the presentation draws it
//!   (`present.rs`).
//! - **Around the core** this module keeps what is not water motion: the
//!   absorbed-water budget of what porous ground soaks up (`absorbed.rs`),
//!   the rivers' surface flow layer (`flows.rs`), objects and blasts
//!   striking the water (`objects.rs`) and ripples.
//! - **Mass.** Integer fill units (1024 per voxel) everywhere: the
//!   world's water, the core's and the [`Ledger`] of water created or
//!   destroyed, so conservation is exact. Water enters by commands only
//!   (nothing spawns water spontaneously).
//!
//! Determinism: everything iterates `BTreeMap`s in key order; the core's
//! own rules are in its module docs.

mod absorbed;
pub mod config;
pub mod core;
mod flows;
mod objects;
mod present;
pub mod reference;
mod run;
pub mod scenes;

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use glam::IVec3;
use lithium_core::MaterialRegistry;

pub use absorbed::AbsorbedCrossing;
pub use config::{FILL, WaterConfig};
pub use core::present::MovingWaterLook;

use crate::growth::GrowthSource;

/// Fill units per step of one full voxel moving at one metre per second
/// is `1 / FLOW_UNIT_M_S`: a flow of one fill unit per 60 Hz step across
/// a voxel face is 0.00366 m/s (water-math §12, the sound hook's unit).
pub const FLOW_UNIT_M_S: f32 = 0.003_66;

/// Water created or destroyed outside transfers, fill units (water-math
/// §9): with the world's water and the core's columns and streams, the
/// sum `mass + ledger` never changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ledger {
    /// Films evaporated.
    pub evaporated: i64,
    /// Water commands removed (walls placed, water dug away): positive
    /// when water left.
    pub commands: i64,
    /// Water absorbed by (positive) or emitted from (negative) infinite
    /// bodies, the seas.
    pub sea: i64,
    /// Water of bodies the core cleared or found again (positive: left).
    pub basins: i64,
    /// Water porous ground soaked up (it leaves the world; the
    /// absorbed-water budget counts it).
    pub soaked: i64,
    /// Water rules removed (positive: frozen to ice) or created
    /// (negative: ice melted) via material reactions.
    pub reactions: i64,
    /// Water a placed solid displaced from a sealed body that had no room
    /// left.
    pub displaced: i64,
    /// Moving water parked at the loaded window's edge (positive: it left
    /// the world into the park store) or poured back from it.
    pub parked: i64,
}

impl Ledger {
    /// The sum of every category.
    pub fn total(&self) -> i64 {
        self.evaporated
            + self.commands
            + self.sea
            + self.basins
            + self.soaked
            + self.reactions
            + self.displaced
            + self.parked
    }
}

/// A ripple ring on still water (presentation only): where (global level 0
/// voxel units), how strong (0..1) and at which simulation tick it started.
/// The renderer draws the last [`MAX_RIPPLES`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ripple {
    /// Centre, global voxels (`f64`: exact anywhere in the world).
    pub pos: glam::DVec3,
    /// Strength, 0..1.
    pub strength: f32,
    /// Start tick.
    pub tick: u64,
}

/// Ripple rings kept for the renderer.
pub const MAX_RIPPLES: usize = 64;

/// The water simulation of one world (see the module docs).
pub struct WaterSim {
    config: WaterConfig,
    liquid: u8,
    /// The generator's answers the water reads (river flow, whether
    /// porous ground soaks).
    pub(crate) growth: Option<Arc<dyn GrowthSource>>,
    /// The level 0 window origin the river flow layer was last written
    /// for.
    pub(crate) flow_window: Option<IVec3>,
    /// The liquid's foam threshold squared, (m/s)^2 (0: it never foams;
    /// from its material's `foam_threshold` and `foam_half_life`).
    pub(crate) foam2: f32,
    /// Flow and foam per brick of the last tick (sound), brick key order.
    pub(crate) flows: Vec<(IVec3, u32)>,
    pub(crate) foams: Vec<(IVec3, u32)>,
    /// Bumped by every reset: with the core's snapshot count, what the
    /// presentation is built from (`present.rs`).
    pub(crate) state_gen: u64,
    /// The presentation's generation at the last presentation (`None`:
    /// never presented).
    pub(crate) presented_gen: Option<u64>,
    /// Whether the core's water step may run on the pool between ticks (a
    /// machine setting: the same bits either way).
    pub(crate) off_frame: bool,
    /// The porous rate of every material (fill per clock step per face).
    porous: Vec<u16>,
    /// The absorbed-water budget (`absorbed.rs`).
    pub(crate) absorbed: absorbed::Absorbed,
    /// The last ripples, oldest first (presentation).
    pub(crate) ripples: VecDeque<Ripple>,
    /// River surface flow per chunk column `(cz, cx)` (presentation:
    /// its flow pages, by brick, built once), and whether the columns in
    /// reach must be written to the world again.
    pub(crate) flow_cache: BTreeMap<(i32, i32), flows::FlowPages>,
    pub(crate) flows_due: bool,
    pub(crate) work: run::Work,
    /// The water core: bodies, columns and fall streams.
    pub(crate) core: core::WaterCore,
}

impl std::fmt::Debug for WaterSim {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WaterSim")
            .field("config", &self.config)
            .field("ledger", self.core.ledger())
            .finish_non_exhaustive()
    }
}

impl WaterSim {
    /// A water simulation for `config` moving the first flowing material
    /// of `materials` (`MaterialPhysics::flows`; off when there is none).
    pub fn new(config: WaterConfig, materials: &MaterialRegistry) -> Self {
        let liquid = materials.first_liquid().unwrap_or(0);
        if config.enabled && liquid == 0 {
            log::info!("water: no flowing material; the water simulation is off");
        }
        let foam2 = if liquid == 0 {
            0.0
        } else {
            let p = materials.physics(liquid);
            let v = p.foam_threshold as f32 / 100.0;
            if p.foam_threshold == 0 || p.foam_half_life == 0 {
                0.0
            } else {
                v * v
            }
        };
        // The pack's `[water.fluid]` settings for the liquid.
        let mut core = core::WaterCore::new(liquid);
        if let Some(f) = core.fluids_mut().of_mut(liquid) {
            f.params = config.fluid;
        }
        Self {
            config,
            liquid,
            growth: None,
            flow_window: None,
            foam2,
            flows: Vec::new(),
            foams: Vec::new(),
            state_gen: 0,
            presented_gen: None,
            off_frame: run::async_steps(),
            porous: (0..=255u8).map(|m| materials.physics(m).porous).collect(),
            absorbed: absorbed::Absorbed::default(),
            ripples: VecDeque::new(),
            flow_cache: BTreeMap::new(),
            flows_due: false,
            work: run::Work::default(),
            core,
        }
    }

    /// A simulation that never runs (a world without liquids).
    pub fn disabled() -> Self {
        let mut w = Self::new(
            WaterConfig {
                enabled: false,
                ..Default::default()
            },
            &MaterialRegistry::default(),
        );
        w.liquid = 0;
        w
    }

    /// The settings.
    pub fn config(&self) -> &WaterConfig {
        &self.config
    }

    /// Whether the simulation runs.
    pub fn is_enabled(&self) -> bool {
        self.config.enabled && self.liquid != 0
    }

    /// The simulated liquid's material id (0: none).
    pub fn liquid(&self) -> u8 {
        self.liquid
    }

    /// Whether the liquid in global level 0 voxel `v` is moving water:
    /// the core's columns or streams hold it (the world's voxel is air).
    pub fn is_owned(&self, v: IVec3) -> bool {
        self.core.is_moving(v)
    }

    /// Book a rule's write of `new` over `old` at voxel `v` (heat.md §6):
    /// still water a rule removed or created goes to [`Ledger::reactions`],
    /// so the balance stays exact.
    pub(crate) fn book_rule_write(&mut self, old: u8, new: u8, _v: IVec3) {
        if old == new {
            return;
        }
        if old == self.liquid {
            self.ledger_mut().reactions += FILL as i64;
        } else if new == self.liquid {
            self.ledger_mut().reactions -= FILL as i64;
        }
    }

    /// The ledger (water-math §9).
    pub fn ledger(&self) -> &Ledger {
        self.core.ledger()
    }

    /// The water core.
    pub fn core(&self) -> &core::WaterCore {
        &self.core
    }

    /// The water core, to add water to its bodies or take it (games,
    /// tools, tests: the caller books where the water came from).
    pub fn core_mut(&mut self) -> &mut core::WaterCore {
        &mut self.core
    }

    /// For each level 0 brick holding moving water, in key order: its
    /// global brick coordinate and its horizontal flow in fill units per
    /// 60 Hz step (`FLOW_UNIT_M_S`; the sound of flowing water;
    /// read-only).
    pub fn for_each_flow(&self, mut f: impl FnMut(IVec3, u32)) {
        for &(gb, flow) in &self.flows {
            f(gb, flow);
        }
    }

    /// For each brick with foaming water in key order: its global brick
    /// coordinate and its foam (presentation: white water, sound).
    pub fn for_each_foam(&self, mut f: impl FnMut(IVec3, u32)) {
        for &(gb, foam) in &self.foams {
            f(gb, foam);
        }
    }

    /// Take the generator's answers from `growth`: the rivers' flow
    /// layer ([`GrowthSource::river_flows`]) as chunks come into reach,
    /// and whether porous ground soaks ([`GrowthSource::soaks`]).
    pub fn set_growth(&mut self, growth: Arc<dyn GrowthSource>) {
        let soaks = growth.soaks() && self.porous.iter().any(|&r| r > 0);
        self.core.set_porous(if soaks { &self.porous } else { &[] });
        self.growth = Some(growth);
        self.flow_window = None;
    }

    /// A digest of the simulation state (the absorbed-water budget and
    /// the core), folded into the world's state hash once per tick.
    pub fn digest(&self) -> u64 {
        use lithium_core::hash::mix64;
        let h = mix64(self.absorbed.digest());
        match self.core.digest() {
            0 => h,
            d => mix64(h ^ d),
        }
    }

    /// The last ripple rings, oldest first (presentation: the renderer's
    /// still-water rings).
    pub fn ripples(&self) -> impl Iterator<Item = &Ripple> {
        self.ripples.iter()
    }

    /// Add a ripple ring (impacts; a game or the app adds them for
    /// objects and the player crossing the surface) at `pos` voxels from
    /// level 0 voxel `anchor`.
    pub fn push_ripple(&mut self, anchor: IVec3, pos: glam::Vec3, strength: f32, tick: u64) {
        if self.ripples.len() == MAX_RIPPLES {
            self.ripples.pop_front();
        }
        self.ripples.push_back(Ripple {
            pos: anchor.as_dvec3() + pos.as_dvec3(),
            strength,
            tick,
        });
    }

    pub(crate) fn ledger_mut(&mut self) -> &mut Ledger {
        self.core.ledger_mut()
    }

    /// The absorbed-water budget: fill units porous ground has soaked up
    /// that no game has spent.
    pub fn absorbed(&self) -> i64 {
        self.absorbed.total
    }

    /// What a save keeps of the water: the absorbed-water budget, the
    /// core's bodies, columns, streams and baked flows, and the objects in
    /// its water.
    pub fn record(&self) -> lithium_core::WaterRecord {
        let mut r = lithium_core::WaterRecord {
            absorbed: self.absorbed.total,
            ..Default::default()
        };
        self.core.record(&mut r);
        r.objects_in_water = self.work.in_water.iter().map(|(&s, &n)| (s, n)).collect();
        r
    }

    /// Take a save's absorbed-water budget (after
    /// [`crate::Simulation::reset`]).
    pub fn restore(&mut self, r: &lithium_core::WaterRecord) {
        self.absorbed.clear();
        self.absorbed.total = r.absorbed;
    }

    /// Take a save's water bodies, columns, streams and objects in the
    /// water (after [`WaterSim::restore`]): the bodies find their water in
    /// `world` again now, so the state hash a load computes is the one
    /// the save had.
    pub fn restore_bodies(
        &mut self,
        world: &mut lithium_core::World,
        r: &lithium_core::WaterRecord,
    ) {
        self.core.restore(world, r);
        self.work.in_water = r.objects_in_water.iter().copied().collect();
    }
}
