//! One level 0 column's blade: a grass blade, flower, straw tuft,
//! understorey sprig or reed, as a pure function of the seed, the column
//! and its biome (the value every level's flora is drawn from).

use glam::{IVec2, IVec3};

use super::super::biomes::{Biome, BiomeTable};
use super::super::columns::Column;
use super::{BLADE_SALT, FloraMaterials, MAX_BLADE, MAX_LEAN, REED_SALT, TUFT_SALT};
use crate::hash::{hash2, next, unit};

/// Flower head shapes: the voxels a head adds around its stalk's top
/// voxel (offsets; the top voxel itself is always the head).
const HEADS: [&[IVec3]; 4] = [
    &[],
    &[IVec3::X, IVec3::Z],
    &[IVec3::Y],
    &[IVec3::X, IVec3::Z, IVec3::new(1, 0, 1)],
];

/// A grass blade, flower, straw tuft or understorey sprig rooted on
/// one LOD 0 column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blade {
    /// Height in LOD 0 voxels, including a flower's top voxel.
    pub height: i32,
    /// Offset of the tip in voxels (each axis in `-MAX_LEAN..=MAX_LEAN`).
    pub lean: IVec2,
    /// Colour ramp from the base to the tip (the same material thrice for
    /// one colour).
    pub ramp: [u8; 3],
    /// Flower head material, if this is a flower.
    pub flower: Option<u8>,
    /// The head's shape (an index of the head table: 1-4 voxels).
    pub head: u8,
}

impl Blade {
    /// An upright blade of one material.
    pub const fn plain(height: i32, material: u8) -> Self {
        Self {
            height,
            lean: IVec2::ZERO,
            ramp: [material; 3],
            flower: None,
            head: 0,
        }
    }

    /// Horizontal offset of voxel `k` (0 = bottom): the blade bends
    /// quadratically, so its foot is upright and the tip reaches `lean`.
    #[inline]
    pub fn offset(&self, k: i32) -> IVec2 {
        let lean = self.lean;
        if self.height <= 1 || lean == IVec2::ZERO {
            return IVec2::ZERO;
        }
        let f = k as f32 / (self.height - 1) as f32;
        let f2 = f * f;
        IVec2::new(
            (lean.x as f32 * f2).round() as i32,
            (lean.y as f32 * f2).round() as i32,
        )
    }

    /// Material of voxel `k`: the ramp by thirds of the height, the head
    /// on a flower's top voxel.
    #[inline]
    pub fn material_at(&self, k: i32) -> u8 {
        match self.flower {
            Some(f) if k == self.height - 1 => f,
            _ => self.ramp[((3 * k) / self.height.max(1)).clamp(0, 2) as usize],
        }
    }

    /// Every voxel of the blade as `(offset from the voxel above the
    /// ground, material)`: the stalk bottom-up, then a flower head's extra
    /// voxels.
    pub fn voxels(&self, mut emit: impl FnMut(IVec3, u8)) {
        for k in 0..self.height {
            let o = self.offset(k);
            emit(IVec3::new(o.x, k, o.y), self.material_at(k));
        }
        if let Some(f) = self.flower {
            let o = self.offset(self.height - 1);
            let top = IVec3::new(o.x, self.height - 1, o.y);
            for &d in HEADS[self.head as usize & 3] {
                emit(top + d, f);
            }
        }
    }
}

/// The blade growing on LOD 0 column `(gx, gz)`, given its column data
/// and the biome table its `biome` indexes (`None`: a plain meadow of
/// `meadow`'s materials): its reed if it has one, else its grass.
pub fn blade_at(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    biomes: Option<&BiomeTable>,
    meadow: &FloraMaterials,
) -> Option<Blade> {
    let biome = biomes.and_then(|t| t.biomes.get(col.biome as usize));
    reed_at(seed, gx, gz, col, biome).or_else(|| grass_at(seed, gx, gz, col, biome, meadow))
}

/// The reed on LOD 0 column `(gx, gz)`, if the shore grows one there:
/// tall and nearly upright, a cattail on top.
pub(super) fn reed_at(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    biome: Option<&Biome>,
) -> Option<Blade> {
    let f = &col.flora;
    let b = biome.filter(|b| f.reeds > 0.0 && b.reed.0 != 0)?;
    let hr = hash2(seed ^ REED_SALT, gx, gz);
    if unit(hr) >= f.reeds {
        return None;
    }
    let (lo, hi) = b.reed_height;
    let height = (lo + (hi - lo) * unit(next(hr))).round() as i32;
    let lean = IVec2::new(f.wind.0.round() as i32, f.wind.1.round() as i32);
    Some(Blade {
        height: height.clamp(2, MAX_BLADE - 1),
        lean,
        ramp: [b.reed.0; 3],
        flower: (b.reed.1 != 0 && unit(next(next(hr))) < b.reed_heads).then_some(b.reed.1),
        head: 2,
    })
}

/// The grass of LOD 0 column `(gx, gz)` (a blade, flower, straw tuft or
/// understorey sprig), whatever reed stands there.
pub(super) fn grass_at(
    seed: u32,
    gx: i32,
    gz: i32,
    col: &Column,
    biome: Option<&Biome>,
    meadow: &FloraMaterials,
) -> Option<Blade> {
    let f = &col.flora;
    if col.grass <= 0.0 {
        return None;
    }
    let ramp = biome.map_or(meadow.ramp, |b| b.ramp);
    let h = hash2(seed ^ BLADE_SALT, gx, gz);
    let h2 = next(h);
    let h3 = next(h2);
    let h4 = next(h3);
    let h5 = next(h4);
    // The forest floor: bare moss and litter where the patch noise is
    // low, more of it under a denser canopy.
    // Inside a closed stand the biome's stand floor takes over.
    if let Some(b) = biome
        && 0.5 + 0.5 * col.patch < b.bare_floor * f.forest + (b.stand_bare - b.bare_floor) * f.stand
    {
        return None;
    }
    // The blade's place in the biome's height range: the patch noise sets
    // the local mean and per-blade jitter spreads across most of the
    // range. Taller blades are sparser while shorter grass grows denser.
    let tall_frac = {
        let t = f.tall * (1.0 - 0.6 * f.forest);
        (0.25 + 0.75 * t + 1.2 * (unit(h2) - 0.5)).clamp(0.0, 1.0)
    };
    // Shade: sparser, shorter grass on the forest floor.
    if unit(h) >= col.grass * (1.0 - 0.35 * f.forest) * (1.0 - 0.9 * tall_frac * tall_frac.sqrt()) {
        // The understorey between the blades: clover in patches.
        let (p, m) = biome.map_or((0.0, 0), |b| (b.understorey, b.understorey_material));
        if m != 0 && unit(h5) < p * (0.4 + 0.6 * (0.5 + 0.5 * col.patch)) {
            return Some(Blade::plain(1 + (h2 & 1) as i32, m));
        }
        return None;
    }
    // Flowers: patches where the patch noise is high. A biome without
    // flower materials grows none, whatever its flower density.
    let heads: &[u8] = biome.map_or(&meadow.flowers[..meadow.flower_count], |b| {
        &b.flower_materials[..b.flower_count]
    });
    let flower_p = f.flowers * (0.5 + 1.5 * (col.patch + 0.1).clamp(0.0, 1.0));
    if !heads.is_empty() && unit(h3) < flower_p {
        let head = heads[(h4 % heads.len() as u32) as usize];
        return Some(Blade {
            height: 3 + (h2 % 4) as i32 + (2.0 * f.tall) as i32,
            lean: IVec2::ZERO,
            ramp: [ramp[0], ramp[1], ramp[1]],
            flower: Some(head),
            head: ((h4 >> 8) & 3) as u8,
        });
    }
    // Dry tufts in dry biomes: a few 4x4-voxel cells hold a round clump
    // of tall straw (blades within ~1.5 voxels of a jittered centre).
    let dry_m = biome.map_or(meadow.dry, |b| b.dry_material);
    let ht = hash2(seed ^ TUFT_SALT, gx >> 2, gz >> 2);
    let tuft = f.dry > 0.0 && unit(ht) < 0.08 * f.dry && {
        let c = IVec2::new(
            (gx & !3) + 1 + (ht & 1) as i32,
            (gz & !3) + 1 + ((ht >> 1) & 1) as i32,
        );
        (IVec2::new(gx, gz) - c).length_squared() <= 2
    };
    let (height, ramp) = if tuft {
        (8 + (h2 % 5) as i32, [dry_m; 3])
    } else {
        let (lo, hi) = f.height;
        let height = (lo + (hi - lo) * tall_frac)
            .round()
            .clamp(lo.max(1.0), hi.max(1.0)) as i32;
        let r = if unit(h4) < f.dry {
            [ramp[0], dry_m, dry_m]
        } else {
            ramp
        };
        (height, r)
    };
    // Lean along the wind, more for taller blades, with some jitter.
    let amount = (0.2 + height as f32 * 0.17 + 0.6 * unit(next(h4))).min(2.4);
    let lean = IVec2::new(
        (f.wind.0 * amount).round() as i32,
        (f.wind.1 * amount).round() as i32,
    )
    .clamp(IVec2::splat(-MAX_LEAN), IVec2::splat(MAX_LEAN));
    Some(Blade {
        height: height.min(MAX_BLADE),
        lean,
        ramp,
        flower: None,
        head: 0,
    })
}
