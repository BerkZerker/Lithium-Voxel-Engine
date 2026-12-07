//! Tests of the stage pipeline: insertion, `generator.toml`, material
//! checks, the `scatter` stage.

use std::any::Any;
use std::sync::Arc;

use glam::IVec3;
use lithium_core::hash::StableHasher;
use lithium_core::state_hash::packed_hash;
use lithium_core::testutil::mat::{GRASS, STONE};
use lithium_core::{ChunkKind, GpuMaterial, MaterialRegistry};

use super::*;
use crate::generate_packed;
use crate::terrain::flora::top_voxel;
use crate::terrain::{ScatterConfig, StageConfig, StrataConfig, Terrain};

/// A one-voxel-wide pillar of `material` on the surface of column
/// `(0, 0)`, 2 m tall: the smallest useful game stage.
#[derive(Debug)]
struct Marker {
    material: u8,
}

impl GeneratorStage for Marker {
    fn name(&self) -> &str {
        "marker"
    }
    fn hash_params(&self, h: &mut StableHasher) {
        h.write_u32(self.material as u32);
    }
    fn bounds(&self, cx: &mut StageCx<'_>) {
        cx.above = cx.above.max(2.0);
    }
    fn fill(&self, cx: &mut StageCx<'_>, out: &mut ChunkBuilder) {
        if cx.lod != 0 || cx.base.x != 0 || cx.base.z != 0 {
            return;
        }
        let h = cx.columns().at(0, 0).h;
        let y0 = top_voxel(h, cx.vs) + 1 - cx.base.y;
        for y in y0.max(0)..(y0 + 32).min(64) {
            out.set(0, y as u32, 0, self.material);
        }
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// One ground height everywhere, 3 m: a game's own height stage (the
/// engine's is `relief`), under the scatter test.
#[derive(Debug)]
struct Level;

impl GeneratorStage for Level {
    fn name(&self) -> &str {
        "level"
    }
    fn hash_params(&self, h: &mut StableHasher) {
        h.write_u32(300);
    }
    fn bounds(&self, cx: &mut StageCx<'_>) {
        let base = glam::IVec2::new(cx.base.x, cx.base.z);
        let vs = cx.vs;
        cx.columns_mut().build_heights_by(base, vs, |_, _| 3.0);
        let (lo, hi) = (cx.columns().h_min, cx.columns().h_max);
        cx.h_min = cx.h_min.min(lo);
        cx.h_max = cx.h_max.max(hi);
        cx.top = cx.top.max(cx.h_max);
    }
    fn surface(&self, _terrain: &Terrain, _x: f32, _z: f32, at: &mut SurfaceAt) {
        at.ground = 3.0;
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn surface_chunk(g: &GeneratorPipeline) -> IVec3 {
    IVec3::new(0, (g.height_at(0.03, 0.03) * 16.0).floor() as i32 >> 6, 0)
}

#[test]
fn a_game_stage_inserts_writes_and_hashes() {
    let base = crate::testutil::world_pipeline(1);
    let mut g = base.clone();
    g.insert_after("trees", Arc::new(Marker { material: 42 }))
        .expect("insert");
    assert_eq!(g.position("marker"), base.position("trees").map(|i| i + 1));
    assert_eq!(g.stage::<Marker>().map(|m| m.material), Some(42));
    assert_ne!(g.stable_hash(), base.stable_hash());
    let c = surface_chunk(&g);
    let mut b = ChunkBuilder::new();
    let p = generate_packed(&g, 0, c, &mut b);
    let h = g.height_at(0.03, 0.03);
    let y = top_voxel(h, 1.0 / 16.0) + 1 - c.y * 64;
    b.clear();
    assert_eq!(g.generate(0, c, &mut b), ChunkKind::Mixed);
    assert_eq!(b.get(0, y as u32, 0), 42, "the marker stands on the ground");
    // Elsewhere the world is the default one, and removing the stage
    // gives back the default hashes.
    let other = c + IVec3::X;
    assert_eq!(
        packed_hash(&generate_packed(&g, 0, other, &mut b)),
        packed_hash(&generate_packed(&base, 0, other, &mut b))
    );
    assert!(g.remove("marker").expect("remove"));
    assert_eq!(g.stable_hash(), base.stable_hash());
    assert_eq!(
        packed_hash(&generate_packed(&g, 0, c, &mut b)),
        packed_hash(&generate_packed(&base, 0, c, &mut b))
    );
    assert_ne!(
        packed_hash(&p),
        packed_hash(&generate_packed(&g, 0, c, &mut b))
    );
}

#[test]
fn generator_toml_names_builtin_and_registered_kinds() {
    let mats = crate::testutil::world_materials();
    let mut reg = GeneratorRegistry::new();
    reg.register("marker", |t, m| {
        let name = t
            .get("material")
            .and_then(|v| v.as_str())
            .unwrap_or("stone");
        let material = m.id_of(name).ok_or_else(|| GenError::UnknownMaterial {
            stage: "marker".into(),
            material: name.into(),
        })?;
        Ok(Arc::new(Marker { material }) as Arc<dyn GeneratorStage>)
    })
    .expect("register");
    assert!(reg.register("marker", |_, _| unreachable!()).is_err());
    assert!(reg.register("relief", |_, _| unreachable!()).is_err());
    let text = r#"
        [[stage]]
        kind = "relief"
        [[stage]]
        kind = "strata"
        [[stage]]
        kind = "marker"
        material = "grass"
    "#;
    let g = GeneratorPipeline::from_toml(text, 5, &reg, &mats).expect("parse");
    assert_eq!(g.stage_names(), ["relief", "strata", "marker"]);
    assert_eq!(g.stage::<Marker>().map(|m| m.material), Some(GRASS));
    let err = |t: &str| GeneratorPipeline::from_toml(t, 5, &reg, &mats).unwrap_err();
    assert!(matches!(err("[[stage]]\nkind = \"lava\"\n"), GenError::UnknownKind(k) if k == "lava"));
    assert!(matches!(err("seed = 3\n"), GenError::Parse(_)));
    assert!(matches!(
        err("[[stage]]\nkind = \"caves\"\nmax_lodd = 1\n"),
        GenError::Stage { .. }
    ));
    // A trees stage lists its species (no built-in table since 31a4).
    let e = err("[[stage]]\nkind = \"trees\"\n");
    assert!(matches!(e, GenError::Invalid { .. }), "{e:?}");
    let e = err("[[stage]]\nkind = \"props\"\n");
    assert!(matches!(e, GenError::Requires { .. }), "{e:?}");
    assert!(matches!(
        err("[[stage]]\nkind = \"relief\"\n[[stage]]\nkind = \"relief\"\n"),
        GenError::Duplicate(_)
    ));
    assert!(matches!(
        err("[[stage]]\nkind = \"marker\"\nmaterial = \"unobtainium\"\n"),
        GenError::UnknownMaterial { .. }
    ));
    reg.close();
    assert_eq!(
        reg.register("late", |_, _| unreachable!()).unwrap_err(),
        GenError::Closed
    );
}

#[test]
fn packs_that_renumber_builtin_materials_are_refused() {
    let g = crate::testutil::world_pipeline(1);
    g.check_materials(&crate::testutil::world_materials())
        .expect("the built-in table fits the default stages");
    // A pack whose first material is not stone.
    let mut text = String::from("[[material]]\nname = \"air\"\n[[material]]\nname = \"basalt\"\n");
    text.push_str("albedo = [0.2, 0.2, 0.2]\n");
    let pack = MaterialRegistry::from_toml(&text).expect("pack");
    let e = g.check_materials(&pack).unwrap_err();
    assert!(
        matches!(&e, GenError::Material { stage, material, id, found }
            if stage == "strata" && material == "stone" && *id == STONE && found.as_deref() == Some("basalt")),
        "{e}"
    );
}

/// A level world with scatter columns: columns of the scatter material
/// stand on the ground, and unaligned boxes agree with chunks (the stage
/// is a pure function of the voxel).
#[test]
fn scatter_stage() {
    let mut mats = crate::testutil::world_materials();
    let crystal = mats
        .register(
            "crystal",
            GpuMaterial::diffuse_srgb([0.6, 0.3, 0.9]),
            Default::default(),
        )
        .expect("register");
    let config = TerrainConfig {
        seed: 9,
        stages: vec![
            StageConfig::Strata(StrataConfig::default()),
            StageConfig::Scatter(ScatterConfig {
                material: "crystal".into(),
                cell_cm: 400,
                chance_permille: 1000,
                ..Default::default()
            }),
        ],
    };
    let mut g = GeneratorPipeline::from_config(&config, &mats).expect("pipeline");
    g.insert(0, Arc::new(Level)).expect("insert");
    assert_eq!(g.height_at(123.0, -45.0), 3.0);
    assert_eq!(g.water_at(1.0, 1.0), None);
    let mut b = ChunkBuilder::new();
    assert_eq!(g.generate(0, IVec3::new(0, 0, 0), &mut b), ChunkKind::Mixed);
    let n = b.voxels().iter().filter(|&&m| m == crystal).count();
    assert!(n > 1000, "{n} crystal voxels in the chunk at the origin");
    // Above the tallest column the sky is empty; deep below, stone.
    assert_eq!(g.generate(0, IVec3::new(0, 2, 0), &mut b), ChunkKind::Empty);
    assert_eq!(
        g.generate(0, IVec3::new(0, -2, 0), &mut b),
        ChunkKind::Uniform(STONE)
    );
    // Border agreement: a box straddling four chunks.
    let off = IVec3::new(32, 0, 32);
    let mut c = ChunkBuilder::new();
    g.generate_box(0, off, &mut c);
    let mut chunks = std::collections::BTreeMap::new();
    for (cz, cx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        g.generate(0, IVec3::new(cx, 0, cz), &mut b);
        chunks.insert((cx, cz), b.voxels().to_vec());
    }
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let v = off + IVec3::new(x, y, z);
                let ch = v.div_euclid(IVec3::splat(64));
                let l = v - ch * 64;
                let want = chunks[&(ch.x, ch.z)][(l.x + l.y * 64 + l.z * 4096) as usize];
                assert_eq!(c.get(x as u32, y as u32, z as u32), want, "voxel {v}");
            }
        }
    }
    // The level pipeline has no trees, blades or springs.
    let mut trees = Vec::new();
    g.trees_in_box(
        glam::Vec3::splat(-50.0),
        glam::Vec3::splat(50.0),
        &mut trees,
    );
    assert!(trees.is_empty());
    assert!(g.blade_at(3, 3, &mut ColumnScratch::default()).is_none());
}

#[test]
fn with_seed_keeps_the_stages() {
    let mut g = crate::testutil::world_pipeline(1);
    g.remove("water").expect("remove");
    let h = g.with_seed(2);
    assert_eq!(h.stage_names(), g.stage_names());
    assert_eq!(h.seed(), 2);
    assert_ne!(h.stable_hash(), g.stable_hash());
    assert_eq!(h.with_seed(1).stable_hash(), g.stable_hash());
}
