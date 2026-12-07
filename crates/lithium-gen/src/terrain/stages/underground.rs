//! The built-in stages of the underground: ore veins in the cave walls
//! and the grottoes' decorations. Both read the cave grid the `caves`
//! stage sampled for the box, so they follow it in the list.

use std::any::Any;

use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::super::config::StageConfig;
use super::super::grotto::{self, Grotto as GrottoSet, GrottoConfig, GrottoCx, GrottoScratch};
use super::super::ores::{self, OreCx, OreSet, OresConfig};
use super::super::stages::Scratch;
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx};
use crate::registry::GenError;

/// `(name, id)` pairs of `names` resolved in `materials`.
fn pairs(names: &[&String], materials: &MaterialRegistry) -> Vec<(String, u8)> {
    let mut v: Vec<(String, u8)> = names
        .iter()
        .filter_map(|n| materials.id_of(n).map(|id| ((*n).clone(), id)))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Build the cell ranges of the box's cave grids once per box.
fn ensure_ranges(s: &mut Scratch) {
    if !s.cave_ranges {
        let surface = s.cave_region;
        let deep = s.deep_min < super::super::deep_caves::SOLID;
        s.caves.build_ranges(surface, deep);
        s.cave_ranges = true;
    }
}

/// `ores`: ore veins where cave walls cut them ([`super::super::ores`]).
#[derive(Debug, Clone)]
pub struct Ores {
    /// Parameters.
    pub config: OresConfig,
    /// The parameters resolved against the pack's materials.
    pub set: OreSet,
    names: Vec<(String, u8)>,
}

impl Ores {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: OresConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let set = OreSet::new(&config, materials)?;
        let names = pairs(
            &config.ores.iter().map(|o| &o.material).collect::<Vec<_>>(),
            materials,
        );
        Ok(Self { config, set, names })
    }
}

impl GeneratorStage for Ores {
    stage_common!("ores", Ores);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    /// A box that holds the lining of a cave must be filled, even when
    /// no voxel of it is carved.
    fn features(&self, cx: &mut StageCx<'_>) {
        if !cx.query
            && !cx.s.caves_shallow
            && self
                .set
                .box_has_shell(cx.s, cx.terrain.fields.cave.threshold)
        {
            cx.require_fill();
        }
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        let t = cx.terrain;
        if cx.s.caves_shallow || !self.set.box_has_shell(cx.s, t.fields.cave.threshold) {
            return;
        }
        ensure_ranges(cx.s);
        if cx.s.cave_region {
            cx.s.ensure_cave_columns(&t.fields, cx.base, cx.vs);
        }
        let o = OreCx {
            set: &self.set,
            cp: &t.fields.cave,
            deep_from: t.deep.depth_min() - 1.0,
            surface_depth: cx.carve_depth,
            base: cx.base,
            vs: cx.vs,
            world_seed: t.world_seed,
        };
        ores::paint(&o, cx.s, out);
    }
}

/// `grotto`: dripstone, crystals, glowing mushrooms and moss in the deep
/// cave floors ([`super::super::grotto`]).
#[derive(Debug, Clone)]
pub struct Grotto {
    /// Parameters.
    pub config: GrottoConfig,
    /// The parameters resolved against the pack's materials.
    pub set: GrottoSet,
    names: Vec<(String, u8)>,
}

impl Grotto {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: GrottoConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let set = GrottoSet::new(&config, materials)?;
        let mut names: Vec<&String> = config
            .features
            .iter()
            .flat_map(|f| f.materials.iter())
            .collect();
        if !config.moss.is_empty() {
            names.push(&config.moss);
        }
        let names = pairs(&names, materials);
        Ok(Self { config, set, names })
    }
}

impl GeneratorStage for Grotto {
    stage_common!("grotto", Grotto);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if !cx.s.deep_caves || cx.query {
            return;
        }
        ensure_ranges(cx.s);
        let mut g = std::mem::take(cx.scratch::<GrottoScratch>());
        let t = cx.terrain;
        let gcx = GrottoCx {
            grotto: &self.set,
            deep: &t.deep,
            fields: &t.fields,
            cp: &t.fields.cave,
            seed: t.seed,
            world_seed: t.world_seed,
            base: cx.base,
            vs: cx.vs,
        };
        grotto::fill(&gcx, cx.s, &mut g, out);
        *cx.scratch::<GrottoScratch>() = g;
    }
}
