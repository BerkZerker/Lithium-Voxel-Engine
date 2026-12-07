//! (audit repro `e_generator_kind_vs_packed_kind`): the kind
//! `generate_packed_into` reports is what the chunk packs to, even where
//! the generator's own claim is `Mixed`.

use glam::IVec3;
use lithium_core::{ChunkKind, PackedChunk};
use lithium_gen::terrain::TerrainConfig;
use lithium_gen::{ChunkBuilder, ChunkGenerator, generate_packed_into};

#[test]
fn reported_kind_is_the_packed_kind() {
    // The engine test world (varied chunk kinds).
    let materials = lithium_core::MaterialRegistry::from_toml(&format!(
        "{}\n{}",
        lithium_core::testutil::PALETTE_TOML,
        include_str!("../testdata/world_materials.toml")
    ))
    .expect("the test world's materials parse");
    let g = TerrainConfig::from_toml(include_str!("../testdata/world_generator.toml"), 1)
        .and_then(|c| c.build(&materials))
        .expect("the test world builds");
    let mut b = ChunkBuilder::new();
    let mut p = PackedChunk::empty();
    let (mut claimed_mixed_but_trivial, mut total) = (0, 0);
    for z in -4..4 {
        for y in -2..4 {
            for x in -4..4 {
                let c = IVec3::new(x, y, z);
                let claim = g.generate(0, c, &mut b);
                let kind = generate_packed_into(&g, 0, c, &mut b, &mut p);
                assert_eq!(kind, p.kind(), "chunk {c}");
                total += 1;
                claimed_mixed_but_trivial +=
                    (claim == ChunkKind::Mixed && kind != ChunkKind::Mixed) as usize;
            }
        }
    }
    // The generator's fast paths are optional, so its claim can differ;
    // this region has such chunks, which is what the fix is about.
    println!("{claimed_mixed_but_trivial} of {total} chunks claimed Mixed but pack trivially");
    assert!(claimed_mixed_but_trivial > 0);
}
