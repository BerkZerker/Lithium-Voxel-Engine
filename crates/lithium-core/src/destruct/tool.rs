//! Force tools (`destruction.md` "Tools").
//!
//! A tool preset is data: force, directional bias, outward throw, a
//! strength per tool class, what its broken volume becomes ([`BrokenAs`]:
//! particles for a digging tool, rigid chunks for a blast) and, for a
//! hits tool, its power and how fast its wear fades
//! ([`ToolPreset::power`], `destruction.md` "Hits to break"); it fires
//! once per click. Presets live in a [`ToolRegistry`] that a game fills
//! with its own. What reaches the world is the integer [`ToolParams`]
//! block inside a [`DestroyCommand`]: a command is self-describing, so
//! replaying it needs no registry.

use glam::{IVec3, Vec3};

use super::DestroyCommand;
use super::fixed::{MAX_FORCE, Q10};
use super::material::ToolClass;
use crate::clock::STEPS_PER_SECOND;

/// 1.0 in the Q8 fields of [`ToolParams`].
pub const TOOL_ONE: u16 = 256;

/// Seconds a worn voxel keeps a wear stage without a hit before it
/// fades one, when a pack does not say (`tools.toml` `[wear] heal_s`).
pub const DEFAULT_HEAL_S: f32 = 2.0;

/// [`DEFAULT_HEAL_S`] in clock steps: the fade of a command that carries
/// none ([`ToolParams::ROUND`]).
const DEFAULT_FADE: u16 = (DEFAULT_HEAL_S * STEPS_PER_SECOND as f32) as u16;

/// What the voxels a tool breaks become (`destruction.md`, "Tools"). The
/// material an event only cuts loose (a piece nothing holds any more) is
/// not broken: it falls, slumps or vanishes by the connectivity rules
/// whatever this says.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BrokenAs {
    /// Removed from the world, shown as chips and dust of their materials
    /// (presentation only): a digging tool bites voxels out of the face
    /// instead of dropping rubble.
    #[default]
    Particles,
    /// Part of the broken volume becomes rigid debris chunks
    /// (Rosin-Rammler sizes, Voronoi cells; `destruction-math.md` §11)
    /// thrown by the tool's throw: a blast's rubble.
    Chunks,
}

impl BrokenAs {
    /// The name `tools.toml` uses.
    pub fn name(self) -> &'static str {
        match self {
            BrokenAs::Particles => "particles",
            BrokenAs::Chunks => "chunks",
        }
    }

    /// The value `tools.toml` names `name`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "particles" => Some(BrokenAs::Particles),
            "chunks" => Some(BrokenAs::Chunks),
            _ => None,
        }
    }
}

/// The integer tool parameters a destroy command carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ToolParams {
    /// Directional bias `b` in Q8: entering a voxel at angle `θ` to the
    /// tool direction costs `1 + b (1 - cos θ) / 2` times as much.
    pub bias: u16,
    /// Outward throw `γ` in Q8 for debris (0 for digging).
    pub throw: u16,
    /// Strength per tool class ([`ToolClass::index`]) in Q8; a
    /// material's drain is divided by its class's strength (a shovel
    /// reaches a quarter as far into rock as into sand, an axe four
    /// times as far into wood as into stone). Never 0.
    pub strength: [u16; ToolClass::COUNT],
    /// What the broken voxels become.
    pub broken: BrokenAs,
    /// Wear points one hit adds at full strength (0: a force tool, whose
    /// force decides what breaks at once). A hits tool's force sets the
    /// swing's area, the same in every material; a voxel breaks once its
    /// wear reaches its material's toughness.
    pub power: u8,
    /// Clock steps without a hit after which a worn voxel's wear fades by
    /// one stage (0: [`DEFAULT_HEAL_S`]; a hits tool always gives one).
    pub fade: u16,
}

impl ToolParams {
    /// No bias, no throw, full strength on everything, broken voxels as
    /// particles, a force tool.
    pub const ROUND: ToolParams = ToolParams {
        bias: 0,
        throw: 0,
        strength: [TOOL_ONE; ToolClass::COUNT],
        broken: BrokenAs::Particles,
        power: 0,
        fade: 0,
    };

    /// Whether every strength is positive and a hits tool's wear fades.
    pub fn is_valid(&self) -> bool {
        self.strength.iter().all(|&s| s > 0) && (self.power == 0 || self.fade != 0)
    }

    /// The clock steps a stage of this tool's wear lasts.
    pub fn fade_steps(&self) -> u16 {
        if self.fade == 0 {
            DEFAULT_FADE
        } else {
            self.fade
        }
    }

    /// Whether it wears voxels down hit by hit (it has a power).
    pub fn hits(&self) -> bool {
        self.power > 0
    }

    /// The wear points one hit adds to a material of tool class `class`:
    /// the power times the class's strength, rounded, at least 1.
    pub fn wear_per_hit(&self, class: ToolClass) -> u8 {
        let s = self.strength[class.index()] as u32;
        ((self.power as u32 * s + TOOL_ONE as u32 / 2) / TOOL_ONE as u32).clamp(1, 255) as u8
    }
}

/// A named tool: what the player picks and a game registers.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolPreset {
    /// Display and lookup name.
    pub name: String,
    /// Force in force units (one unit drains a metre of dirt).
    pub force: f32,
    /// Directional bias (0 round, 2 a forward cone, 8 a narrow bore).
    pub bias: f32,
    /// Outward throw of debris (0 digging, 1 a blast that throws its
    /// rubble out).
    pub throw: f32,
    /// Strength per tool class (1 full).
    pub strength: [f32; ToolClass::COUNT],
    /// What the voxels it breaks become (particles unless a game asks
    /// for chunks).
    pub broken: BrokenAs,
    /// Wear points per hit at full strength; 0 (the default) makes a
    /// force tool ([`ToolParams::power`]).
    pub power: u8,
    /// Seconds without a hit after which a worn voxel fades one stage.
    pub heal_s: f32,
    /// Seconds between hits while the button is held for continuous
    /// swinging; 0 (the default) hits once a press. Below
    /// `heal_s`, so a held chain's wear never fades between hits.
    pub swing_s: f32,
}

impl ToolPreset {
    /// A tool with full strength on every class, no throw, and broken
    /// voxels as particles.
    pub fn new(name: &str, force: f32, bias: f32) -> Self {
        Self {
            name: name.to_owned(),
            force,
            bias,
            throw: 0.0,
            strength: [1.0; ToolClass::COUNT],
            broken: BrokenAs::Particles,
            power: 0,
            heal_s: DEFAULT_HEAL_S,
            swing_s: 0.0,
        }
    }

    /// The integer parameters of this tool.
    pub fn params(&self) -> ToolParams {
        let q8 = |x: f32| (x.max(0.0) * TOOL_ONE as f32).round().min(u16::MAX as f32) as u16;
        ToolParams {
            bias: q8(self.bias),
            throw: q8(self.throw),
            strength: self.strength.map(|s| q8(s).max(1)),
            broken: self.broken,
            power: self.power,
            fade: (self.heal_s.max(0.0) * STEPS_PER_SECOND as f32)
                .round()
                .clamp(1.0, u16::MAX as f32) as u16,
        }
    }

    /// The destroy command this tool issues at level 0 voxel `origin`,
    /// aimed along `dir` (the view direction), with `force` force units
    /// (the preset's unless overridden by the player) and `seed` (the
    /// authority picks it; noise is a hash of the voxel and the seed).
    /// The command makes no debris objects until given serials
    /// ([`DestroyCommand::with_serial`]).
    pub fn command(&self, origin: IVec3, dir: Vec3, force: f32, seed: u32) -> DestroyCommand {
        DestroyCommand {
            origin,
            force: (force.clamp(0.0, MAX_FORCE) * Q10 as f32).round() as u32,
            dir: quantise_dir(dir),
            tool: self.params(),
            seed,
            serial: None,
        }
    }
}

/// A direction as integers of length about 4096 (zero stays zero).
pub fn quantise_dir(d: Vec3) -> IVec3 {
    let l = d.length();
    if !l.is_finite() || l < 1e-6 {
        return IVec3::ZERO;
    }
    (d / l * 4096.0).round().as_ivec3()
}

/// The tool presets a game offers, in display order (none by default: a
/// pack's `tools.toml` names them).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolRegistry {
    presets: Vec<ToolPreset>,
}

impl ToolRegistry {
    /// No presets (a pack's `tools.toml` fills them).
    pub fn empty() -> Self {
        Self {
            presets: Vec::new(),
        }
    }

    /// Add a preset (replacing one of the same name in place).
    pub fn register(&mut self, preset: ToolPreset) {
        match self.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(p) => *p = preset,
            None => self.presets.push(preset),
        }
    }

    /// The preset called `name`.
    pub fn get(&self, name: &str) -> Option<&ToolPreset> {
        self.presets.iter().find(|p| p.name == name)
    }

    /// Preset `i` in display order.
    pub fn at(&self, i: usize) -> Option<&ToolPreset> {
        self.presets.get(i)
    }

    /// Number of presets.
    pub fn len(&self) -> usize {
        self.presets.len()
    }

    /// True when there are none.
    pub fn is_empty(&self) -> bool {
        self.presets.is_empty()
    }

    /// Every preset in display order.
    pub fn iter(&self) -> impl Iterator<Item = &ToolPreset> {
        self.presets.iter()
    }
}
