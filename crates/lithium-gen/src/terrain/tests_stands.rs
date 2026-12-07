//! Vegetation: tree size classes and closed forest stands.

use glam::Vec3;

use super::config::StageConfig;
use super::trees::species::{SizeClassConfig, SpeciesConfig};
use super::trees::{TREE_MAX_HEIGHT, TREE_REACH, Tree, TreesConfig};
use crate::GeneratorPipeline;
use crate::testutil::{world_config, world_materials};

const SEED: u64 = 7;

fn class(name: &str, weight: u32, height: [u32; 2], trunk: u32, crown: u32) -> SizeClassConfig {
    SizeClassConfig {
        name: name.into(),
        weight,
        height_permille: height,
        trunk_permille: trunk,
        crown_permille: crown,
        ..Default::default()
    }
}

fn classes() -> Vec<SizeClassConfig> {
    vec![
        class("sapling", 15, [200, 350], 350, 350),
        class("young", 25, [450, 650], 600, 650),
        class("mature", 45, [950, 1050], 1000, 1000),
        class("veteran", 12, [1200, 1400], 1500, 1300),
        class("emergent", 5, [1700, 2000], 1800, 1400),
    ]
}

/// The test world with `edit` applied to its `trees` and `biomes` stages.
fn world(
    edit: impl FnOnce(&mut TreesConfig, &mut super::biomes::BiomesConfig),
) -> GeneratorPipeline {
    let mut config = world_config(SEED);
    let (mut trees, mut biomes) = (None, None);
    for s in &mut config.stages {
        match s {
            StageConfig::Trees(t) => trees = Some(t),
            StageConfig::Biomes(b) => biomes = Some(b),
            _ => {}
        }
    }
    edit(trees.expect("trees stage"), biomes.expect("biomes stage"));
    config.build(&world_materials()).expect("the world builds")
}

/// The middle of a forest of the test world: the first point of a coarse
/// scan with the forest biome clear of its neighbours and a dry soil.
fn forest_centre() -> (f32, f32) {
    let g = world(|_, _| {});
    let t = g.terrain();
    let table = t.biomes.as_deref().expect("biomes");
    for iz in -60..60 {
        for ix in -60..60 {
            let (x, z) = (ix as f32 * 64.0, iz as f32 * 64.0);
            let y = t.fields.height(x, z);
            let m = table.at(&t.fields, x, z, y);
            if table.biomes[m.a as usize].name == "forest"
                && m.w < 0.05
                && y > t.fields.sea_level + 3.0
            {
                return (x, z);
            }
        }
    }
    panic!("the test world has no forest within 4 km");
}

/// The trees of a 300 m square in the forest.
fn forest_trees(g: &GeneratorPipeline) -> Vec<std::sync::Arc<Tree>> {
    let (x, z) = forest_centre();
    let mut out = Vec::new();
    g.trees_in_box(
        Vec3::new(x - 150.0, -100.0, z - 150.0),
        Vec3::new(x + 150.0, 300.0, z + 150.0),
        &mut out,
    );
    out.retain(|t| !t.shrub);
    out
}

fn oak(c: &mut TreesConfig) -> &mut SpeciesConfig {
    c.species.iter_mut().find(|s| s.name == "oak").unwrap()
}

fn key(t: &Tree) -> (i32, i32, u8, u32, usize) {
    (
        t.cell.0,
        t.cell.1,
        t.species,
        t.trunk_height.to_bits(),
        t.leaves.len(),
    )
}

#[test]
fn species_without_classes_grow_as_before() {
    let plain = world(|_, _| {});
    let pine_sized = world(|t, _| {
        t.species
            .iter_mut()
            .find(|s| s.name == "pine")
            .unwrap()
            .sizes = classes();
    });
    let oaks = |g: &GeneratorPipeline| {
        let mut v: Vec<_> = forest_trees(g)
            .iter()
            .filter(|t| {
                g.terrain().trees.as_deref().unwrap().species[t.species as usize].name == "oak"
            })
            .map(|t| key(t))
            .collect();
        v.sort();
        v
    };
    let (a, b) = (oaks(&plain), oaks(&pine_sized));
    assert!(a.len() > 20, "oaks grow: {}", a.len());
    assert_eq!(a, b, "classes on the pine leave the oaks alone");
}

#[test]
fn size_classes_spread_the_heights_and_widen_the_bounds() {
    let plain = world(|_, _| {});
    let sized = world(|t, _| {
        for s in &mut t.species {
            if s.name == "oak" {
                s.sizes = classes();
            }
        }
    });
    let set = sized.terrain().trees.as_deref().unwrap();
    assert!(set.max_height > TREE_MAX_HEIGHT && set.reach > TREE_REACH);
    let plain_set = plain.terrain().trees.as_deref().unwrap();
    assert_eq!(
        (plain_set.max_height, plain_set.reach),
        (TREE_MAX_HEIGHT, TREE_REACH)
    );
    let heights = |g: &GeneratorPipeline| {
        let mut v: Vec<f32> = forest_trees(g)
            .iter()
            .filter(|t| {
                g.terrain().trees.as_deref().unwrap().species[t.species as usize].name == "oak"
            })
            .map(|t| t.trunk_height)
            .collect();
        v.sort_by(f32::total_cmp);
        v
    };
    let (a, b) = (heights(&plain), heights(&sized));
    let ratio = |v: &[f32]| v[v.len() * 9 / 10] / v[v.len() / 10];
    assert!(ratio(&a) < 1.7, "one size: {}", ratio(&a));
    assert!(ratio(&b) > 2.5, "saplings to veterans: {}", ratio(&b));
    for t in forest_trees(&sized) {
        let (lo, hi) = t.aabb();
        assert!(hi.y <= t.base.y + set.max_height, "{:?}", t.cell);
        assert!(
            lo.x >= t.base.x - set.reach && hi.x <= t.base.x + set.reach,
            "{:?}",
            t.cell
        );
        assert!(
            lo.z >= t.base.z - set.reach && hi.z <= t.base.z + set.reach,
            "{:?}",
            t.cell
        );
    }
}

#[test]
fn a_class_with_a_biome_weight_follows_it() {
    let g = world(|t, _| {
        let s = oak(t);
        s.sizes = classes();
        // No emergents anywhere, no saplings in the forest.
        s.sizes[4].weight = 0;
        s.sizes[0].biomes.insert("forest".into(), 0);
    });
    let set = g.terrain().trees.as_deref().unwrap();
    let oak = set.species.iter().position(|s| s.name == "oak").unwrap();
    let forest = ["meadow", "forest"].iter().position(|b| *b == "forest");
    let biomes = &g.terrain().biomes.as_deref().unwrap().biomes;
    let forest = biomes
        .iter()
        .position(|b| b.name == "forest")
        .or(forest)
        .unwrap();
    for h in 0..2000u32 {
        let z = set.species[oak]
            .size_class(forest, false, h.wrapping_mul(2_654_435_761))
            .unwrap();
        assert!(z.height.1 < 1.5, "no emergent");
        assert!(z.height.0 > 0.3, "no sapling in the forest: {:?}", z.height);
    }
}

/// Closed stands in the forest, with their own grid.
fn with_stands(t: &mut TreesConfig, b: &mut super::biomes::BiomesConfig) {
    t.stand_cell_cm = 600;
    for biome in &mut b.biomes {
        if biome.name == "forest" {
            biome.stand.closed_permille = 700;
            biome.stand.trees_permille = 950;
        }
    }
}

#[test]
fn closed_stands_hold_more_trees_and_a_stand_grid_fills_them() {
    let plain = world(|_, _| {});
    let stands = world(with_stands);
    let (a, b) = (forest_trees(&plain).len(), forest_trees(&stands).len());
    assert!(b > a * 12 / 10, "closed stands add trees: {a} -> {b}");
    // The stand field is a share-driven noise in 0..=1.
    let f = &stands.terrain().fields;
    let at = |share: f32| {
        let mut n = 0;
        for i in 0..400 {
            let (x, z) = (i as f32 * 37.0, i as f32 * 53.0 - 5000.0);
            let s = f.stand(x, z, share);
            assert!((0.0..=1.0).contains(&s));
            n += (s > 0.5) as u32;
        }
        n
    };
    assert!(
        at(0.0) < at(0.5) && at(0.5) < at(1.0),
        "{} {} {}",
        at(0.0),
        at(0.5),
        at(1.0)
    );
}

#[test]
fn a_pack_without_stands_keeps_its_tree_chance() {
    let g = world(|_, _| {});
    let t = g.terrain();
    for i in 0..300 {
        let (x, z) = (i as f32 * 29.0 - 4000.0, i as f32 * 41.0 - 6000.0);
        let y = t.fields.height(x, z);
        let (open, closed, stand) = t.tree_chance_at(x, z, y);
        assert_eq!((open, stand), (closed, 0.0));
        assert_eq!(t.forest_at(x, z, y), open);
    }
}

#[test]
fn bad_size_classes_are_refused() {
    let bad = |edit: fn(&mut Vec<SizeClassConfig>)| {
        let mut config = world_config(SEED);
        for s in &mut config.stages {
            if let StageConfig::Trees(t) = s {
                let sizes = &mut oak(t).sizes;
                *sizes = classes();
                edit(sizes);
            }
        }
        config.build(&world_materials()).is_err()
    };
    assert!(bad(|s| s[0].height_permille = [400, 200]));
    assert!(bad(|s| s[1].crown_permille = 0));
    assert!(bad(|s| s[2].trunk_permille = 9000));
    assert!(bad(|s| s.extend((0..4).map(|_| class(
        "x",
        1,
        [1000, 1000],
        1000,
        1000
    )))));
    assert!(!bad(|_| {}));
}

/// A plant grid's cell function.
type Grow = fn(&super::Terrain, &super::trees::TreeSet, i32, i32) -> Option<Tree>;

/// The plant caps turn away no cell that holds a plant: every cell of the
/// three grids over a kilometre around the forest, with stands and
/// without, grows the same plant as with caps that turn nothing away.
#[test]
fn the_plant_caps_turn_away_only_empty_cells() {
    let (x, z) = forest_centre();
    let edits: [fn(&mut TreesConfig, &mut super::biomes::BiomesConfig); 2] =
        [|_, _| {}, with_stands];
    for edit in edits {
        let g = world(edit);
        let mut open = world(edit);
        std::sync::Arc::get_mut(&mut open.terrain)
            .expect("a new pipeline's terrain is not shared")
            .plant_caps = super::trees::PlantCaps::OPEN;
        let (t, o) = (g.terrain(), open.terrain());
        let set = t.trees.as_deref().expect("trees");
        let grids: [(f32, Grow); 3] = [
            (set.tree_cell, Tree::for_cell),
            (set.shrub_cell, Tree::shrub_for_cell),
            (set.stand_cell, Tree::stand_for_cell),
        ];
        for (k, (cell, grow)) in grids.into_iter().enumerate() {
            if cell <= 0.0 {
                continue;
            }
            let (c0, n) = (((x - 500.0) / cell) as i32, (1000.0 / cell) as i32);
            let (k0, mut grown) = (((z - 500.0) / cell) as i32, 0);
            for cz in k0..k0 + n {
                for cx in c0..c0 + n {
                    let a = grow(t, set, cx, cz);
                    assert_eq!(a, grow(o, set, cx, cz), "grid {k}, cell {cx}, {cz}");
                    grown += a.is_some() as u32;
                }
            }
            assert!(grown > 100, "grid {k}: {grown} plants");
        }
    }
}

/// A chunk column's rows find the same plants through the column's cache
/// as without it, in either order of rows.
#[test]
fn a_column_finds_each_rows_plants() {
    let g = world(with_stands);
    let t = g.terrain();
    let (x, z) = forest_centre();
    let y = t.fields.height(x, z);
    let rows: Vec<(Vec3, Vec3)> = (-3..3)
        .map(|i| {
            let lo = Vec3::new(x - 260.0, y + i as f32 * 8.0, z - 250.0);
            (lo, lo + Vec3::new(510.0, 8.0, 500.0))
        })
        .collect();
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut found = 0;
    for &(lo, hi) in rows.iter().chain(rows.iter().rev()) {
        super::trees::trees_in_column(t, 3, 0, lo, hi, &mut a);
        super::trees::trees_in_box(t, lo, hi, &mut b);
        assert!(a.len() == b.len() && a.iter().zip(&b).all(|(p, q)| p == q));
        found += a.len();
    }
    assert!(found > 1000, "{found} plants");
}

/// The far levels' settings left at 0 keep the pipeline's hash, so a pack
/// that names them unset is the same world as one without.
#[test]
fn the_far_level_settings_at_zero_keep_the_pipeline_hash() {
    let plain = world(|_, _| {});
    let named = world(|t, _| {
        t.coarse_stands_from_lod = 0;
        t.no_shrubs_from_lod = 0;
    });
    assert_eq!(plain.stable_hash(), named.stable_hash());
    let coarse = world(|t, _| t.coarse_stands_from_lod = 6);
    assert_ne!(plain.stable_hash(), coarse.stable_hash());
}

/// From `coarse_stands_from_lod` the stands grow from the coarse grid
/// (a quarter of the cells, twice the crown) and from
/// `no_shrubs_from_lod` no shrub grows; finer levels keep their plants.
#[test]
fn the_far_levels_grow_coarse_stands_and_no_shrubs() {
    let stands = world(with_stands);
    let far = world(|t, b| {
        with_stands(t, b);
        t.coarse_stands_from_lod = 6;
        t.no_shrubs_from_lod = 6;
    });
    let (x, z) = forest_centre();
    let y = stands.terrain().fields.height(x, z);
    let lo = Vec3::new(x - 260.0, y - 20.0, z - 250.0);
    let hi = lo + Vec3::new(510.0, 60.0, 500.0);
    let grow = |g: &GeneratorPipeline, lod: u8| {
        let mut out = Vec::new();
        super::trees::trees_in_column(g.terrain(), 3, lod, lo, hi, &mut out);
        out
    };
    let (a, b) = (grow(&stands, 5), grow(&far, 5));
    assert!(a.len() == b.len() && a.iter().zip(&b).all(|(p, q)| p == q));
    let set = far.terrain().trees.as_deref().expect("trees");
    let fine = |p: &Tree| (p.aabb().1 - p.aabb().0).x;
    let (a, b) = (grow(&stands, 6), grow(&far, 6));
    let shrubs = |v: &[std::sync::Arc<Tree>]| v.iter().filter(|p| p.shrub).count();
    assert!(
        shrubs(&a) > 100 && shrubs(&b) == 0,
        "{} {}",
        shrubs(&a),
        shrubs(&b)
    );
    let stand = |v: &[std::sync::Arc<Tree>]| {
        v.iter()
            .filter(|p| !p.shrub)
            .map(|p| fine(p))
            .collect::<Vec<_>>()
    };
    let (sa, sb) = (stand(&a), stand(&b));
    assert!(
        sb.len() * 2 < sa.len(),
        "fewer trees: {} -> {}",
        sa.len(),
        sb.len()
    );
    let mean = |v: &[f32]| v.iter().sum::<f32>() / v.len() as f32;
    assert!(
        mean(&sb) > 1.3 * mean(&sa),
        "wider crowns: {} -> {}",
        mean(&sa),
        mean(&sb)
    );
    assert!(set.coarse_stands(6) && !set.coarse_stands(5) && !set.shrubs(6) && set.shrubs(5));
}
