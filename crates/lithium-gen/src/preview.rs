//! Previews of a pipeline over a region without generating voxels (for
//! the generator suite and `--gen-preview`): per column of one chunk
//! column of a level, the ground, the water, the surface material, the
//! biome and the slope exactly as chunk generation builds them (the
//! bounds and columns phases, no fill), plus any layers the stages draw
//! ([`crate::GeneratorStage::preview`]: the caves' openings and density).
//! A level's columns are `2^lod / 16` m apart, so a coarse level previews
//! a large region fast: 1 km at level 4 (0.5 m) is 31 x 31 tiles.
//! [`GeneratorPipeline::through`] cuts the pipeline after one stage, to
//! preview what the stages up to it make.

use glam::{IVec2, IVec3};
use lithium_core::coords::voxel_size_m;

use crate::pipeline::{ColumnScratch, GeneratorPipeline};
use crate::registry::GenError;

/// Columns per side of a [`PreviewTile`].
pub const TILE: usize = 64;

/// Named per-column layers a stage draws into a preview
/// ([`crate::GeneratorStage::preview`]), each [`TILE`] x [`TILE`] values
/// (`x + z * 64`), NaN where the stage drew nothing.
#[derive(Debug, Clone, Default)]
pub struct PreviewLayers {
    layers: Vec<(String, Vec<f32>)>,
    /// The layers asked for (`None`: every layer).
    only: Option<Vec<String>>,
}

impl PreviewLayers {
    /// Ask only for the layers named in `names` (stages skip the work of
    /// the others); `None` asks for every layer.
    pub fn ask_only(&mut self, names: Option<Vec<String>>) {
        self.only = names;
    }

    /// Whether the layer called `name` is asked for: a stage checks
    /// before it spends the work.
    pub fn wants(&self, name: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|o| o.iter().any(|n| n == name))
    }

    /// The layer called `name` (created NaN), to write into.
    pub fn layer(&mut self, name: &str) -> &mut [f32] {
        let i = match self.layers.iter().position(|(n, _)| n == name) {
            Some(i) => i,
            None => {
                self.layers
                    .push((name.to_owned(), vec![f32::NAN; TILE * TILE]));
                self.layers.len() - 1
            }
        };
        &mut self.layers[i].1
    }

    /// The layer called `name`, if a stage drew it.
    pub fn get(&self, name: &str) -> Option<&[f32]> {
        self.layers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| &v[..])
    }

    /// The layers' names, in the order the stages drew them.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.layers.iter().map(|(n, _)| n.as_str())
    }

    fn reset(&mut self) {
        for (_, v) in &mut self.layers {
            v.fill(f32::NAN);
        }
    }
}

/// One chunk column of a level, previewed (see the module docs). Every
/// per-column vector is [`TILE`] x [`TILE`], `x + z * 64`.
#[derive(Debug, Clone, Default)]
pub struct PreviewTile {
    /// The level.
    pub lod: u8,
    /// The global level voxel of column `(0, 0)` (x, z).
    pub origin: IVec2,
    /// Column spacing, metres.
    pub voxel_m: f32,
    /// Ground height, metres.
    pub ground: Vec<f32>,
    /// Water surface, metres (NaN where dry).
    pub water: Vec<f32>,
    /// The surface material id (the strata's, the biome's or a stage's).
    pub surface: Vec<u8>,
    /// The biome index (0 without a `biomes` stage).
    pub biome: Vec<u8>,
    /// Slope, rise over run.
    pub slope: Vec<f32>,
    /// The stages' own layers.
    pub layers: PreviewLayers,
}

impl PreviewTile {
    /// The column's centre `(x, z)` in metres.
    pub fn centre(&self, x: usize, z: usize) -> (f32, f32) {
        (
            (self.origin.x as f32 + x as f32 + 0.5) * self.voxel_m,
            (self.origin.y as f32 + z as f32 + 0.5) * self.voxel_m,
        )
    }
}

impl GeneratorPipeline {
    /// Preview chunk column `(cx, cz)` of level `lod` into `out` (see
    /// the module docs), with `scratch` reused between calls (one per
    /// thread). The same columns chunk generation builds.
    pub fn preview_tile(
        &self,
        lod: u8,
        cx: i32,
        cz: i32,
        scratch: &mut ColumnScratch,
        out: &mut PreviewTile,
    ) {
        let n = TILE * TILE;
        let base = IVec2::new(cx, cz) * TILE as i32;
        out.lod = lod;
        out.origin = base;
        out.voxel_m = voxel_size_m(lod);
        out.layers.reset();
        for v in [&mut out.ground, &mut out.water, &mut out.slope] {
            v.clear();
            v.resize(n, f32::NAN);
        }
        for v in [&mut out.surface, &mut out.biome] {
            v.clear();
            v.resize(n, 0);
        }
        scratch.base = None;
        let mut c = self.cx(lod, IVec3::new(base.x, 0, base.y), &mut scratch.s);
        c.query = true;
        for (i, s) in self.stages().iter().enumerate() {
            c.stage = i;
            s.bounds(&mut c);
        }
        for (i, s) in self.stages().iter().enumerate() {
            c.stage = i;
            s.columns(&mut c);
        }
        for (i, s) in self.stages().iter().enumerate() {
            c.stage = i;
            s.preview(&mut c, &mut out.layers);
        }
        for z in 0..TILE {
            for x in 0..TILE {
                let i = x + z * TILE;
                let col = c.columns().at(x as i32, z as i32);
                out.ground[i] = col.h;
                out.slope[i] = col.slope;
                out.surface[i] = col.strata.surface;
                out.biome[i] = col.biome;
                if let Some(w) = c.s.water.top(x as i32, z as i32)
                    && w > col.h
                {
                    out.water[i] = w;
                }
            }
        }
    }

    /// The same pipeline cut after the stage called `stage` (that stage
    /// and the ones before it), to preview what they make; the stage list
    /// is checked as any other.
    pub fn through(&self, stage: &str) -> Result<Self, GenError> {
        let i = self
            .position(stage)
            .ok_or_else(|| GenError::UnknownKind(stage.to_owned()))?;
        Self::from_stages(self.seed(), self.stages()[..=i].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChunkGenerator;
    use crate::builder::ChunkBuilder;

    /// A tile's ground and water are the columns chunk generation fills:
    /// the top solid voxel of every column of a level 1 chunk sits at the
    /// tile's ground.
    #[test]
    fn a_tile_matches_the_generated_chunk() {
        let g = crate::testutil::world_pipeline(1);
        let mut tile = PreviewTile::default();
        let mut s = ColumnScratch::default();
        g.preview_tile(1, 3, -2, &mut s, &mut tile);
        let vs = tile.voxel_m;
        let mut b = ChunkBuilder::new();
        let mut checked = 0;
        for cy in -2..6 {
            let kind = g.generate(1, IVec3::new(3, cy, -2), &mut b);
            if kind != lithium_core::ChunkKind::Mixed {
                continue;
            }
            for z in 0..TILE {
                for x in 0..TILE {
                    let top = crate::terrain::flora::top_voxel(tile.ground[x + z * TILE], vs);
                    let ly = top - cy * 64;
                    if (0..64).contains(&ly) && tile.water[x + z * TILE].is_nan() {
                        let m = b.get(x as u32, ly as u32, z as u32);
                        assert!(
                            m == tile.surface[x + z * TILE] || lithium_core::materials::AIR != m,
                            "column {x},{z}: {m}"
                        );
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 1000, "{checked} columns checked");
        let cut = g.through("strata").expect("a prefix of the pipeline");
        assert_eq!(cut.stage_names(), ["relief", "strata"]);
        assert!(g.through("nothing").is_err());
    }
}
