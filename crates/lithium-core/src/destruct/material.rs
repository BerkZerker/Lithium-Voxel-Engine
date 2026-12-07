//! How each palette material behaves under force
//! (`docs/systems/destruction.md`, "The material physics table").
//!
//! CPU only: the GPU palette never sees these values. Every material id
//! has one [`MaterialPhysics`] entry in the
//! [`MaterialRegistry`](crate::materials::MaterialRegistry), registered in
//! the same call as its [`GpuMaterial`](crate::GpuMaterial), so a game
//! that adds a material adds both. Damage shows as wear cracks drawn by
//! the renderer (`destruct/wear.rs`), not as palette entries.
//!
//! Units: force is measured so that one unit drains one metre of dirt
//! (`drain` 1.0). All values of the built-in table are design choices,
//! not measurements.

/// Width of one level 0 voxel in metres: the narrowest halo (a material's
/// break threshold is never below one voxel's drain).
pub const VOXEL_M: f32 = 1.0 / 16.0;

/// What happens to broken and floating material of this kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DebrisMode {
    /// Breaks into rigid chunks (stone, wood).
    Rigid,
    /// Loose material that slumps to its angle of repose (sand, dirt).
    Granular,
    /// Breaks into many small shards (crystal, glass).
    Shatter,
    /// Disappears when broken or cut loose (foliage, bark).
    Vanish,
    /// Carries force but never breaks (water).
    Inert,
}

impl DebrisMode {
    /// Number of classes (the length of a tool's strength table).
    pub const COUNT: usize = 5;
    /// Every class, in index order.
    pub const ALL: [DebrisMode; Self::COUNT] = [
        DebrisMode::Rigid,
        DebrisMode::Granular,
        DebrisMode::Shatter,
        DebrisMode::Vanish,
        DebrisMode::Inert,
    ];

    /// Index into per-class tables.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The class's name in content files (`rigid`, `granular`, ...).
    pub const fn name(self) -> &'static str {
        match self {
            DebrisMode::Rigid => "rigid",
            DebrisMode::Granular => "granular",
            DebrisMode::Shatter => "shatter",
            DebrisMode::Vanish => "vanish",
            DebrisMode::Inert => "inert",
        }
    }

    /// The class called `name`.
    pub fn from_name(name: &str) -> Option<DebrisMode> {
        Self::ALL.into_iter().find(|d| d.name() == name)
    }
}

/// What kind of material a tool meets: tools scale their strength per
/// class ([`crate::destruct::ToolParams::strength`]) so specialised
/// tools excel on matching materials (for example, an axe bites into
/// wood and glances off stone). A material without one takes its debris
/// class's
/// ([`ToolClass::of_debris`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ToolClass {
    /// Trunks, bark, planks.
    Wood,
    /// Rock, ore, brick, metal.
    Stone,
    /// Loose ground: dirt, sand, gravel, snow.
    Soil,
    /// Leaves, grass, flowers.
    Foliage,
    /// Glass, ice, gems.
    Crystal,
    /// Water and other liquids.
    Liquid,
}

impl ToolClass {
    /// Number of classes (the length of a tool's strength table).
    pub const COUNT: usize = 6;
    /// Every class, in index order.
    pub const ALL: [ToolClass; Self::COUNT] = [
        ToolClass::Wood,
        ToolClass::Stone,
        ToolClass::Soil,
        ToolClass::Foliage,
        ToolClass::Crystal,
        ToolClass::Liquid,
    ];

    /// Index into per-class tables.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The class's name in content files (`wood`, `stone`, ...).
    pub const fn name(self) -> &'static str {
        match self {
            ToolClass::Wood => "wood",
            ToolClass::Stone => "stone",
            ToolClass::Soil => "soil",
            ToolClass::Foliage => "foliage",
            ToolClass::Crystal => "crystal",
            ToolClass::Liquid => "liquid",
        }
    }

    /// The class called `name`.
    pub fn from_name(name: &str) -> Option<ToolClass> {
        Self::ALL.into_iter().find(|d| d.name() == name)
    }

    /// The class of a material that names none: rigid debris is stone,
    /// granular soil, shatter crystal, vanish foliage, inert liquid.
    pub const fn of_debris(d: DebrisMode) -> ToolClass {
        match d {
            DebrisMode::Rigid => ToolClass::Stone,
            DebrisMode::Granular => ToolClass::Soil,
            DebrisMode::Shatter => ToolClass::Crystal,
            DebrisMode::Vanish => ToolClass::Foliage,
            DebrisMode::Inert => ToolClass::Liquid,
        }
    }
}

/// Directional toughness: wood splits along its grain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grain {
    /// Isotropic.
    None,
    /// The grain axis is inferred per brick from the voxels of every
    /// grained material around it (trunks vertical, limbs along the
    /// limb); entering a voxel along the axis costs `along` times the
    /// drain, across it `across` times.
    Inferred {
        /// Cost factor along the grain.
        along: f32,
        /// Cost factor across the grain.
        across: f32,
    },
}

/// Physical behaviour of one palette material under destruction (CPU
/// only; no GPU twin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialPhysics {
    /// Force lost per metre travelled through the material (hardness).
    pub drain: f32,
    /// Metres of damage band beyond the break edge (never below one
    /// voxel, [`VOXEL_M`]). Wider than a voxel: the force keeps
    /// spreading through damaged voxels (a crack halo).
    pub halo: f32,
    /// 0..1: how much a force tool's overshoot skips wear stages at once
    /// (1 never dents, 0 takes one stage per hit).
    pub brittleness: f32,
    /// Fraction of force kept per metre travelled out of this material.
    pub decay_per_m: f32,
    /// 0..1: per-voxel jitter of the entry cost (jagged edges).
    pub noise: f32,
    /// Directional toughness.
    pub grain: Grain,
    /// kg per cubic metre (object mass and inertia).
    pub density: f32,
    /// What broken and floating pieces become.
    pub debris: DebrisMode,
    /// What tools meet in it; `None`: its debris class's
    /// ([`MaterialPhysics::tool_class`]).
    pub tool: Option<ToolClass>,
    /// Rosin-Rammler typical chunk size (P80, metres) and spread of rigid
    /// debris.
    pub chunk: (f32, f32),
    /// Share of the broken volume that becomes chunks.
    pub chunk_fraction: f32,
    /// Angle of repose in degrees for granular material.
    pub repose_deg: f32,
    /// Extra vertical metres a granular face holds.
    pub cohesion_m: f32,
    /// Whether it holds anything up (false for foliage and liquids).
    pub supports: bool,
    /// Whether it flows (water only in the default pack): a flowing
    /// material is not solid to physics (`World::sample_solid`, object
    /// contacts, the player sweep) and the water simulation moves it. A
    /// solid translucent material (glass, ice) does not flow.
    pub flows: bool,
    /// Flowing liquids: the particle speed in cm/s above which moving
    /// liquid turns to foam (water-math §15a; Kot's rule).
    /// Presentation only (the renderer's foam), never simulation state.
    pub foam_threshold: u16,
    /// Flowing liquids: ticks for foam to fade to half once the flow
    /// calms (0: no foam).
    pub foam_half_life: u16,
    /// Porous ground: fill units of the liquid it absorbs per clock step
    /// per wet face into the ground store of its region (0: watertight).
    /// The default pack marks sand and limestone.
    pub porous: u16,
    /// Placed pieces of it (`destruction-math.md` §13.2): how many
    /// pieces may reach out sideways past the last supported piece,
    /// counted in pieces over the seam graph (hanging below a piece
    /// counts two). `None`: no limit (the piece load check never drops
    /// it). Natural voxels never read it.
    pub cantilever_pieces: Option<u8>,
    /// Placed pieces of it: how many unsupported pieces in a row
    /// may bridge between supports on opposite sides. `None`: no limit.
    pub span_pieces: Option<u8>,
    /// Whether force passes through it at all (false for air).
    pub transmits: bool,
    /// Whether force continues out of it into conducting materials
    /// (false for foliage: force spreads through grass and leaves and
    /// clears them, but never from them into the ground, so a meadow is
    /// not a fuse that strips the soil around a blast).
    pub conducts: bool,
    /// Coulomb friction coefficient of object contacts on it;
    /// `None`: [`crate::object::physics::PhysicsSettings::friction`]. A
    /// contact takes the geometric mean of its two materials' values.
    pub friction: Option<f32>,
    /// Coefficient of restitution of object contacts on it;
    /// `None`: [`crate::object::physics::PhysicsSettings::restitution`].
    /// A contact takes the larger of its two materials' values.
    pub restitution: Option<f32>,
    /// Edge of a Voronoi fracture cell in metres (0: off). Natural
    /// voxels (piece colour 0) of a fracture material break along the
    /// walls of jittered integer cells, and its loose pieces split into
    /// those cells, so rock rubble comes out angular
    /// (`destruction-math.md` §3a).
    pub fracture_cell_m: f32,
    /// Entry-cost factor on a fracture cell wall, in `(0, 1]` (1:
    /// the walls are no weaker, only the debris splits).
    pub fracture_weak: f32,
    /// A joint material (mortar in the default pack): in a loose
    /// component that holds pieces it never joins a debris object but
    /// falls as particles, which land as voxels where they rest.
    pub mortar: bool,
    /// Ground cover a placement builds over as if it were air (grass
    /// blades, flowers and saplings in the example pack): `Refuse`
    /// and `FillAir` write over it, and the report counts it as
    /// [`crate::place::MaterialUse::foliage`], apart from solids.
    pub replaceable: bool,
    /// Foliage that falls when no wood holds it ([`crate::foliage`]): a
    /// voxel of it more than this many steps through foliage from a wood
    /// voxel (a `tree` material that is not `foliage`) is detached and
    /// falls as leaf particles. 0: it never detaches (grass, flowers, a
    /// pack's bush canopies).
    pub foliage_reach: u8,
    /// A fixture ([`crate::fixture`]; the torch's
    /// stick and flame in the default pack): a body of connected
    /// fixture voxels is held by the solid its non-glowing voxels touch
    /// and is removed when that is gone, whatever removed it.
    pub attached: bool,
    /// Wear points a voxel of it takes before it breaks under a hits
    /// tool (one with `power`, `destruction.md` "Hits to break"): a hit
    /// adds the tool's power times its strength on the material's class,
    /// so a tool of power `p` breaks it in `ceil(toughness / p)` hits. At
    /// least 1 (the default: any hit breaks it). Force tools (blasts)
    /// never read it.
    pub toughness: u8,
}

impl MaterialPhysics {
    /// Air: blocks force, weighs nothing.
    pub const AIR: MaterialPhysics = MaterialPhysics {
        drain: 0.0,
        halo: VOXEL_M,
        brittleness: 0.0,
        decay_per_m: 0.0,
        noise: 0.0,
        grain: Grain::None,
        density: 0.0,
        debris: DebrisMode::Vanish,
        tool: None,
        chunk: (0.0, 1.0),
        chunk_fraction: 0.0,
        repose_deg: 0.0,
        cohesion_m: 0.0,
        supports: false,
        flows: false,
        foam_threshold: 0,
        foam_half_life: 0,
        porous: 0,
        cantilever_pieces: None,
        span_pieces: None,
        transmits: false,
        conducts: false,
        friction: None,
        restitution: None,
        fracture_cell_m: 0.0,
        fracture_weak: 1.0,
        mortar: false,
        replaceable: false,
        foliage_reach: 0,
        attached: false,
        toughness: 1,
    };

    /// A rigid, isotropic solid: `drain` force per
    /// metre, `decay` kept per metre, `density` kg/m^3. The other fields
    /// are set with the `with_*` builders.
    pub const fn solid(drain: f32, decay: f32, density: f32) -> Self {
        Self {
            drain,
            decay_per_m: decay,
            density,
            debris: DebrisMode::Rigid,
            supports: true,
            transmits: true,
            conducts: true,
            ..Self::AIR
        }
    }

    /// The same with piece load limits: `cantilever` pieces out
    /// past a support, `span` pieces between two.
    pub const fn with_piece_limits(mut self, cantilever: u8, span: u8) -> Self {
        self.cantilever_pieces = Some(cantilever);
        self.span_pieces = Some(span);
        self
    }

    /// The same with a damage halo of `halo` metres.
    pub const fn with_halo(mut self, halo: f32) -> Self {
        self.halo = halo;
        self
    }

    /// The same with `brittleness` and break `noise`.
    pub const fn with_feel(mut self, brittleness: f32, noise: f32) -> Self {
        self.brittleness = brittleness;
        self.noise = noise;
        self
    }

    /// The same with debris class `debris`.
    pub const fn with_debris(mut self, debris: DebrisMode) -> Self {
        self.debris = debris;
        self
    }

    /// The same as granular material with an angle of repose and a
    /// cohesion height.
    pub const fn granular(mut self, repose_deg: f32, cohesion_m: f32) -> Self {
        self.debris = DebrisMode::Granular;
        self.repose_deg = repose_deg;
        self.cohesion_m = cohesion_m;
        self
    }

    /// The same with an angle of repose for its rubble (rigid debris that
    /// comes to rest as a pile).
    pub const fn with_repose(mut self, repose_deg: f32) -> Self {
        self.repose_deg = repose_deg;
        self
    }

    /// The same with rigid chunk sizes: Rosin-Rammler `p80` metres and
    /// `spread`, and the share of the broken volume that becomes chunks.
    pub const fn with_chunks(mut self, p80: f32, spread: f32, fraction: f32) -> Self {
        self.chunk = (p80, spread);
        self.chunk_fraction = fraction;
        self
    }

    /// The same with grain cost factors along and across.
    pub const fn with_grain(mut self, along: f32, across: f32) -> Self {
        self.grain = Grain::Inferred { along, across };
        self
    }

    /// The same as foliage: vanishes, holds nothing up and passes no
    /// force on.
    pub const fn foliage(mut self) -> Self {
        self.debris = DebrisMode::Vanish;
        self.supports = false;
        self.conducts = false;
        self
    }

    /// The same, porous: absorbs `rate` fill units of the liquid per
    /// clock step per wet face.
    pub const fn porous(mut self, rate: u16) -> Self {
        self.porous = rate;
        self
    }

    /// The same as a liquid: carries force, never breaks, holds nothing,
    /// flows.
    pub const fn liquid(mut self) -> Self {
        self.debris = DebrisMode::Inert;
        self.supports = false;
        self.flows = true;
        self.foam_threshold = 200;
        self.foam_half_life = 20;
        self
    }

    /// The same with its own contact `friction` and `restitution`
    /// (otherwise the physics settings' apply).
    pub const fn with_contact(mut self, friction: f32, restitution: f32) -> Self {
        self.friction = Some(friction);
        self.restitution = Some(restitution);
        self
    }

    /// The same with Voronoi fracture cells of `cell_m` metres whose
    /// walls cost `weak` times the entry cost.
    pub const fn with_fracture(mut self, cell_m: f32, weak: f32) -> Self {
        self.fracture_cell_m = cell_m;
        self.fracture_weak = weak;
        self
    }

    /// The same as a joint material (mortar).
    pub const fn as_mortar(mut self) -> Self {
        self.mortar = true;
        self
    }

    /// The same as ground cover a placement builds over
    /// ([`MaterialPhysics::replaceable`]).
    pub const fn as_replaceable(mut self) -> Self {
        self.replaceable = true;
        self
    }

    /// The halo actually used: at least one voxel.
    pub fn halo_m(&self) -> f32 {
        self.halo.max(VOXEL_M)
    }

    /// Whether force can break it (it transmits and is not inert).
    pub fn breakable(&self) -> bool {
        self.transmits && self.debris != DebrisMode::Inert
    }

    /// The class whose strength a tool brings to it.
    pub const fn tool_class(&self) -> ToolClass {
        match self.tool {
            Some(c) => c,
            None => ToolClass::of_debris(self.debris),
        }
    }
}

impl Default for MaterialPhysics {
    /// A generic rock-like solid (what a material registered without
    /// thought behaves like): drain 4, 2000 kg/m^3.
    fn default() -> Self {
        Self::solid(4.0, 0.9, 2000.0).with_chunks(0.35, 1.2, 0.25)
    }
}
