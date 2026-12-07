//! The flora of the levels past [`MAX_FLORA_LOD`]. No grass blades there,
//! but each turf column's top voxel takes the colour a distant viewer
//! sees of the grass over it, so the hand-over keeps the colour; and
//! reeds, tall and sparse on the shores, stand as stalks at the density
//! that keeps a reed bed's cover.

use glam::{IVec2, IVec3};

use super::super::biomes::BiomeTable;
use super::super::columns::{Column, ColumnGrid};
use super::blade::{Blade, blade_at, grass_at};
use super::{
    COARSE_REED_SALT, COARSE_SALT, FLORA_MAX_HEIGHT_M, FloraCx, MAX_FLORA_LOD, SPRIG_MAX, top_voxel,
};
use crate::builder::ChunkBuilder;
use crate::hash::{hash2, next, unit};

/// Level 0 columns sampled per coarse column for its grass colour: blades
/// hide the ground between them at a distance, so a coarse column shows
/// the ground only where none of them grows.
const COARSE_TRIES: u32 = 4;

/// Levels past [`MAX_FLORA_LOD`]: each turf column's top voxel takes the
/// material a distant viewer sees of the LOD 0 blades over it, so the
/// hand-over to these levels keeps the grass colour (the bare turf is
/// much darker than the blade tips). A hash picks up to [`COARSE_TRIES`]
/// LOD 0 columns under the coarse one; the first blade or flower among
/// them (else, with a chance of `cx.coarse_hide` times the grass density,
/// a blade of the column's kind: blades hide the bare columns and the
/// clover between them at a distance) gives the colour of its top voxel
/// (the tip or the head: what a distant view of a sward mostly sees, as
/// LOD 1 shows); none leaves the turf, so bare forest floor stays bare.
/// The riser of a step down from the column takes the same colour. A pure
/// function of the seed and the column, like the blades.
pub(super) fn place_coarse(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    let (cols, base, vs) = (cx.cols, cx.base, cx.vs);
    debug_assert!(cx.lod > cx.blade_lods.max(MAX_FLORA_LOD));
    for lz in 0..64 {
        for lx in 0..64 {
            let col = cols.at(lx, lz);
            let top = top_voxel(col.h, vs) - base.y;
            if !(0..64).contains(&top) {
                continue;
            }
            let (x, y, z) = (lx as u32, top as u32, lz as u32);
            if out.get(x, y, z) != col.strata.surface {
                continue;
            }
            let near =
                (cx.coarse_bare > 0.0 && col.grass <= 0.0).then(|| sward_beside(cols, lx, lz));
            let Some(m) = coarse_material(cx, col, near, base.x + lx, base.z + lz) else {
                continue;
            };
            out.set(x, y, z, m);
            // The riser of a step down to a neighbour: LOD 1's blades
            // hang over it, so its turf takes the blade colour too.
            let low = [(-1, 0), (1, 0), (0, -1), (0, 1)]
                .iter()
                .map(|&(dx, dz)| top_voxel(cols.at(lx + dx, lz + dz).h, vs) - base.y)
                .min()
                .unwrap_or(top);
            for k in (low + 1).max(0)..top {
                if out.get(x, k as u32, z) != col.strata.surface {
                    break;
                }
                out.set(x, k as u32, z, m);
            }
        }
    }
}

/// The colour of coarse turf column `(gx, gz)` (level `cx.lod`), `None`
/// for bare turf. Where reeds stand at this level
/// ([`reed_voxels_max`]), they are drawn as stalks and the turf shows
/// the grass alone; past that, the reeds colour the turf like the grass.
fn coarse_material(
    cx: &FloraCx<'_>,
    col: &Column,
    near: Option<(f32, &Column)>,
    gx: i32,
    gz: i32,
) -> Option<u8> {
    let seed = cx.seed;
    let shift = u32::from(cx.lod);
    let mask = (1i32 << shift) - 1;
    let biome = cx.biomes.and_then(|t| t.biomes.get(col.biome as usize));
    let reeds_stand = reed_voxels_max(cx.vs) > 0;
    let blade = |sx: i32, sz: i32, col: &Column| -> Option<Blade> {
        if reeds_stand {
            grass_at(seed, sx, sz, col, biome, cx.mats)
        } else {
            blade_at(seed, sx, sz, col, cx.biomes, cx.mats)
        }
    };
    let mut h = hash2(seed ^ COARSE_SALT, gx, gz);
    for _ in 0..COARSE_TRIES {
        let sx = (gx << shift) + (h as i32 & mask);
        let sz = (gz << shift) + ((h >> 8) as i32 & mask);
        if let Some(b) = blade(sx, sz, col)
            && b.height > SPRIG_MAX
        {
            return Some(b.material_at(b.height - 1));
        }
        h = next(h);
    }
    // None of the samples grows a blade: a sward's blades still hide its
    // bare columns and its clover from a distance, so the column takes a
    // blade of its kind with a chance that grows with the grass density
    // (none where no grass grows).
    // A bare column beside a sward (`coarse_bare`): its blades hide the
    // bare ground beside them too, so it takes the neighbours' grass and
    // the kind of the grassiest one.
    let (grass, kind) = match near {
        Some((g, k)) => (cx.coarse_bare * g, k),
        None => (col.grass, col),
    };
    if unit(h) >= cx.coarse_hide * grass {
        return None;
    }
    let dense = Column {
        grass: 1.0,
        ..*kind
    };
    let b = blade(gx << shift, gz << shift, &dense)?;
    Some(b.material_at(b.height - 1))
}

/// The mean grass density of the eight columns around `(lx, lz)` and the
/// grassiest of them (`coarse_bare`).
fn sward_beside(cols: &ColumnGrid, lx: i32, lz: i32) -> (f32, &Column) {
    let mut sum = 0.0;
    let mut best = cols.at(lx, lz);
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx == 0 && dz == 0 {
                continue;
            }
            let c = cols.at(lx + dx, lz + dz);
            sum += c.grass.max(0.0);
            if c.grass > best.grass {
                best = c;
            }
        }
    }
    (sum / 8.0, best)
}

/// The tallest reed stalk, in voxels of size `vs`, that stays within
/// [`FLORA_MAX_HEIGHT_M`] of the ground (the flora's bound): 0 where a
/// voxel is taller than a reed bed, and the reeds colour the turf
/// instead (level 5 and coarser).
fn reed_voxels_max(vs: f32) -> i32 {
    (FLORA_MAX_HEIGHT_M / vs) as i32
}

/// Levels past [`MAX_FLORA_LOD`]: reed stalks on the shore. A reed is a
/// level 0 voxel wide, so it cannot be merged into wider voxels the way
/// level 1 merges grass (the any-rule would turn a reed bed of density
/// `p` into a wall of density `1 - (1 - p)^(4^L)`) nor dropped (the bed
/// stood over the shore at level 1 and turned into bare sand past it).
/// Each level `L` column grows one stalk `2^L` level 0 voxels wide with
/// probability `min(1, p 2^L)`: the stalks' side area per unit of ground,
/// what a distant view along the shore sees, is the level 0 bed's. The
/// stalk is a level 0 reed's height in this level's voxels (at least one,
/// at most [`reed_voxels_max`]), upright, its top voxel the head where
/// the reed carries one. A pure function of the seed and the column.
pub(super) fn place_coarse_reeds(cx: &FloraCx<'_>, out: &mut ChunkBuilder) {
    debug_assert!(cx.lod > cx.blade_lods.max(MAX_FLORA_LOD));
    let max = reed_voxels_max(cx.vs);
    let Some(biomes) = cx.biomes.filter(|_| max >= 1) else {
        return;
    };
    let (cols, base, vs) = (cx.cols, cx.base, cx.vs);
    for lz in 0..64 {
        for lx in 0..64 {
            let col = cols.at(lx, lz);
            if col.flora.reeds <= 0.0 {
                continue;
            }
            let top = top_voxel(col.h, vs) - base.y;
            if !(-max..64).contains(&top) {
                continue;
            }
            let (gx, gz) = (base.x + lx, base.z + lz);
            let Some(b) = coarse_reed(cx.seed, cx.lod, biomes, col, gx, gz, max) else {
                continue;
            };
            for k in 0..b.height {
                out.set_if_air(IVec3::new(lx, top + 1 + k, lz), b.material_at(k));
            }
        }
    }
}

/// The reed stalk on level `lod` column `(gx, gz)`, at most `max`
/// voxels tall, if one stands there (see [`place_coarse_reeds`]).
fn coarse_reed(
    seed: u32,
    lod: u8,
    biomes: &BiomeTable,
    col: &Column,
    gx: i32,
    gz: i32,
    max: i32,
) -> Option<Blade> {
    let f = &col.flora;
    let b = biomes
        .biomes
        .get(col.biome as usize)
        .filter(|b| f.reeds > 0.0 && b.reed.0 != 0)?;
    let width = (1u32 << lod) as f32;
    let h = hash2(seed ^ COARSE_REED_SALT.wrapping_add(u32::from(lod)), gx, gz);
    if unit(h) >= (f.reeds * width).min(1.0) {
        return None;
    }
    let (lo, hi) = b.reed_height;
    let level0 = lo + (hi - lo) * unit(next(h));
    let h3 = next(next(h));
    Some(Blade {
        height: ((level0 / width).round() as i32).clamp(1, max),
        lean: IVec2::ZERO,
        ramp: [b.reed.0; 3],
        flower: (b.reed.1 != 0 && unit(h3) < b.reed_heads).then_some(b.reed.1),
        head: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::super::super::biomes::{BiomeTable, BiomesConfig};
    use super::super::super::columns::FloraFields;
    use super::super::super::field::Strata;
    use super::super::blade::reed_at;
    use super::*;
    use lithium_core::testutil::mat::{DIRT, SAND};

    /// The test world's biomes with reeds of `p` on the first one's
    /// shore (the test palette has no reed: any material will do).
    fn reed_table() -> BiomeTable {
        let mut config: BiomesConfig = crate::testutil::world_biomes();
        let g = &mut config.biomes[0].grass;
        g.reeds_permille = 1000;
        g.reed = "grass_blade".into();
        g.reed_head = "dirt".into();
        g.reed_height = [14, 22];
        BiomeTable::resolve(&config, 1, &crate::testutil::world_materials())
            .expect("the test biomes resolve")
    }

    /// `coarse_bare`: a bare column reads its eight neighbours' mean
    /// grass and takes the kind of the grassiest.
    #[test]
    fn a_bare_column_reads_the_sward_beside_it() {
        use super::super::super::columns::{MARGIN, SIDE};
        let mut grid = ColumnGrid::default();
        grid.cols = (0..SIDE * SIDE)
            .map(|i| {
                let (x, z) = (i % SIDE - MARGIN, i / SIDE - MARGIN);
                Column {
                    grass: if (x, z) == (5, 5) {
                        0.0
                    } else {
                        0.1 * (x - 4) as f32
                    },
                    ..shore(0.0)
                }
            })
            .collect();
        let (mean, best) = sward_beside(&grid, 5, 5);
        assert!((mean - 0.1).abs() < 1e-6, "{mean}");
        assert!((best.grass - 0.2).abs() < 1e-6);
    }

    fn shore(reeds: f32) -> Column {
        Column {
            h: 0.5,
            slope: 0.0,
            strata: Strata::layered(SAND, DIRT, 1.0),
            grass: 0.0,
            patch: 0.0,
            biome: 0,
            flora: FloraFields {
                reeds,
                ..FloraFields::PLAIN
            },
        }
    }

    /// A reed bed keeps its cover at every level that stands reeds. The
    /// stalks' side area per level 0 column of ground (what a view along
    /// the shore sees: voxels wide times voxels tall, in level 0 voxels)
    /// matches level 0's within 10 % until the stalks fill every column,
    /// and the top-down share of stalks is `min(1, p 2^L)`.
    #[test]
    fn coarse_reeds_keep_the_bed_cover() {
        let table = reed_table();
        let p = 0.1;
        let col = shore(p);
        let n = 256;
        let mut side0 = 0.0;
        for gz in 0..n {
            for gx in 0..n {
                if let Some(b) = reed_at(9, gx, gz, &col, table.biomes.first()) {
                    side0 += b.height as f64;
                }
            }
        }
        side0 /= (n * n) as f64;
        assert!((side0 - p as f64 * 18.0).abs() < 0.2, "level 0: {side0}");
        for lod in 2u8..=4 {
            let vs = 1.0 / 16.0 * f32::from(1u8 << lod);
            let max = reed_voxels_max(vs);
            let w = f64::from(1u32 << lod);
            let m = n >> lod;
            let (mut side, mut stalks) = (0.0, 0);
            for gz in 0..m {
                for gx in 0..m {
                    if let Some(b) = coarse_reed(9, lod, &table, &col, gx, gz, max) {
                        assert!(b.height >= 1 && b.height <= max);
                        assert_eq!(b.lean, IVec2::ZERO);
                        side += w * b.height as f64 * w;
                        stalks += 1;
                    }
                }
            }
            let cols = (m * m) as f64;
            side /= cols * w * w;
            let share = stalks as f64 / cols;
            let q = (p as f64 * w).min(1.0);
            assert!(
                (share - q).abs() < 0.12,
                "level {lod}: share {share}, want {q}"
            );
            if q < 1.0 {
                assert!(
                    (side / side0 - 1.0).abs() < 0.1,
                    "level {lod}: side {side} vs {side0}"
                );
            }
        }
        // Level 5's voxels are taller than a reed bed: no stalks there.
        assert_eq!(reed_voxels_max(2.0), 0);
    }

    /// No reeds, no stalks: worlds without reeds generate as before.
    #[test]
    fn a_shore_without_reeds_stands_none() {
        let table = reed_table();
        for gx in 0..64 {
            assert!(coarse_reed(9, 2, &table, &shore(0.0), gx, 0, 6).is_none());
        }
    }
}
