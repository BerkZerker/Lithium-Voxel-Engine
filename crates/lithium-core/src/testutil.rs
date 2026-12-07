//! Test support for the workspace's tests (the `testutil` feature, and
//! this crate's own tests): the engine test palette worlds are built from
//! and its ids by name, and a small deterministic RNG.
//!
//! Engine code never names a material by id: a content pack's table
//! decides the ids. Tests need fixed ids so that their recorded hashes
//! hold, so they build their worlds from [`palette`], a table the engine
//! owns (`testutil/palette.toml`), and name its materials with the
//! constants in [`mat`].

use std::sync::OnceLock;

use crate::World;
use crate::config::WorldConfig;
use crate::materials::MaterialRegistry;

/// The engine test palette's frozen head (ids 0 to 70, air to
/// `torch_flame_core`) as `materials.toml` text, for test tables that
/// extend it: entries appended after it keep its ids, so it never grows
/// (the generator's test world appends its own materials from id 71 on,
/// and its golden chunk hashes hold those ids).
pub const PALETTE_TOML: &str = include_str!("testutil/palette.toml");

/// The rest of the engine test palette (ids 71 on: crystal, brick), the
/// example pack's later entries at the example pack's ids.
/// [`palette`] is [`PALETTE_TOML`] followed by this.
pub const PALETTE_TAIL_TOML: &str = include_str!("testutil/palette_tail.toml");

/// The engine test palette: generic materials (stone, dirt, grass, sand,
/// wood, leaves, water, glass, ember, torch, ...) at the ids
/// [`mat`] names, the same ids as the example pack's table.
pub fn palette() -> MaterialRegistry {
    static PALETTE: OnceLock<MaterialRegistry> = OnceLock::new();
    PALETTE
        .get_or_init(|| {
            MaterialRegistry::from_toml(&format!("{PALETTE_TOML}\n{PALETTE_TAIL_TOML}"))
                .expect("the test palette parses")
        })
        .clone()
}

/// [`World::new`] with the [`palette`] installed.
pub fn world(config: WorldConfig) -> World {
    let mut w = World::new(config);
    w.materials = palette();
    w
}

/// The id of material `name` in the [`palette`]; panics when it has none
/// (a test naming a material the palette lacks is a test bug).
pub fn id(name: &str) -> u8 {
    palette()
        .id_of(name)
        .unwrap_or_else(|| panic!("the test palette has no {name:?}"))
}

/// The [`palette`]'s ids, by material name.
pub mod mat {
    /// `stone`.
    pub const STONE: u8 = 1;
    /// `dirt`.
    pub const DIRT: u8 = 2;
    /// `grass`.
    pub const GRASS: u8 = 3;
    /// `sand`.
    pub const SAND: u8 = 4;
    /// `wood`.
    pub const WOOD: u8 = 5;
    /// `leaves`.
    pub const LEAVES: u8 = 6;
    /// `water`.
    pub const WATER: u8 = 7;
    /// `snow`.
    pub const SNOW: u8 = 8;
    /// `flower_red`.
    pub const FLOWER_RED: u8 = 9;
    /// `flower_yellow`.
    pub const FLOWER_YELLOW: u8 = 10;
    /// `gravel`.
    pub const GRAVEL: u8 = 11;
    /// `grass_blade`.
    pub const GRASS_BLADE: u8 = 12;
    /// `glow`.
    pub const GLOW: u8 = 13;
    /// `dark_leaves`.
    pub const DARK_LEAVES: u8 = 14;
    /// `grass_blade_light`.
    pub const GRASS_BLADE_LIGHT: u8 = 15;
    /// `dry_grass`.
    pub const DRY_GRASS: u8 = 16;
    /// `mushroom`.
    pub const MUSHROOM: u8 = 17;
    /// `mushroom_stem`.
    pub const MUSHROOM_STEM: u8 = 18;
    /// `bark`.
    pub const BARK: u8 = 19;
    /// `stone_cracked`.
    pub const STONE_CRACKED: u8 = 20;
    /// `stone_shattered`.
    pub const STONE_SHATTERED: u8 = 21;
    /// `dirt_loose`.
    pub const DIRT_LOOSE: u8 = 22;
    /// `grass_torn`.
    pub const GRASS_TORN: u8 = 23;
    /// `wood_dented`.
    pub const WOOD_DENTED: u8 = 24;
    /// `wood_split`.
    pub const WOOD_SPLIT: u8 = 25;
    /// `bark_stripped`.
    pub const BARK_STRIPPED: u8 = 26;
    /// `mortar`.
    pub const MORTAR: u8 = 27;
    /// `plank`.
    pub const PLANK: u8 = 28;
    /// `plank_split`.
    pub const PLANK_SPLIT: u8 = 29;
    /// `ember`.
    pub const EMBER: u8 = 30;
    /// `ember_dying`.
    pub const EMBER_DYING: u8 = 31;
    /// `ash`.
    pub const ASH: u8 = 32;
    /// `charcoal`.
    pub const CHARCOAL: u8 = 33;
    /// `sapling`.
    pub const SAPLING: u8 = 34;
    /// `sapling_1`.
    pub const SAPLING_1: u8 = 35;
    /// `sapling_2`.
    pub const SAPLING_2: u8 = 36;
    /// `glass`.
    pub const GLASS: u8 = 37;
    /// `ice`.
    pub const ICE: u8 = 38;
    /// `stained_glass_red`.
    pub const STAINED_GLASS_RED: u8 = 39;
    /// `stained_glass_green`.
    pub const STAINED_GLASS_GREEN: u8 = 40;
    /// `stained_glass_blue`.
    pub const STAINED_GLASS_BLUE: u8 = 41;
    /// `glow_red`.
    pub const GLOW_RED: u8 = 42;
    /// `glow_green`.
    pub const GLOW_GREEN: u8 = 43;
    /// `glow_blue`.
    pub const GLOW_BLUE: u8 = 44;
    /// `iron`.
    pub const IRON: u8 = 45;
    /// `gold`.
    pub const GOLD: u8 = 46;
    /// `copper`.
    pub const COPPER: u8 = 47;
    /// `polished_stone`.
    pub const POLISHED_STONE: u8 = 48;
    /// `limestone`.
    pub const LIMESTONE: u8 = 49;
    /// `grass_blade_dark`.
    pub const GRASS_BLADE_DARK: u8 = 50;
    /// `clover`.
    pub const CLOVER: u8 = 51;
    /// `flower_violet`.
    pub const FLOWER_VIOLET: u8 = 52;
    /// `flower_pink`.
    pub const FLOWER_PINK: u8 = 53;
    /// `flower_white`.
    pub const FLOWER_WHITE: u8 = 54;
    /// `flower_blue`.
    pub const FLOWER_BLUE: u8 = 55;
    /// `moss`.
    pub const MOSS: u8 = 56;
    /// `mud`.
    pub const MUD: u8 = 57;
    /// `turf_dry`.
    pub const TURF_DRY: u8 = 58;
    /// `sandstone`.
    pub const SANDSTONE: u8 = 59;
    /// `leaves_red`.
    pub const LEAVES_RED: u8 = 60;
    /// `leaves_orange`.
    pub const LEAVES_ORANGE: u8 = 61;
    /// `leaves_yellow`.
    pub const LEAVES_YELLOW: u8 = 62;
    /// `leaves_light`.
    pub const LEAVES_LIGHT: u8 = 63;
    /// `leaves_deep`.
    pub const LEAVES_DEEP: u8 = 64;
    /// `leaves_magenta`.
    pub const LEAVES_MAGENTA: u8 = 65;
    /// `needles`.
    pub const NEEDLES: u8 = 66;
    /// `bark_light`.
    pub const BARK_LIGHT: u8 = 67;
    /// `torch_wood`.
    pub const TORCH_WOOD: u8 = 68;
    /// `torch_flame`.
    pub const TORCH_FLAME: u8 = 69;
    /// `torch_flame_core`.
    pub const TORCH_FLAME_CORE: u8 = 70;
    /// `crystal` (the example pack's id).
    pub const CRYSTAL: u8 = 71;
    /// `brick` (the example pack's id).
    pub const BRICK: u8 = 72;
}

/// The tools the tests break with: the fixture's pickaxe and shovel
/// (`testutil/tools.toml`), and a blast and a bore the game's packs no
/// longer ship.
pub mod tools {
    use crate::destruct::{BrokenAs, ToolPreset, ToolRegistry};

    /// The fixture's pickaxe and shovel, in that order
    /// (`testutil/tools.toml`, the example pack's values).
    pub fn dig() -> ToolRegistry {
        crate::destruct::tools_from_toml(include_str!("testutil/tools.toml"))
            .expect("the test tools fixture parses (programmer invariant)")
            .0
    }

    /// The fixture's pickaxe.
    pub fn pickaxe() -> ToolPreset {
        dig()
            .get("pickaxe")
            .expect("the test tools fixture has a pickaxe")
            .clone()
    }

    /// A round blast that throws its rubble out (force 4, bias 0, throw
    /// 1, broken volume as chunks): the values of the cut explosive,
    /// which the destruction tests and their recorded numbers were built
    /// on.
    pub fn blast() -> ToolPreset {
        let mut t = ToolPreset::new("blast", 4.0, 0.0);
        t.throw = 1.0;
        t.broken = BrokenAs::Chunks;
        t
    }

    /// A narrow bore (force 1, bias 8): the values of the cut drill, a
    /// digging tool (broken volume as particles).
    pub fn bore() -> ToolPreset {
        ToolPreset::new("bore", 1.0, 8.0)
    }

    /// The four presets the destruction tests draw from, in the order
    /// their golden hashes were recorded with: [`dig`]'s pickaxe and
    /// shovel, then [`blast`] and [`bore`].
    pub fn registry() -> ToolRegistry {
        let mut r = dig();
        r.register(blast());
        r.register(bore());
        r
    }
}

#[cfg(test)]
pub(crate) use rng::Rng;

#[cfg(test)]
mod rng {
    use glam::Vec3;

    /// SplitMix64: tiny, fast, good enough for test data.
    pub(crate) struct Rng(pub u64);

    impl Rng {
        pub(crate) fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        /// Uniform in `[0, 1)`.
        pub(crate) fn f32(&mut self) -> f32 {
            (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
        }

        /// Uniform in `[lo, hi)`.
        pub(crate) fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.f32()
        }

        /// Uniform in `[lo, hi)` per component.
        pub(crate) fn vec3(&mut self, lo: Vec3, hi: Vec3) -> Vec3 {
            Vec3::new(
                self.range(lo.x, hi.x),
                self.range(lo.y, hi.y),
                self.range(lo.z, hi.z),
            )
        }

        /// Uniform unit vector.
        pub(crate) fn unit(&mut self) -> Vec3 {
            loop {
                let v = self.vec3(Vec3::splat(-1.0), Vec3::splat(1.0));
                let l = v.length_squared();
                if l > 1e-4 && l <= 1.0 {
                    return v / l.sqrt();
                }
            }
        }

        /// Uniform integer in `[0, n)`.
        pub(crate) fn below(&mut self, n: u32) -> u32 {
            (self.next_u64() % n as u64) as u32
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test tables append their own entries after `PALETTE_TOML` (the
    /// generator's test world from id 71 on): it must not grow.
    #[test]
    fn the_palette_head_is_frozen() {
        let head = MaterialRegistry::from_toml(PALETTE_TOML).expect("the head parses");
        let last = (0..=255u8).filter(|&i| head.name(i).is_some()).max();
        assert_eq!(last, Some(mat::TORCH_FLAME_CORE));
        assert_eq!(head.id_of("torch_flame_core"), Some(70));
    }

    #[test]
    fn every_id_names_its_material() {
        let p = palette();
        for (id, name) in [
            (mat::STONE, "stone"),
            (mat::DIRT, "dirt"),
            (mat::GRASS, "grass"),
            (mat::SAND, "sand"),
            (mat::WOOD, "wood"),
            (mat::LEAVES, "leaves"),
            (mat::WATER, "water"),
            (mat::SNOW, "snow"),
            (mat::FLOWER_RED, "flower_red"),
            (mat::FLOWER_YELLOW, "flower_yellow"),
            (mat::GRAVEL, "gravel"),
            (mat::GRASS_BLADE, "grass_blade"),
            (mat::GLOW, "glow"),
            (mat::DARK_LEAVES, "dark_leaves"),
            (mat::GRASS_BLADE_LIGHT, "grass_blade_light"),
            (mat::DRY_GRASS, "dry_grass"),
            (mat::MUSHROOM, "mushroom"),
            (mat::MUSHROOM_STEM, "mushroom_stem"),
            (mat::BARK, "bark"),
            (mat::STONE_CRACKED, "stone_cracked"),
            (mat::STONE_SHATTERED, "stone_shattered"),
            (mat::DIRT_LOOSE, "dirt_loose"),
            (mat::GRASS_TORN, "grass_torn"),
            (mat::WOOD_DENTED, "wood_dented"),
            (mat::WOOD_SPLIT, "wood_split"),
            (mat::BARK_STRIPPED, "bark_stripped"),
            (mat::MORTAR, "mortar"),
            (mat::PLANK, "plank"),
            (mat::PLANK_SPLIT, "plank_split"),
            (mat::EMBER, "ember"),
            (mat::EMBER_DYING, "ember_dying"),
            (mat::ASH, "ash"),
            (mat::CHARCOAL, "charcoal"),
            (mat::SAPLING, "sapling"),
            (mat::SAPLING_1, "sapling_1"),
            (mat::SAPLING_2, "sapling_2"),
            (mat::GLASS, "glass"),
            (mat::ICE, "ice"),
            (mat::STAINED_GLASS_RED, "stained_glass_red"),
            (mat::STAINED_GLASS_GREEN, "stained_glass_green"),
            (mat::STAINED_GLASS_BLUE, "stained_glass_blue"),
            (mat::GLOW_RED, "glow_red"),
            (mat::GLOW_GREEN, "glow_green"),
            (mat::GLOW_BLUE, "glow_blue"),
            (mat::IRON, "iron"),
            (mat::GOLD, "gold"),
            (mat::COPPER, "copper"),
            (mat::POLISHED_STONE, "polished_stone"),
            (mat::LIMESTONE, "limestone"),
            (mat::GRASS_BLADE_DARK, "grass_blade_dark"),
            (mat::CLOVER, "clover"),
            (mat::FLOWER_VIOLET, "flower_violet"),
            (mat::FLOWER_PINK, "flower_pink"),
            (mat::FLOWER_WHITE, "flower_white"),
            (mat::FLOWER_BLUE, "flower_blue"),
            (mat::MOSS, "moss"),
            (mat::MUD, "mud"),
            (mat::TURF_DRY, "turf_dry"),
            (mat::SANDSTONE, "sandstone"),
            (mat::LEAVES_RED, "leaves_red"),
            (mat::LEAVES_ORANGE, "leaves_orange"),
            (mat::LEAVES_YELLOW, "leaves_yellow"),
            (mat::LEAVES_LIGHT, "leaves_light"),
            (mat::LEAVES_DEEP, "leaves_deep"),
            (mat::LEAVES_MAGENTA, "leaves_magenta"),
            (mat::NEEDLES, "needles"),
            (mat::BARK_LIGHT, "bark_light"),
            (mat::TORCH_WOOD, "torch_wood"),
            (mat::TORCH_FLAME, "torch_flame"),
            (mat::TORCH_FLAME_CORE, "torch_flame_core"),
            (mat::CRYSTAL, "crystal"),
            (mat::BRICK, "brick"),
        ] {
            assert_eq!(p.id_of(name), Some(id), "{name}");
        }
    }
}
