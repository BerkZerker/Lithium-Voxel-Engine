//! The particles' content settings (`particles.toml`;
//! `docs/systems/destruction.md`, "Falling remnants"): caps, how remnants
//! are thrown and what they stamp on landing, how leaves shed and fall,
//! how much dust impacts raise. Presentation only, except the deposit
//! table, which names what the client asks the world to stamp (through
//! `CommandKind::Deposit`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The example pack's file ([`ParticleSettings::default_toml`]).
const DEFAULT_TOML: &str = r#"# Particles (docs/systems/destruction.md "Falling remnants"):
# presentation only, never saved or replayed, except the deposit table:
# what a landed remnant asks the world to stamp.

# Most voxel particles at once (remnants, leaves, dust; at most 4096);
# past it the oldest are recycled. Water spray has its own cap.
cap = 4096

# Voxels a blast or a burn-out cut loose, falling as spinning cubes.
[remnants]
max_per_event = 1024   # past it a share falls, the rest vanish
throw_m_s = 3.0        # launch speed per force unit of a throwing blast (throw 1)
max_throw_m_s = 9.0
spin_rad_s = 8.0
bounce = 0.3           # share of the speed a bounce keeps
rest_s = 3.0           # seconds a landed remnant lies
life_s = 12.0          # seconds a remnant flies at most

# A landed remnant of these materials stamps the named one; the others
# lie and vanish.
[remnants.deposit]
stone = "gravel"
stone_cracked = "gravel"
stone_shattered = "gravel"
limestone = "gravel"
sandstone = "sand"
sand = "sand"
gravel = "gravel"
dirt = "dirt"
dirt_loose = "dirt"
mortar = "gravel"
polished_stone = "gravel"

# Leaves shed by the wind from canopies near the camera.
[leaves]
probes_per_s = 20000.0      # voxels probed for a leaf over air, at the reference wind
reference_wind_m_s = 6.0
min_wind_m_s = 1.0          # calmer: no leaf falls
radius_m = 20.0             # probed box around the camera
below_m = 4.0
above_m = 24.0
size_vox = [2.5, 4.0]       # leaf edge range
fall_m_s = 0.7              # fall speed in still air
drift = 0.6                 # share of the wind a leaf rides
flutter_rad_s = 4.0
life_s = 20.0
rest_s = 4.0
max = 400
detached_share = 1.0        # share of detached foliage voxels that fall as a leaf (1.0 = all)
shake_columns = 40          # columns probed for a leaf to shake loose when a tool strikes tree wood
shake_radius_m = 2.0        # around the hit
shake_up_m = 4.0            # walked up from the hit

# Dust from hard impacts of debris and from blasts.
[dust]
per_impact = 6
min_impact_m_s = 2.0
per_blast = 48
size_vox = 0.75
life_s = 1.5
speed_m_s = 1.5
color = [0.45, 0.32, 0.22]   # sRGB of dust off an unknown material (warm soil)

# Chips a digging tool knocks out of the face (tools.toml broken =
# "particles"): small tumbling cubes of the broken materials, thrown back
# toward the tool, that lie a moment and vanish (they never land as
# voxels; the voxels are gone).
[chips]
per_event = 48              # chips per hit at most (fewer when it broke fewer voxels)
size_vox = [0.35, 0.8]      # chip edge range, voxels
speed_m_s = 2.5             # launch speed out of the face
spread = 0.6                # sideways share of the launch
spin_rad_s = 12.0
bounce = 0.3
rest_s = 0.8                # seconds a landed chip lies
life_s = 3.0                # seconds a chip flies at most
dust = 10                   # dust puffs per hit

# Steam over reactions (docs/systems/heat.md): puffs that rise from a
# voxel a reaction row with `emit = "steam"` changed.
[steam]
per_reaction = 3
size_vox = 1.5
life_s = 1.2
rise_m_s = 0.8
color = [0.92, 0.93, 0.95]
"#;

/// Hard cap of the voxel particles (remnants, leaves, dust) whatever a
/// pack asks for: what the particle pass is sized for.
pub const MAX_PARTICLES: u32 = 4096;

/// Falling remnants (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemnantSettings {
    /// Most remnant voxels one event drops as particles; past it a
    /// hashed share of them falls and the rest vanish.
    pub max_per_event: u32,
    /// Launch speed per force unit of a tool with throw 1, m/s.
    pub throw_m_s: f32,
    /// Fastest launch, m/s.
    pub max_throw_m_s: f32,
    /// Largest spin, radians per second.
    pub spin_rad_s: f32,
    /// Share of the speed kept by a bounce (0..1).
    pub bounce: f32,
    /// Seconds a landed remnant lies before it vanishes.
    pub rest_s: f32,
    /// Seconds a remnant flies at most.
    pub life_s: f32,
    /// What a landed remnant of a material stamps into the world, by
    /// name (`material = "deposit"`). Materials not listed vanish.
    pub deposit: BTreeMap<String, String>,
}

/// Falling leaves (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeafSettings {
    /// Voxels probed per second for a leaf with air below it, at the
    /// reference wind (more in stronger wind, up to three times).
    pub probes_per_s: f32,
    /// Wind of the probe rate above, m/s.
    pub reference_wind_m_s: f32,
    /// Below this wind no leaf falls, m/s.
    pub min_wind_m_s: f32,
    /// Probed box around the camera: half its width, metres.
    pub radius_m: f32,
    /// Probed box: metres below the camera.
    pub below_m: f32,
    /// Probed box: metres above the camera.
    pub above_m: f32,
    /// Leaf edge range, voxels.
    pub size_vox: [f32; 2],
    /// Speed a leaf falls at in still air, m/s.
    pub fall_m_s: f32,
    /// Share of the wind's speed a leaf rides (0..1).
    pub drift: f32,
    /// How fast a leaf turns, radians per second.
    pub flutter_rad_s: f32,
    /// Seconds a leaf flies at most.
    pub life_s: f32,
    /// Seconds a landed leaf lies.
    pub rest_s: f32,
    /// Most leaves at once.
    pub max: u32,
    /// Share of detached foliage voxels (leaves no wood holds any more,
    /// `lithium_core::foliage`) that fall as a leaf, in `0..=1` (default 1.0).
    /// The world lets them go at a rate the particle cap sustains
    /// (`FoliageBudget`); not counted against [`Self::max`] (the global cap
    /// holds).
    #[serde(default = "default_detached_share")]
    pub detached_share: f32,
    /// Columns probed for a leaf to shake loose when a tool strikes tree
    /// wood (0: none). Each walks up from a point within
    /// [`Self::shake_radius_m`] of the hit for [`Self::shake_up_m`] to
    /// the first leaf over air and drops a plate from under it; the
    /// world keeps the leaf.
    #[serde(default)]
    pub shake_columns: u32,
    /// Shaken columns: farthest from the hit, metres.
    #[serde(default)]
    pub shake_radius_m: f32,
    /// Shaken columns: metres walked up from the hit (at most 16).
    #[serde(default)]
    pub shake_up_m: f32,
}

fn default_detached_share() -> f32 {
    1.0
}

/// Dust from impacts and blasts (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DustSettings {
    /// Puffs per hard impact of a debris object.
    pub per_impact: u32,
    /// Slowest impact that raises dust, m/s.
    pub min_impact_m_s: f32,
    /// Puffs per blast (an event that throws its remnants).
    pub per_blast: u32,
    /// Puff edge, voxels.
    pub size_vox: f32,
    /// Seconds a puff lives.
    pub life_s: f32,
    /// Launch speed, m/s.
    pub speed_m_s: f32,
    /// sRGB colour of dust off a material the table does not know (an
    /// impact without a struck voxel); other dust takes the struck
    /// material's colour.
    pub color: [f32; 3],
}

/// Chips a digging tool knocks out (`tools.toml` `broken = "particles"`,
/// `lithium_core::observe::ChipBatch`): tumbling cubes of the broken
/// materials thrown back toward the tool, and a few dust puffs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChipSettings {
    /// Most chips per event (fewer when it broke fewer voxels).
    pub per_event: u32,
    /// Chip edge range, voxels.
    pub size_vox: [f32; 2],
    /// Launch speed out of the face, m/s.
    pub speed_m_s: f32,
    /// Sideways share of the launch (0: straight back along the tool).
    pub spread: f32,
    /// Largest spin, radians per second.
    pub spin_rad_s: f32,
    /// Share of the speed kept by a bounce (0..1).
    pub bounce: f32,
    /// Seconds a landed chip lies before it vanishes.
    pub rest_s: f32,
    /// Seconds a chip flies at most.
    pub life_s: f32,
    /// Dust puffs per event (the `[dust]` puff, in the chips' colours).
    pub dust: u32,
}

impl Default for ChipSettings {
    fn default() -> Self {
        Self {
            per_event: 48,
            size_vox: [0.35, 0.8],
            speed_m_s: 2.5,
            spread: 0.6,
            spin_rad_s: 12.0,
            bounce: 0.3,
            rest_s: 0.8,
            life_s: 3.0,
            dust: 10,
        }
    }
}

/// Steam over reactions (`docs/systems/heat.md` §6): puffs that rise and
/// fade.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteamSettings {
    /// Puffs per reacting voxel.
    pub per_reaction: u32,
    /// Puff edge, voxels.
    pub size_vox: f32,
    /// Seconds a puff lives.
    pub life_s: f32,
    /// Rising speed, m/s.
    pub rise_m_s: f32,
    /// sRGB colour.
    pub color: [f32; 3],
}

impl Default for SteamSettings {
    fn default() -> Self {
        Self {
            per_reaction: 3,
            size_vox: 1.5,
            life_s: 1.2,
            rise_m_s: 0.8,
            color: [0.92, 0.93, 0.95],
        }
    }
}

/// The particle settings of a content pack (`particles.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticleSettings {
    /// Most voxel particles at once (at most [`MAX_PARTICLES`]); past it
    /// the oldest are recycled.
    pub cap: u32,
    /// Falling remnants.
    pub remnants: RemnantSettings,
    /// Falling leaves.
    pub leaves: LeafSettings,
    /// Dust.
    pub dust: DustSettings,
    /// A digging tool's chips (the defaults when absent).
    #[serde(default)]
    pub chips: ChipSettings,
    /// Steam over reactions (the defaults when absent).
    #[serde(default)]
    pub steam: SteamSettings,
}

impl Default for ParticleSettings {
    fn default() -> Self {
        let deposit = [
            ("stone", "gravel"),
            ("stone_cracked", "gravel"),
            ("stone_shattered", "gravel"),
            ("limestone", "gravel"),
            ("sandstone", "sand"),
            ("sand", "sand"),
            ("gravel", "gravel"),
            ("dirt", "dirt"),
            ("dirt_loose", "dirt"),
            ("mortar", "gravel"),
            ("polished_stone", "gravel"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
        Self {
            cap: MAX_PARTICLES,
            remnants: RemnantSettings {
                max_per_event: 1024,
                throw_m_s: 3.0,
                max_throw_m_s: 9.0,
                spin_rad_s: 8.0,
                bounce: 0.3,
                rest_s: 3.0,
                life_s: 12.0,
                deposit,
            },
            leaves: LeafSettings {
                probes_per_s: 20000.0,
                reference_wind_m_s: 6.0,
                min_wind_m_s: 1.0,
                radius_m: 20.0,
                below_m: 4.0,
                above_m: 24.0,
                size_vox: [2.5, 4.0],
                fall_m_s: 0.7,
                drift: 0.6,
                flutter_rad_s: 4.0,
                life_s: 20.0,
                rest_s: 4.0,
                max: 400,
                detached_share: default_detached_share(),
                shake_columns: 40,
                shake_radius_m: 2.0,
                shake_up_m: 4.0,
            },
            dust: DustSettings {
                per_impact: 6,
                min_impact_m_s: 2.0,
                per_blast: 48,
                size_vox: 0.75,
                life_s: 1.5,
                speed_m_s: 1.5,
                color: [0.45, 0.32, 0.22],
            },
            chips: ChipSettings::default(),
            steam: SteamSettings::default(),
        }
    }
}

/// Why `particles.toml` was refused.
#[derive(Debug, Error)]
pub enum ParticleFileError {
    /// Not valid TOML for the settings.
    #[error("parse error: {0}")]
    Parse(#[from] toml::de::Error),
    /// A value out of range.
    #[error("{0}")]
    Invalid(String),
}

impl ParticleSettings {
    /// Parse and check `particles.toml`.
    pub fn from_toml(text: &str) -> Result<Self, ParticleFileError> {
        let s: Self = toml::from_str(text)?;
        if let Some(p) = s.problem() {
            return Err(ParticleFileError::Invalid(p));
        }
        Ok(s)
    }

    /// What is out of range, if anything.
    pub fn problem(&self) -> Option<String> {
        let r = &self.remnants;
        let l = &self.leaves;
        let d = &self.dust;
        let c = &self.chips;
        let finite = [
            c.speed_m_s,
            c.spread,
            c.spin_rad_s,
            c.rest_s,
            c.life_s,
            r.throw_m_s,
            r.max_throw_m_s,
            r.spin_rad_s,
            r.rest_s,
            r.life_s,
            l.probes_per_s,
            l.reference_wind_m_s,
            l.min_wind_m_s,
            l.radius_m,
            l.below_m,
            l.above_m,
            l.fall_m_s,
            l.flutter_rad_s,
            l.life_s,
            l.rest_s,
            l.shake_radius_m,
            l.shake_up_m,
            d.min_impact_m_s,
            d.life_s,
            d.speed_m_s,
        ];
        if !finite.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return Some("speeds, times and distances must be finite and not negative".into());
        }
        if !(1..=MAX_PARTICLES).contains(&self.cap) {
            return Some(format!("cap must be in 1..={MAX_PARTICLES}"));
        }
        if !(0.0..=1.0).contains(&r.bounce)
            || !(0.0..=1.0).contains(&l.drift)
            || !(0.0..=1.0).contains(&l.detached_share)
        {
            return Some("bounce, drift and detached_share must be in 0..=1".into());
        }
        if l.reference_wind_m_s <= 0.0 || l.radius_m > 128.0 || l.probes_per_s > 1.0e6 {
            return Some(
                "leaves: reference wind must be positive, radius at most 128 m, probes at most 1e6/s"
                    .into(),
            );
        }
        if l.shake_columns > 4096 || l.shake_radius_m > 16.0 || l.shake_up_m > 16.0 {
            return Some(
                "leaves: shake_columns at most 4096, shake_radius_m and shake_up_m at most 16 m"
                    .into(),
            );
        }
        let sizes_ok = |s: f32| s.is_finite() && (1.0 / 32.0..=8.0).contains(&s);
        if !sizes_ok(l.size_vox[0]) || !sizes_ok(l.size_vox[1]) || l.size_vox[0] > l.size_vox[1] {
            return Some("leaves: size_vox must be an ascending range in 1/32..=8".into());
        }
        if !d.color.iter().all(|c| (0.0..=1.0).contains(c)) {
            return Some("dust: color must be sRGB in 0..=1".into());
        }
        if !sizes_ok(d.size_vox) {
            return Some("dust: size_vox must be in 1/32..=8".into());
        }
        if !sizes_ok(c.size_vox[0]) || !sizes_ok(c.size_vox[1]) || c.size_vox[0] > c.size_vox[1] {
            return Some("chips: size_vox must be an ascending range in 1/32..=8".into());
        }
        if !(0.0..=1.0).contains(&c.bounce) || c.per_event > 1024 || c.dust > 256 {
            return Some(
                "chips: bounce in 0..=1, at most 1024 chips and 256 dust puffs per event".into(),
            );
        }
        if d.per_impact > 64 || d.per_blast > 1024 || r.max_per_event > MAX_PARTICLES {
            return Some(format!(
                "dust: at most 64 per impact and 1024 per blast; remnants: at most {MAX_PARTICLES} per event"
            ));
        }
        None
    }

    /// The first material name the deposit table uses that `materials`
    /// lacks.
    pub fn unknown_material(&self, materials: &lithium_core::MaterialRegistry) -> Option<String> {
        self.remnants
            .deposit
            .iter()
            .flat_map(|(a, b)| [a, b])
            .find(|n| materials.id_of(n).is_none())
            .cloned()
    }

    /// The settings as `particles.toml` text (no comments).
    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("particle settings serialise")
    }

    /// The example pack's `particles.toml`: the defaults, with comments.
    pub fn default_toml() -> String {
        DEFAULT_TOML.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_round_trip_and_are_valid() {
        let d = ParticleSettings::default();
        assert_eq!(d.problem(), None);
        assert_eq!(ParticleSettings::from_toml(&d.to_toml()).unwrap(), d);
        assert_eq!(
            ParticleSettings::from_toml(&ParticleSettings::default_toml()).unwrap(),
            d
        );
        let mut bad = d.clone();
        bad.cap = MAX_PARTICLES + 1;
        assert!(bad.problem().is_some());
        let mut bad = d;
        bad.leaves.size_vox = [3.0, 2.0];
        assert!(bad.problem().is_some());
    }
}
