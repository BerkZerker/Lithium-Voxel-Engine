//! Lakes by biome: a biome may raise or lower the chance of a lake site
//! whose cell's middle lies in it (one height and one climate a cell,
//! cheaper than the six heights of a site's search) and scale its radius
//! (`lakes_permille`, `lake_radius_permille`), so a moor holds many small
//! tarns, and freeze its lakes under ice (`lake_ice`). A pack whose
//! biomes all keep the defaults has none of this, and its lakes are
//! exactly the water stage's.

use std::sync::Arc;

use super::biomes::BiomeTable;
use super::field::Fields;

/// The biome table's lake parameters, for [`super::water::Lake::for_cell`].
#[derive(Debug, Clone)]
pub struct LakeBiomes {
    table: Arc<BiomeTable>,
    /// The highest chance of any biome, per mille (at least 1000): a
    /// cell's hash over the water stage's threshold scaled by it has no
    /// lake whatever its biome, so its biome is never asked.
    pub most_permille: u32,
}

impl LakeBiomes {
    /// The lake parameters of `table`; `None` when every biome keeps the
    /// water stage's.
    pub fn new(table: Arc<BiomeTable>) -> Option<Self> {
        let any = table.biomes.iter().any(|b| {
            b.lakes_permille != 1000 || b.lake_radius != 1.0 || b.cenotes > 0.0 || b.lake_ice.0 != 0
        });
        let most_permille = table
            .biomes
            .iter()
            .map(|b| b.lakes_permille)
            .max()
            .unwrap_or(1000)
            .max(1000);
        any.then_some(Self {
            table,
            most_permille,
        })
    }

    /// The lake parameters of a lake cell whose middle is `(x, z)`: its
    /// nearest biome's.
    pub fn at(&self, fields: &Fields, x: f32, z: f32) -> LakeBiome {
        let h = fields.height(x, z);
        let b = &self.table.biomes[self.table.at(fields, x, z, h).a as usize];
        LakeBiome {
            chance_permille: b.lakes_permille,
            radius: b.lake_radius,
            cenotes: b.cenotes,
            ice: b.lake_ice,
        }
    }
}

/// One biome's lake parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LakeBiome {
    /// Lake chance, per mille of the water stage's.
    pub chance_permille: u32,
    /// Radius scale.
    pub radius: f32,
    /// Share of the sites that are cenotes.
    pub cenotes: f32,
    /// The ice its lakes freeze under and its thickness, metres
    /// (material 0: open).
    pub ice: (u8, f32),
}

impl LakeBiome {
    /// The water stage's own lakes.
    pub const DEFAULT: Self = Self {
        chance_permille: 1000,
        radius: 1.0,
        cenotes: 0.0,
        ice: (0, 0.0),
    };
}
