//! The built-in stages of landmarks: rock formations on the ground and
//! floating islands in the sky. Both overwrite what earlier stages wrote
//! inside them, so they follow the trees in the list.

use std::any::Any;

use lithium_core::MaterialRegistry;
use lithium_core::hash::StableHasher;

use super::super::config::StageConfig;
use super::super::formations::{FormationSet, FormationsConfig, Site};
use super::super::islands::{Island, IslandSet, IslandsConfig};
use crate::builder::ChunkBuilder;
use crate::pipeline::{GeneratorStage, StageCx};
use crate::registry::GenError;

use super::named;

/// `formations`: spires, hoodoos and arches ([`super::super::formations`]).
#[derive(Debug, Clone)]
pub struct Formations {
    /// Parameters.
    pub config: FormationsConfig,
    /// The parameters resolved against the pack's materials.
    pub set: FormationSet,
    names: Vec<(String, u8)>,
}

impl Formations {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: FormationsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let set = FormationSet::new(&config, materials)?;
        let names = named(materials, set.material_ids());
        Ok(Self { config, set, names })
    }
}

impl GeneratorStage for Formations {
    stage_common!("formations", Formations);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn features(&self, cx: &mut StageCx<'_>) {
        if cx.query {
            return;
        }
        let (t, lo, hi) = (cx.terrain, cx.lo, cx.hi);
        let mut sites = std::mem::take(cx.scratch::<Vec<Site>>());
        self.set.sites_in_box(t, lo, hi, &mut sites);
        if !sites.is_empty() {
            cx.require_fill();
        }
        *cx.scratch::<Vec<Site>>() = sites;
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if cx.query {
            return;
        }
        let sites = std::mem::take(cx.scratch::<Vec<Site>>());
        self.set.fill(cx.terrain, &sites, cx.base, cx.vs, out);
        *cx.scratch::<Vec<Site>>() = sites;
    }
}

/// `islands`: floating islands with their own flora
/// ([`super::super::islands`]).
#[derive(Debug, Clone)]
pub struct Islands {
    /// Parameters.
    pub config: IslandsConfig,
    /// The parameters resolved against the pack's materials.
    pub set: IslandSet,
    names: Vec<(String, u8)>,
}

impl Islands {
    /// The stage of `config`, its materials resolved in `materials`.
    pub fn new(config: IslandsConfig, materials: &MaterialRegistry) -> Result<Self, GenError> {
        let set = IslandSet::new(&config, materials)?;
        let names = named(materials, set.material_ids());
        Ok(Self { config, set, names })
    }
}

impl GeneratorStage for Islands {
    stage_common!("islands", Islands);

    fn materials(&self) -> Vec<(String, u8)> {
        self.names.clone()
    }

    fn features(&self, cx: &mut StageCx<'_>) {
        if cx.query {
            return;
        }
        let (t, lo, hi) = (cx.terrain, cx.lo, cx.hi);
        let mut islands = std::mem::take(cx.scratch::<Vec<Island>>());
        self.set.islands_in_box(t, lo, hi, &mut islands);
        if !islands.is_empty() {
            cx.require_fill();
        }
        *cx.scratch::<Vec<Island>>() = islands;
    }

    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if cx.query {
            return;
        }
        let islands = std::mem::take(cx.scratch::<Vec<Island>>());
        self.set
            .fill(cx.terrain, &islands, cx.base, cx.lod, cx.vs, out);
        *cx.scratch::<Vec<Island>>() = islands;
    }
}
