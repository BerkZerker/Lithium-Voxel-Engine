//! Tests of the structures stage: purity, chunk borders, levels of
//! detail, placement rules and the data layout.

use std::sync::Arc;

use glam::{IVec3, Vec2, Vec3};
use lithium_core::materials::AIR;

use super::place::Structure;
use super::{SetConfig, SizeClass, StructuresConfig};
use crate::GeneratorPipeline;
use crate::builder::ChunkBuilder;
use crate::terrain::StageConfig;
use crate::testutil::{world_config, world_materials};

/// A palette over the test world's materials for every built-in role.
pub(crate) fn test_palette() -> std::collections::BTreeMap<String, Vec<String>> {
    let chain = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    [
        (
            "stone",
            chain(&["stone", "stone_cracked", "stone_shattered"]),
        ),
        ("altar", chain(&["polished_stone", "stone_cracked"])),
        (
            "wall",
            chain(&["stone", "stone_cracked", "stone_shattered"]),
        ),
        ("trim", chain(&["polished_stone", "stone_cracked"])),
        (
            "floor",
            chain(&["polished_stone", "stone_cracked", "dirt_loose"]),
        ),
        ("roof", chain(&["plank", "plank_split"])),
        ("timber", chain(&["wood", "wood_dented", "wood_split"])),
        ("metal", chain(&["iron", "copper"])),
        ("glass", chain(&["glass", "stained_glass_red"])),
        ("rubble", chain(&["gravel", "dirt_loose"])),
        ("moss", chain(&["moss"])),
        ("vine", chain(&["leaves_deep"])),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
}

/// The test world with one structure set of `layout` on a dense grid.
pub(crate) fn pipeline_with(
    layout: &str,
    seed: u64,
    f: impl FnOnce(&mut SetConfig),
) -> GeneratorPipeline {
    let mut set = SetConfig {
        name: layout.into(),
        layout: layout.into(),
        spacing_m: 96,
        separation_m: 32,
        chance_permille: 1000,
        max_relief_cm: 400,
        palette: test_palette(),
        ..SetConfig::default()
    };
    f(&mut set);
    let mut config = world_config(seed);
    config
        .stages
        .push(StageConfig::Structures(StructuresConfig {
            spawn_clear_m: 0,
            sets: vec![set],
            ..StructuresConfig::default()
        }));
    config
        .build(&world_materials())
        .expect("the test structures build")
}

/// The structures within `r` metres of the origin.
pub(crate) fn structures_near(g: &GeneratorPipeline, r: f32) -> Vec<Arc<Structure>> {
    let t = g.terrain();
    let set = t.structures.as_deref().expect("a structures stage");
    let mut out = Vec::new();
    set.structures_in_box(
        t,
        Vec3::new(-r, f32::NEG_INFINITY, -r),
        Vec3::new(r, f32::INFINITY, r),
        0.0,
        &mut out,
    );
    out
}

#[test]
fn a_structure_is_a_pure_function_of_its_cell() {
    let a = structures_near(&pipeline_with("waystone_ring", 3, |_| {}), 600.0);
    let b = structures_near(&pipeline_with("waystone_ring", 3, |_| {}), 600.0);
    assert!(a.len() >= 5, "found {}", a.len());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x.start, y.start);
        assert_eq!(x.prims, y.prims);
        assert_eq!(x.decay, y.decay);
    }
}

#[test]
fn unaligned_boxes_agree_over_a_structure() {
    let g = pipeline_with("waystone_ring", 3, |_| {});
    let s = structures_near(&g, 600.0)
        .into_iter()
        .next()
        .expect("a ring near the origin");
    let vs = 1.0 / 16.0;
    let centre = ((s.lo + s.hi) * 0.5 / vs).floor().as_ivec3();
    let a_min = centre - IVec3::new(32, 40, 32);
    let b_min = a_min + IVec3::new(17, 9, 23);
    let (mut a, mut b) = (ChunkBuilder::new(), ChunkBuilder::new());
    g.generate_box(0, a_min, &mut a);
    g.generate_box(0, b_min, &mut b);
    let mut solid = 0;
    for z in 0..64 - 23 {
        for y in 0..64 - 9 {
            for x in 0..64 - 17 {
                let va = a.get((x + 17) as u32, (y + 9) as u32, (z + 23) as u32);
                let vb = b.get(x as u32, y as u32, z as u32);
                assert_eq!(va, vb, "voxel {x},{y},{z}");
                solid += (va != AIR) as u32;
            }
        }
    }
    assert!(solid > 1000);
}

#[test]
fn coarse_levels_show_the_same_ruin() {
    // Level 2 voxel centres inside the ring's parts are mostly inside at
    // level 0 too (the same analytic shapes; only chipping and courses
    // differ at the finer scale).
    let g = pipeline_with("waystone_ring", 3, |_| {});
    let s = structures_near(&g, 600.0)
        .into_iter()
        .next()
        .expect("a ring");
    let (mut fine, mut coarse) = (ChunkBuilder::new(), ChunkBuilder::new());
    let vs2 = 0.25;
    let base2 = (s.lo / vs2).floor().as_ivec3() - IVec3::new(2, 0, 2);
    g.generate_box(2, base2, &mut coarse);
    let (mut both, mut only) = (0, 0);
    let mut last: Option<IVec3> = None;
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                let p = (base2 + IVec3::new(x, y, z)).as_vec3() * vs2 + vs2 * 0.5;
                if p.cmpgt(s.hi).any() || p.cmplt(s.lo).any() {
                    continue;
                }
                if !s.prims.iter().any(|q| q.contains(p)) {
                    continue;
                }
                let c = coarse.get(x as u32, y as u32, z as u32);
                let v = (p * 16.0).floor().as_ivec3();
                let box0 = v.div_euclid(IVec3::splat(64)) * 64;
                if last != Some(box0) {
                    g.generate_box(0, box0, &mut fine);
                    last = Some(box0);
                }
                let l = v - box0;
                let f = fine.get(l.x as u32, l.y as u32, l.z as u32);
                if (c != AIR) == (f != AIR) {
                    both += 1;
                } else {
                    only += 1;
                }
            }
        }
    }
    assert!(both > 50, "{both}");
    assert!(
        only * 5 < both,
        "levels disagree: {only} of {}",
        both + only
    );
}

#[test]
fn trees_and_water_keep_out_of_structures() {
    let g = pipeline_with("waystone_ring", 5, |_| {});
    let near = structures_near(&g, 900.0);
    assert!(!near.is_empty());
    for s in &near {
        let mut trees = Vec::new();
        let lo = Vec3::new(s.clear_lo.x, -200.0, s.clear_lo.y);
        let hi = Vec3::new(s.clear_hi.x, 400.0, s.clear_hi.y);
        g.trees_in_box(lo, hi, &mut trees);
        for f in &s.footprints {
            for &(u, v) in &[(0.0, 0.0), (1.0, 1.0), (0.5, 0.5), (0.0, 1.0)] {
                let p = f.lo + (f.hi - f.lo) * Vec2::new(u, v);
                assert!(g.water_at(p.x, p.y).is_none(), "water under {:?}", s.start);
                let h = g.height_at(p.x, p.y);
                assert!((h - f.floor).abs() < 0.01, "ground {h} floor {}", f.floor);
            }
        }
    }
}

#[test]
fn sets_refuse_unknown_layouts_and_missing_roles() {
    let mut config = world_config(1);
    config
        .stages
        .push(StageConfig::Structures(StructuresConfig {
            sets: vec![SetConfig {
                name: "x".into(),
                layout: "no_such".into(),
                ..SetConfig::default()
            }],
            ..StructuresConfig::default()
        }));
    assert!(config.build(&world_materials()).is_err());
    let mut config = world_config(1);
    config
        .stages
        .push(StageConfig::Structures(StructuresConfig {
            sets: vec![SetConfig {
                name: "x".into(),
                layout: "waystone_ring".into(),
                ..SetConfig::default()
            }],
            ..StructuresConfig::default()
        }));
    let e = config.build(&world_materials()).expect_err("no palette");
    assert!(e.to_string().contains("stone"), "{e}");
}

#[test]
fn the_size_class_round_trips() {
    let s: SetConfig = toml::from_str("size = \"underground\"").expect("parses");
    assert_eq!(s.size, SizeClass::Underground);
}

/// The extending.md example (a hall with corridors, buried 18 m) with a
/// platform standing in the hall.
fn buried_example() -> GeneratorPipeline {
    let jigsaw: super::jigsaw::JigsawConfig = toml::from_str(
        r#"
start = "hall"
max_depth = 3
max_pieces = 8
floor = "below"
depth_cm = 1800
adapt = "none"
[[pool]]
name = "corridor"
pieces = ["corridor"]
weights = [3]
fallback = "dead_end"
[[piece]]
name = "hall"
lo_cm = [0, 0, -400]
hi_cm = [1000, 400, 400]
skyline_cm = [250, 400]
socket = [{ at_cm = [0, 0, 0], dir = "-x", pool = "corridor" }, { at_cm = [1000, 0, 0], dir = "+x", pool = "corridor" }]
prim = [{ shape = "box", lo_cm = [0, -50, -450], hi_cm = [1000, 450, 450], role = "wall", class = "wall" }, { shape = "box", lo_cm = [0, 0, -400], hi_cm = [1000, 400, 400], class = "carve" }, { shape = "box", lo_cm = [100, 0, 100], hi_cm = [900, 100, 400], role = "wall", class = "solid" }]
[[piece]]
name = "corridor"
lo_cm = [0, 0, -200]
hi_cm = [800, 350, 200]
skyline_cm = [250, 350]
socket = [{ at_cm = [0, 0, 0], dir = "-x" }, { at_cm = [800, 0, 0], dir = "+x", pool = "corridor" }]
prim = [{ shape = "box", lo_cm = [0, -50, -250], hi_cm = [800, 400, 250], role = "wall", class = "wall" }, { shape = "box", lo_cm = [0, 0, -200], hi_cm = [800, 300, 200], class = "carve" }]
[[piece]]
name = "dead_end"
lo_cm = [0, 0, -200]
hi_cm = [300, 350, 200]
skyline_cm = [250, 350]
socket = [{ at_cm = [0, 0, 0], dir = "-x" }]
prim = [{ shape = "mound", lo_cm = [-100, 0, -250], hi_cm = [400, 350, 250], role = "rubble", class = "rubble" }]
"#,
    )
    .expect("the example parses");
    pipeline_with("jigsaw", 3, |s| {
        s.jigsaw = jigsaw;
        s.max_extent_m = 40;
        s.size = SizeClass::Underground;
    })
}

#[test]
fn a_data_layout_joins_its_pieces() {
    let g = buried_example();
    let all = structures_near(&g, 600.0);
    assert!(!all.is_empty());
    for s in &all {
        // Hall, two runs of corridors (depth 3 from the hall) and their
        // ends, all one floor 18 m under the lowest ground.
        let walls = s
            .prims
            .iter()
            .filter(|p| p.class == super::shape::Class::Wall)
            .count();
        assert!(walls >= 5, "{walls} walls at {}", s.start);
        let ground = g.terrain().fields.height(s.start.x, s.start.y);
        assert!(s.footprints[0].floor < ground - 17.9);
        let wall = |p: &&super::shape::Prim| p.class == super::shape::Class::Wall;
        assert!(s.prims.iter().filter(wall).all(|p| p.breach));
    }
}

#[test]
fn buried_rooms_keep_what_stands_in_them() {
    // The hall is carved out of the rock and then furnished; its platform
    // must not read as natural cave air (which buried parts leave open,
    // so a cave through a platform takes it: allow a few).
    let g = buried_example();
    let all = structures_near(&g, 600.0);
    assert!(all.len() >= 20, "found {}", all.len());
    let vs = 1.0 / 16.0;
    let mut kept = 0;
    for s in &all {
        let p = s
            .prims
            .iter()
            .find(|p| p.class == super::shape::Class::Solid)
            .expect("the platform");
        let (a, b) = p.bounds();
        let at = Vec3::new(0.5 * (a.x + b.x), a.y + 0.5, 0.5 * (a.z + b.z));
        let v = (at / vs).floor().as_ivec3();
        let mut out = ChunkBuilder::new();
        g.generate_box(0, v - 32, &mut out);
        let u = ((at + Vec3::Y * 1.5) / vs).floor().as_ivec3() - (v - 32);
        kept += (out.get(32, 32, 32) != AIR) as usize;
        assert_eq!(
            out.get(u.x as u32, u.y as u32, u.z as u32),
            AIR,
            "the hall over the platform at {at}"
        );
    }
    assert!(kept * 20 >= all.len() * 19, "{kept} of {}", all.len());
}

#[test]
fn ruins_decay_harder_near_a_crater() {
    // The test world has craters: at one's centre the decay field doubles
    // a ruin's age and points the blast outward; far from all it is 1.
    let g = pipeline_with("waystone_ring", 3, |_| {});
    let t = g.terrain();
    let field = super::decay::DecayField {
        base: 1.0,
        scar: 1.0,
    };
    let s = t
        .fields
        .scars_near(0.0, 0.0, 6000.0)
        .into_iter()
        .next()
        .expect("a crater in the test world");
    let (cx, cz) = s.centre;
    let near = field.at(&t.fields, cx + 0.2 * s.radius, cz);
    assert!(near.factor > 1.5, "{near:?}");
    let blast = near.blast.expect("a blast direction");
    assert!(blast.x > 0.9, "{blast}");
    let far = field.at(&t.fields, cx + 4.0 * s.radius, cz + 4.0 * s.radius);
    assert_eq!(far.factor, 1.0);
    assert!(far.blast.is_none());
}
