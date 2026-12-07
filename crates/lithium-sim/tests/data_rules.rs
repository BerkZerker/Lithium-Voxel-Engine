//! Rules from data: `rules.toml` picks the built-in rules and adds
//! transform rules; a pack without a rule's materials is refused with the
//! rule named.

mod common;

use std::sync::Arc;

use glam::{DVec3, IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{Anchor, Edit, EditHistory, MaterialRegistry};
use lithium_sim::rules::{BUILTIN_RULES, RulesFile, builtins_with};
use lithium_sim::{RuleError, SimConfig, Simulation, TerrainGrowth};

use common::*;

fn growth() -> Arc<TerrainGrowth> {
    Arc::new(TerrainGrowth::new(Arc::new(
        lithium_gen::testutil::world_pipeline(1),
    )))
}

/// The example pack's file, which the tests run, lists every built-in
/// rule and no data rule, and builds on the test world's materials.
#[test]
fn the_example_file_is_every_builtin() {
    let mats = lithium_gen::testutil::world_materials();
    let file = example_rules();
    let all: Vec<String> = BUILTIN_RULES.iter().map(|(_, n)| n.to_string()).collect();
    assert_eq!(file.builtins, Some(all));
    assert!(file.rule.is_empty());
    file.check(&mats)
        .expect("every fuel row names a test material");
    file.build(&mats, growth()).unwrap();
}

/// `[roles]` and `[[fuel]]` are required in a file; a role may name any
/// material, and a fuel row naming a material the pack lacks is refused.
#[test]
fn roles_and_fuel_come_from_the_file() {
    let mats = lithium_gen::testutil::world_materials();
    let full = EXAMPLE_RULES;
    let cut = |from: &str| {
        let i = full.find(from).expect("section");
        let j = full[i + 1..].find("\n[").map_or(full.len(), |j| i + 1 + j);
        format!("{}{}", &full[..i], &full[j..])
    };
    let no_roles = cut("[roles]");
    assert!(
        RulesFile::from_toml(&no_roles)
            .unwrap_err()
            .to_string()
            .contains("roles"),
        "a file without [roles] is refused"
    );
    let no_fuel = full.replace("[[fuel]]", "[[nofuel]]");
    assert!(RulesFile::from_toml(&no_fuel).is_err());
    // Dirt played by sand: the grass rules now need sand, which exists.
    let mut file = RulesFile::from_toml(full).unwrap();
    file.roles.dirt = "sand".into();
    file.build(&mats, growth())
        .expect("any material may play a role");
    file.roles.dirt = "unobtainium".into();
    assert_eq!(
        file.build(&mats, growth()).unwrap_err(),
        RuleError::MissingMaterial {
            rule: "grass_spread".into(),
            material: "unobtainium".into()
        }
    );
    let mut file = RulesFile::from_toml(full).unwrap();
    file.fuel[0].product = "unobtainium".into();
    assert!(file.check(&mats).is_err());
    // The registry keeps the fire's ember and fuel for other fire setters.
    let r = example_rules().build(&mats, growth()).unwrap();
    let ign = r.ignition().expect("built-in rules set the ignition");
    assert_eq!(Some(ign.ember), mats.id_of("ember"));
    let wood = mats.id_of("wood").unwrap() as usize;
    assert_eq!(ign.fuel.fuel[wood].product, mats.id_of("charcoal").unwrap());
}

#[test]
fn missing_materials_name_the_rule() {
    // A pack without dirt can run fire but not the grass rules.
    let mut text = String::from("[[material]]\nname = \"air\"\n");
    for m in ["ember", "ember_dying", "ash", "charcoal", "grass"] {
        text.push_str(&format!(
            "[[material]]\nname = {m:?}\nalbedo = [0.5, 0.5, 0.5]\n"
        ));
    }
    let text = text.as_str();
    let mats = MaterialRegistry::from_toml(text).unwrap();
    let file = example_rules();
    let fire = builtins_with(
        &["fire_ignite", "fire_burn", "ember_place"],
        &mats,
        growth(),
        &file,
    );
    assert_eq!(fire.unwrap().len(), 3);
    let grass = builtins_with(&["grass_spread"], &mats, growth(), &file).unwrap_err();
    assert_eq!(
        grass,
        RuleError::MissingMaterial {
            rule: "grass_spread".into(),
            material: "dirt".into()
        }
    );
    // Without lava the lava rules are left out, not refused.
    assert_eq!(
        builtins_with(&["lava_flow", "lava_cool"], &mats, growth(), &file)
            .unwrap()
            .len(),
        0
    );
    assert!(matches!(
        builtins_with(&["lava_quench"], &mats, growth(), &file),
        Err(RuleError::UnknownBuiltin(_))
    ));
}

/// Loose sand sets into stone over time, but not while gravel touches
/// it; generated terrain is never touched
/// (`disturbed`).
#[test]
fn a_transform_rule_runs_from_data() {
    let text = r#"
        builtins = []
        [[rule]]
        kind = "transform"
        name = "test_sand_sets"
        id = 1500
        from = "sand"
        to = "stone"
        one_in = 2
        away = "gravel"
        disturbed = true
    "#;
    // The roles and fuel every file lists (the default pack's).
    let full = EXAMPLE_RULES;
    let roles = &full[full.find("[roles]").expect("roles")..];
    let file = RulesFile::from_toml(&format!("{text}\n{roles}")).unwrap();
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| {
        if v.y < 0 {
            STONE
        } else if v.y < 4 {
            SAND
        } else {
            AIR
        }
    });
    let rules = file.build(&w.materials, growth()).unwrap();
    assert_eq!(rules.len(), 1);
    let mut s = Simulation::with_rules(SimConfig::default(), &mut w, rules, growth(), 2).unwrap();
    s.set_anchors(&[Anchor::new(DVec3::ZERO, 48.0)]);
    // Generated (painted) sand stays sand: nothing is disturbed.
    run(&mut w, &mut s, 50);
    assert_eq!(
        count(&w, IVec3::splat(-8), IVec3::splat(8), STONE),
        8 * 16 * 16
    );
    // Place sand blocks: one dry, one with water beside it.
    let mut h = EditHistory::default();
    let dry = Edit::Box {
        min: glam::DVec3::new(1.0, 0.25, 1.0),
        max: glam::DVec3::new(1.25, 0.5, 1.25),
        material: SAND,
    };
    h.apply(&mut w, &dry).unwrap();
    let wet = Edit::Box {
        min: glam::DVec3::new(-1.25, 0.25, -1.25),
        max: glam::DVec3::new(-1.0, 0.5, -1.0),
        material: SAND,
    };
    h.apply(&mut w, &wet).unwrap();
    let pool = Edit::Box {
        min: glam::DVec3::new(-1.0, 0.25, -1.25),
        max: glam::DVec3::new(-0.9375, 0.5, -1.0),
        material: GRAVEL,
    };
    h.apply(&mut w, &pool).unwrap();
    run(&mut w, &mut s, 3000);
    let dry_lo = IVec3::new(16, 4, 16);
    assert_eq!(count(&w, dry_lo, dry_lo + 4, SAND), 0, "the dry block set");
    let wet_lo = IVec3::new(-17, 4, -20);
    assert_eq!(
        count(&w, wet_lo, wet_lo + IVec3::new(1, 4, 4), SAND),
        16,
        "the column against the gravel stays sand"
    );
    assert_eq!(
        count(
            &w,
            wet_lo - IVec3::X * 3,
            wet_lo + IVec3::new(-2, 4, 4),
            SAND
        ),
        0
    );
    // Bad files are refused.
    for bad in [
        "[[rule]]\nkind = \"spread\"\nname = \"x\"\nid = 1001\nfrom = \"sand\"\nto = \"dirt\"\none_in = 2\n",
        "[[rule]]\nkind = \"transform\"\nname = \"x\"\nid = 5\nfrom = \"sand\"\nto = \"dirt\"\none_in = 2\n",
        "[[rule]]\nkind = \"transform\"\nname = \"x\"\nid = 1001\nfrom = \"sand\"\nto = \"no_such_material\"\none_in = 2\n",
        "bogus = 1\n",
    ] {
        let f = RulesFile::from_toml(bad);
        assert!(
            f.and_then(|f| f.build(&w.materials, growth())).is_err(),
            "{bad}"
        );
    }
}

/// A transform candidate whose `near` is missing does not keep its brick
/// awake (its bricks sleep), and the `near` material written beside it
/// later wakes it to convert.
#[test]
fn a_transform_waiting_for_its_neighbour_lets_its_bricks_sleep() {
    let text = r#"
        builtins = []
        [[rule]]
        kind = "transform"
        name = "test_sand_sets_by_gravel"
        id = 1501
        from = "sand"
        to = "stone"
        one_in = 2
        near = "gravel"
        disturbed = true
    "#;
    let full = EXAMPLE_RULES;
    let roles = &full[full.find("[roles]").expect("roles")..];
    let file = RulesFile::from_toml(&format!("{text}\n{roles}")).unwrap();
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y < 0 { STONE } else { AIR });
    let rules = file.build(&w.materials, growth()).unwrap();
    let mut s = Simulation::with_rules(SimConfig::default(), &mut w, rules, growth(), 2).unwrap();
    s.set_anchors(&[Anchor::new(DVec3::ZERO, 48.0)]);
    // A 2 m x 0.5 m x 2 m slab of placed sand: 4 x 1 x 4 bricks.
    let mut h = EditHistory::default();
    let slab = Edit::Box {
        min: DVec3::new(-1.0, 0.0, -1.0),
        max: DVec3::new(1.0, 0.5, 1.0),
        material: SAND,
    };
    h.apply(&mut w, &slab).unwrap();
    run(&mut w, &mut s, 400);
    assert_eq!(
        s.state().awake_bricks(),
        0,
        "no gravel near: the slab sleeps"
    );
    let (lo, hi) = (IVec3::new(-16, 0, -16), IVec3::new(16, 8, 16));
    assert_eq!(count(&w, lo, hi, SAND), 32 * 8 * 32);
    // Gravel beside one corner: the sand beside it converts.
    let pool = Edit::Box {
        min: DVec3::new(1.0, 0.0, 0.9375),
        max: DVec3::new(1.0625, 0.5, 1.0),
        material: GRAVEL,
    };
    h.apply(&mut w, &pool).unwrap();
    run(&mut w, &mut s, 3000);
    assert!(count(&w, lo, hi, STONE) > 0, "the wet corner set");
}
