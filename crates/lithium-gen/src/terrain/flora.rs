//! Grass blades, flowers, the understorey, small rocks and mushrooms: the
//! micro detail on the surface.
//!
//! Blades are one voxel wide and 4-20 tall in meadows, coloured by a
//! ramp from a dark base to a light tip, combed 1-2 voxels along a slowly
//! turning wind; a blade's height is a low-frequency noise (short
//! meadows, tall grass patches) plus a per-blade spread over most of the
//! biome's range, and taller blades are sparser. Flowers stand
//! on stalks with heads of 1-4 voxels in the biome's colours; clover and
//! low herbs fill the gaps between blades; dry biomes mix straw blades
//! and tufts of tall straw. The biome of each column (`biomes` stage)
//! supplies densities, heights and materials; without one a plain meadow
//! grows (the stage's own `meadow_*` materials, [`FloraMaterials`]).

use glam::IVec3;
use lithium_core::MaterialRegistry;
use lithium_core::materials::AIR;

use super::biomes::{BiomeTable, MAX_FLOWERS};
use super::columns::{Column, ColumnGrid, MARGIN};
use super::config::FloraConfig;
use super::strata::StrataParams;
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, unit};
use crate::registry::{GenError, resolve_material};

mod blade;
mod coarse;
pub use blade::{Blade, blade_at};
use coarse::{place_coarse, place_coarse_reeds};

pub(crate) const BLADE_SALT: u32 = 0x6A09_E667;
pub(crate) const ROCK_SALT: u32 = 0xBB67_AE85;
pub(crate) const MUSHROOM_SALT: u32 = 0x7137_449A;
pub(crate) const TUFT_SALT: u32 = 0x1F83_D9AB;
pub(crate) const REED_SALT: u32 = 0x8E3C_5B2F;
/// Not in `terrain::SALTS`: it equals `raster::CLUMP_SALT` (leaf clumps,
/// harmless: the two never pick the same thing), and changing it would
/// change every coarse level's grass colour.
pub(crate) const COARSE_SALT: u32 = 0x510E_527F;
pub(crate) const COARSE_REED_SALT: u32 = 0xCBBB_9D5D;

/// Tallest blade in LOD 0 voxels (a reed), flower heads included.
pub const MAX_BLADE: i32 = 25;
/// Largest horizontal bend of a blade tip in LOD 0 voxels (per axis).
pub const MAX_LEAN: i32 = 2;
/// Tallest understorey sprig ([`blade_at`]'s clover), LOD 0 voxels.
const SPRIG_MAX: i32 = 2;
/// Finest-to-coarsest levels that get grass and ground cover by default
/// (`FloraConfig::blade_lods` can make it 2).
pub const MAX_FLORA_LOD: u8 = 1;
/// Picks the level 1 blade a level 2 column draws.
const LOD2_SALT: u32 = 0xA54F_F53A;
/// Tallest flora above the surface, in metres. Used to decide a chunk is
/// empty.
pub const FLORA_MAX_HEIGHT_M: f32 = 1.65;

const _: () = assert!(MAX_LEAN < MARGIN);

/// [`FloraConfig`]'s materials resolved against a pack's table: the
/// plain meadow of columns without a biome, the pebbles and the
/// mushrooms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FloraMaterials {
    /// The meadow's blade ramp, base to tip.
    pub ramp: [u8; 3],
    /// The meadow's flower heads (`flower_count` used).
    pub flowers: [u8; MAX_FLOWERS],
    /// Meadow flowers in use.
    pub flower_count: usize,
    /// The meadow's dry blades.
    pub dry: u8,
    /// The two pebble materials.
    pub pebbles: [u8; 2],
    /// The mushroom's cap.
    pub cap: u8,
    /// The mushroom's stem.
    pub stem: u8,
}

impl FloraMaterials {
    /// Resolve `config`'s names in `materials`.
    pub fn resolve(config: &FloraConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let id = |name: &str| resolve_material(materials, "flora", name);
        if config.meadow_flowers.len() > MAX_FLOWERS {
            return Err(GenError::Invalid {
                stage: "flora".into(),
                reason: format!("at most {MAX_FLOWERS} meadow flowers"),
            });
        }
        let mut flowers = [0; MAX_FLOWERS];
        for (slot, name) in flowers.iter_mut().zip(&config.meadow_flowers) {
            *slot = id(name)?;
        }
        Ok(Self {
            ramp: [
                id(&config.meadow_ramp[0])?,
                id(&config.meadow_ramp[1])?,
                id(&config.meadow_ramp[2])?,
            ],
            flowers,
            flower_count: config.meadow_flowers.len(),
            dry: id(&config.meadow_dry)?,
            pebbles: [id(&config.pebbles[0])?, id(&config.pebbles[1])?],
            cap: id(&config.mushroom_cap)?,
            stem: id(&config.mushroom_stem)?,
        })
    }

    /// Every material the flora writes outside a biome's.
    pub fn ids(&self) -> impl Iterator<Item = u8> + '_ {
        self.ramp
            .into_iter()
            .chain(self.flowers[..self.flower_count].iter().copied())
            .chain([
                self.dry,
                self.pebbles[0],
                self.pebbles[1],
                self.cap,
                self.stem,
            ])
    }
}

/// Global y of the top solid voxel of a column of height `h` at voxel size `vs`.
#[inline]
pub fn top_voxel(h: f32, vs: f32) -> i32 {
    (h / vs - 0.5).ceil() as i32 - 1
}

/// Set chunk-local `p` to `m` if it is inside the chunk and air or one
/// of the `soft` flora materials (what rocks and mushrooms push aside).
#[inline]
fn set_over_grass(out: &mut ChunkBuilder, p: IVec3, m: u8, soft: &[u8]) {
    if ChunkBuilder::in_bounds(p) {
        let old = out.get(p.x as u32, p.y as u32, p.z as u32);
        if old == AIR || soft.contains(&old) {
            out.set(p.x as u32, p.y as u32, p.z as u32, m);
        }
    }
}

/// A small rock of 1-3 voxels (plus sometimes one on top) on column
/// `(gx, gz)`, as offsets from the voxel above the surface: an irregular
/// blob from the hash's bits. Most on scree, few on the beach, some on
/// soil, subsoil and grassy ground (the strata's roles).
fn rock_at(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    cx: &FloraCx<'_>,
) -> Option<(u8, [Option<IVec3>; 4])> {
    if col.strata.banded {
        return None;
    }
    let s = col.strata.surface;
    let p = if cx.strata.is_scree(s) {
        0.012
    } else if cx.strata.is_beach(s) {
        0.002
    } else if col.grass > 0.0 || cx.strata.is_subsoil(s) {
        0.003 * (1.0 + col.flora.dry)
    } else {
        return None;
    };
    let h = hash2(seed ^ ROCK_SALT, gx, gz);
    if unit(h) >= p {
        return None;
    }
    let m = cx.mats.pebbles[(h & 1) as usize];
    const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
    let mut v = [Some(IVec3::ZERO), None, None, None];
    // One or two neighbours, then sometimes a voxel on top.
    let a = SIDES[((h >> 1) & 3) as usize];
    v[1] = (h & 0x20 != 0).then_some(a);
    let b = SIDES[((h >> 6) & 3) as usize];
    v[2] = (h & 0x100 != 0 && b != a).then_some(b);
    v[3] = (h & 0x600 == 0x600).then_some(IVec3::Y);
    Some((m, v))
}

/// A mushroom on column `(gx, gz)`: stem height (1-2 voxels) and whether
/// its 3x3 cap is round (corners dropped). Mushrooms grow in patches on
/// the forest floor (the biome's mushroom density times the forest
/// density and the patch noise).
fn mushroom_at(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    strata: &StrataParams,
) -> Option<(i32, bool)> {
    if col.grass <= 0.0 && !strata.is_subsoil(col.strata.surface) {
        return None;
    }
    let f = col.flora.forest;
    let p = 0.004 * col.flora.mushrooms * f * f * ((col.patch + 0.1) * 2.5).clamp(0.0, 1.0);
    let h = hash2(seed ^ MUSHROOM_SALT, gx, gz);
    (unit(h) < p).then_some((1 + (h & 1) as i32, h & 2 != 0))
}

/// What the flora writes into one chunk: the column grid, the seed, the
/// level, the grass style, the biomes and the flora materials rocks and
/// mushrooms may replace.
#[derive(Debug, Clone, Copy)]
pub struct FloraCx<'a> {
    /// The chunk's columns.
    pub cols: &'a ColumnGrid,
    /// Placement seed.
    pub seed: u32,
    /// Level of detail.
    pub lod: u8,
    /// The chunk's min voxel.
    pub base: IVec3,
    /// Voxel size, metres.
    pub vs: f32,
    /// The biome table the columns index (`None`: plain meadow).
    pub biomes: Option<&'a BiomeTable>,
    /// Flora materials a rock or mushroom may replace.
    pub soft: &'a [u8],
    /// Levels 2+: how much a turf column's grass density counts as cover
    /// when none of its samples grows a blade (`place_coarse`,
    /// `FloraConfig::coarse_hide_permille` / 1000).
    pub coarse_hide: f32,
    /// The coarsest level with blades (1 or 2, `FloraConfig::blade_lods`).
    pub blade_lods: u8,
    /// Levels without blades: how much the neighbours' grass counts for a
    /// bare column (`FloraConfig::coarse_bare_permille` / 1000).
    pub coarse_bare: f32,
    /// The stage's materials.
    pub mats: &'a FloraMaterials,
    /// The strata's roles (what surface is scree, beach, subsoil).
    pub strata: &'a StrataParams,
}

/// Write grass, flowers, the understorey, reeds, rocks and mushrooms for
/// one chunk. LOD 0 gets everything; LOD 1 gets blades merged from the
/// 2x2 LOD 0 columns under each coarse column (any-rule); coarser levels
/// get no grass blades (see [`MAX_FLORA_LOD`]) but keep their colour: the
/// ground voxel takes a blade's (`place_coarse`); reeds stand there at
/// the density that keeps a reed bed's cover (`place_coarse_reeds`).
pub fn place(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    match cx.lod {
        0 => place_lod0(cx, out),
        1 => place_lod1(cx, out),
        2 if cx.blade_lods >= 2 => place_lod2(cx, out),
        _ => {
            place_coarse(cx, out);
            place_coarse_reeds(cx, out);
        }
    }
}

/// The blade LOD 1 draws on its column `(gx, gz)`: the tallest of the 2x2
/// LOD 0 blades under it at half height and lean, with the first flower
/// head among them (any-rule).
fn lod1_blade(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    biomes: Option<&BiomeTable>,
    meadow: &FloraMaterials,
) -> Option<Blade> {
    let mut tallest: Option<Blade> = None;
    let mut flower = None;
    for i in 0..4 {
        if let Some(b) = blade_at(
            seed,
            2 * gx + (i & 1),
            2 * gz + (i >> 1),
            col,
            biomes,
            meadow,
        ) {
            if tallest.is_none_or(|t| b.height > t.height) {
                tallest = Some(b);
            }
            flower = flower.or(b.flower);
        }
    }
    let t = tallest?;
    Some(Blade {
        height: (t.height + 1) / 2,
        lean: t.lean / 2,
        ramp: t.ramp,
        flower,
        head: 0,
    })
}

/// The blade level 2 draws on its column `(gx, gz)` (`blade_lods` 2): one
/// of the 2x2 level 1 blades under it, picked by a hash, at half height
/// and lean. A sample, not the any-rule: level 1's cover per column, so
/// its side area per unit of ground, what a grazing view sees, stays.
fn lod2_blade(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    biomes: Option<&BiomeTable>,
    meadow: &FloraMaterials,
) -> Option<Blade> {
    let i = hash2(seed ^ LOD2_SALT, gx, gz) as i32 & 3;
    let t = lod1_blade(
        seed,
        2 * gx + (i & 1),
        2 * gz + (i >> 1),
        col,
        biomes,
        meadow,
    )?;
    Some(Blade {
        height: (t.height + 1) / 2,
        lean: t.lean / 2,
        ..t
    })
}

fn place_lod2(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    let (cols, seed, base, vs) = (cx.cols, cx.seed, cx.base, cx.vs);
    for lz in 0..64 {
        for lx in 0..64 {
            let col = cols.at(lx, lz);
            let (gx, gz) = (base.x + lx, base.z + lz);
            let Some(b) = lod2_blade(seed, gx, gz, col, cx.biomes, cx.mats) else {
                continue;
            };
            let top = top_voxel(col.h, vs) - base.y;
            for k in 0..b.height {
                out.set_if_air(IVec3::new(lx, top + 1 + k, lz), b.material_at(k));
            }
        }
    }
}

fn place_lod0(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    let (cols, seed, base, vs) = (cx.cols, cx.seed, cx.base, cx.vs);
    // Blades from up to MAX_LEAN columns outside lean into the chunk
    // (a flower head reaches one more).
    for lz in -MAX_LEAN - 1..64 + MAX_LEAN {
        for lx in -MAX_LEAN - 1..64 + MAX_LEAN {
            let col = cols.at(lx, lz);
            let (gx, gz) = (base.x + lx, base.z + lz);
            let top = top_voxel(col.h, vs) - base.y;
            if !(-MAX_BLADE - 1..=64).contains(&top) {
                continue;
            }
            let ground = IVec3::new(lx, top + 1, lz);
            if let Some((m, voxels)) = rock_at(seed, gx, gz, col, cx) {
                for d in voxels.into_iter().flatten() {
                    set_over_grass(out, ground + d, m, cx.soft);
                }
            }
            if let Some((stem, round)) = mushroom_at(seed, gx, gz, col, cx.strata) {
                for k in 0..stem {
                    set_over_grass(out, ground + IVec3::Y * k, cx.mats.stem, cx.soft);
                }
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        if round && dx != 0 && dz != 0 {
                            continue;
                        }
                        set_over_grass(
                            out,
                            ground + IVec3::new(dx, stem, dz),
                            cx.mats.cap,
                            cx.soft,
                        );
                    }
                }
            }
            let Some(b) = blade_at(seed, gx, gz, col, cx.biomes, cx.mats) else {
                continue;
            };
            b.voxels(|o, m| {
                out.set_if_air(ground + o, m);
            });
        }
    }
}

fn place_lod1(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    let (cols, seed, base, vs) = (cx.cols, cx.seed, cx.base, cx.vs);
    // A coarse blade leans at most one voxel (half the LOD 0 lean).
    for lz in -1..65 {
        for lx in -1..65 {
            let col = cols.at(lx, lz);
            let (gx, gz) = (base.x + lx, base.z + lz);
            let Some(b) = lod1_blade(seed, gx, gz, col, cx.biomes, cx.mats) else {
                continue;
            };
            let top = top_voxel(col.h, vs) - base.y;
            for k in 0..b.height {
                let off = b.offset(k);
                out.set_if_air(
                    IVec3::new(lx + off.x, top + 1 + k, lz + off.y),
                    b.material_at(k),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::columns::FloraFields;
    use crate::terrain::field::Strata;
    use glam::IVec2;
    use lithium_core::testutil::mat::{
        DIRT, DRY_GRASS, GRASS, GRASS_BLADE, GRASS_BLADE_DARK, GRASS_BLADE_LIGHT,
    };

    fn meadow() -> FloraMaterials {
        FloraMaterials::resolve(&FloraConfig::default(), &crate::testutil::world_materials())
            .expect("the default flora resolves")
    }

    /// Level 2 blades (`blade_lods` 2) keep level 1's cover: a sample of
    /// the 2x2 level 1 blades under each column, so the share of columns
    /// with a blade and the side area per unit of ground (blade height in
    /// metres) match level 1's.
    #[test]
    fn level_2_blades_keep_level_1_cover() {
        let m = meadow();
        for grass in [0.15, 0.4, 0.9] {
            let col = Column {
                grass,
                ..column(0.0, 0.5)
            };
            let n = 128;
            let (mut c1, mut s1, mut c2, mut s2) = (0.0, 0.0, 0.0, 0.0);
            for gz in 0..2 * n {
                for gx in 0..2 * n {
                    if let Some(b) = lod1_blade(5, gx, gz, &col, None, &m) {
                        c1 += 1.0;
                        s1 += b.height as f64 * 2.0;
                    }
                }
            }
            for gz in 0..n {
                for gx in 0..n {
                    if let Some(b) = lod2_blade(5, gx, gz, &col, None, &m) {
                        c2 += 1.0;
                        s2 += b.height as f64 * 4.0 * 2.0;
                    }
                }
            }
            let (share1, share2) = (c1 / (4 * n * n) as f64, c2 / (n * n) as f64);
            assert!(
                (share1 - share2).abs() < 0.03,
                "{grass}: {share1} vs {share2}"
            );
            // Side area per unit of ground: height (level 0 voxels) times
            // width, over the columns' area.
            let (side1, side2) = (s1 / (4 * n * n) as f64, s2 / (n * n) as f64 / 2.0);
            assert!(
                (side2 / side1 - 1.0).abs() < 0.15,
                "{grass}: {side1} vs {side2}"
            );
        }
    }

    fn column(dry: f32, tall: f32) -> Column {
        Column {
            h: 3.0,
            slope: 0.0,
            strata: Strata::layered(GRASS, DIRT, 1.0),
            grass: 0.9,
            patch: 0.0,
            biome: 0,
            flora: FloraFields {
                dry,
                tall,
                height: (6.0, 12.0),
                wind: (0.8, 0.6),
                ..FloraFields::PLAIN
            },
        }
    }

    #[test]
    fn blades_bend_with_the_wind_ramp_and_vary() {
        let mut counts = [0usize; 256];
        let (mut short, mut tall) = (0.0, 0.0);
        for (dry, t) in [(0.0, 0.0), (0.0, 1.0), (1.0, 0.5)] {
            let col = column(dry, t);
            let (mut sum, mut n) = (0, 0);
            for gz in 0..64 {
                for gx in 0..64 {
                    let Some(b) = blade_at(9, gx, gz, &col, None, &meadow()) else {
                        continue;
                    };
                    for k in 0..b.height {
                        counts[b.material_at(k) as usize] += 1;
                    }
                    assert!(b.height <= MAX_BLADE);
                    assert_eq!(b.offset(0), IVec2::ZERO, "the foot is upright");
                    assert_eq!(b.offset(b.height - 1), b.lean, "the tip reaches the lean");
                    assert!(b.lean.abs().max_element() <= MAX_LEAN);
                    // The wind blows towards +x +z: no blade leans against it.
                    assert!(b.lean.x >= 0 && b.lean.y >= 0, "{b:?}");
                    if b.flower.is_none() && b.ramp[2] != DRY_GRASS {
                        assert!(b.height >= 6, "meadow blades are 6-12 tall: {b:?}");
                        sum += b.height;
                        n += 1;
                    }
                }
            }
            let mean = sum as f32 / n as f32;
            match (dry, t) {
                (0.0, 0.0) => short = mean,
                (0.0, 1.0) => tall = mean,
                _ => {}
            }
        }
        assert!(tall > short + 2.0, "meadow {short} vs tall grass {tall}");
        for m in [GRASS_BLADE_DARK, GRASS_BLADE, GRASS_BLADE_LIGHT, DRY_GRASS] {
            assert!(
                counts[m as usize] > 50,
                "material {m}: {}",
                counts[m as usize]
            );
        }
    }

    /// A flowerless biome bordering a flowery one: the blended flower
    /// density is above zero but there is no head to pick.
    #[test]
    fn blades_without_flower_materials_do_not_panic() {
        use crate::terrain::biomes::BiomeTable;
        let table = BiomeTable::resolve(
            &crate::testutil::world_biomes(),
            1,
            &crate::testutil::world_materials(),
        )
        .expect("the default biomes resolve");
        let desert = table.index_of("desert").expect("a desert");
        assert_eq!(table.biomes[desert].flower_count, 0);
        let mut col = column(0.0, 0.0);
        col.biome = desert as u8;
        col.flora.flowers = 0.8;
        for gz in 0..64 {
            for gx in 0..64 {
                if let Some(b) = blade_at(3, gx, gz, &col, Some(&table), &meadow()) {
                    assert!(b.flower.is_none(), "{b:?}");
                }
            }
        }
    }

    /// `grass_scale_permille` scales every biome's blade density, capped
    /// at a blade in every column.
    #[test]
    fn grass_scale_scales_every_biome() {
        use crate::terrain::biomes::{BiomeTable, BiomesConfig};
        let materials = crate::testutil::world_materials();
        let mut config = BiomesConfig {
            grass_scale_permille: 1000,
            ..crate::testutil::world_biomes()
        };
        let base = BiomeTable::resolve(&config, 1, &materials).expect("the default biomes resolve");
        config.grass_scale_permille = 500;
        let half = BiomeTable::resolve(&config, 1, &materials).expect("scaled biomes resolve");
        for (a, b) in base.biomes.iter().zip(&half.biomes) {
            assert_eq!(b.grass, a.grass * 0.5, "{}", a.name);
        }
        config.grass_scale_permille = 5000;
        let full = BiomeTable::resolve(&config, 1, &materials).expect("scaled biomes resolve");
        assert!(full.biomes.iter().all(|b| b.grass <= 1.0));
    }

    /// The ramp runs dark at the base to light at the tip.
    #[test]
    fn the_ramp_runs_base_to_tip() {
        let b = Blade {
            ramp: meadow().ramp,
            ..Blade::plain(9, GRASS_BLADE)
        };
        let ms: Vec<u8> = (0..9).map(|k| b.material_at(k)).collect();
        assert_eq!(ms[0], GRASS_BLADE_DARK);
        assert_eq!(ms[4], GRASS_BLADE);
        assert_eq!(ms[8], GRASS_BLADE_LIGHT);
    }
}
