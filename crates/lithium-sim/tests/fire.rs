//! Fire: spread shape (downwind and uphill), burn-out and products.

mod common;

use glam::{IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::wind::WindSettings;
use lithium_core::{CommandKind, Edit, FixedEdit};
use lithium_sim::SimConfig;

use common::*;

/// A flat meadow in the middle of chunk row y = 0 (the one whose
/// vertical neighbours a 3-chunk-tall window loads): stone below a grass
/// surface at y = 31, dry grass blades 3 voxels tall above.
fn meadow(m: IVec3) -> u8 {
    match m.y {
        y if y < GROUND => STONE,
        GROUND => GRASS,
        y if y <= GROUND + 3 => DRY_GRASS,
        _ => AIR,
    }
}

const GROUND: i32 = 31;

#[test]
fn a_meadow_fire_spreads_downwind_and_burns_out() {
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, meadow);
    // Wind towards +x at 6 m/s: the world's setting, of which fire reads
    // only the quantised prevailing term.
    w.wind.settings = WindSettings {
        direction_deg: 0.0,
        speed: 6.0,
        ..Default::default()
    };
    // Accelerated regrowth rates (the default takes minutes), so one
    // minute shows it.
    let fast = lithium_sim::rules::GrowthConfig {
        spread_one_in: 2,
        sprout_min_ticks: 200,
        sprout_span_ticks: 400,
        ..Default::default()
    };
    let mut s = sim_growth(&mut w, SimConfig::default(), fast, 2);
    let e = Edit::Box {
        min: glam::DVec3::new(0.0, 2.0, 0.0),
        max: glam::DVec3::new(1.0 / 16.0, 2.0 + 1.0 / 16.0, 1.0 / 16.0),
        material: EMBER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
    assert_eq!(w.get_voxel(0, IVec3::new(0, 32, 0)), EMBER);
    run(&mut w, &mut s, 40);
    // The burnt extent along x through the ember: farther downwind (+x).
    let burnt = |x: i32| (-2..=2).any(|z| w.get_voxel(0, IVec3::new(x, 33, z)) != DRY_GRASS);
    let down = (0..150).take_while(|&x| burnt(x)).count();
    let up = (0..150).take_while(|&x| burnt(-x)).count();
    eprintln!(
        "after 40 ticks: extent downwind {down}, upwind {up}; {:?}",
        s.stats()
    );
    assert!(down > up + 4, "downwind {down} vs upwind {up}");
    assert!(up >= 2, "fire also creeps upwind: {up}");
    // Two seconds later the meadow round the ember has burnt: blades to
    // air, the grass under them scorched to ash (a few unburnt islands
    // are left, as in a real grass fire).
    run(&mut w, &mut s, 160);
    let near = |w: &lithium_core::World, y: i32, m| {
        count(w, IVec3::new(-30, y, -30), IVec3::new(30, y + 1, 30), m)
    };
    assert!(
        near(&w, GROUND + 1, DRY_GRASS) < 50,
        "{}",
        near(&w, GROUND + 1, DRY_GRASS)
    );
    assert!(
        near(&w, GROUND, ASH) > 1500,
        "scorched: {}",
        near(&w, GROUND, ASH)
    );
    // The front crosses the window; every ember goes out (burn times are
    // at most 1.25 x 40 ticks here), and grass grows back over the ash
    // from the unburnt islands, sprouting the generator's blades.
    run(&mut w, &mut s, 1040);
    let lo = IVec3::new(-128, GROUND, -128);
    let hi = IVec3::new(128, GROUND + 4, 128);
    let burning = count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING);
    eprintln!("after 1240 ticks: burning {burning}, {:?}", s.stats());
    assert_eq!(burning, 0);
    let (grass, ash) = (near(&w, GROUND, GRASS), near(&w, GROUND, ASH));
    eprintln!("regrown: grass {grass}, ash {ash}");
    assert!(grass > 3 * ash, "grass {grass} ash {ash}");
    // The generator's blades (a ramp from a dark base, so the bottom voxel
    // of a blade is its base tone).
    let blades: usize = [
        GRASS_BLADE_DARK,
        GRASS_BLADE,
        GRASS_BLADE_LIGHT,
        DRY_GRASS,
        CLOVER,
    ]
    .into_iter()
    .map(|m| near(&w, GROUND + 1, m))
    .sum();
    assert!(blades > 100, "blades sprouted: {blades}");
}

/// Torches: a placed torch in a dry meadow burns forever and sets nothing
/// alight (its head is emissive but neither fuel nor an ember; its stick is
/// not fuel), an ember next to it does not consume it, and water poured
/// over it leaves it standing.
#[test]
fn a_torch_in_a_dry_meadow_burns_forever_and_lights_nothing() {
    use lithium_core::torch::{TorchPart, TorchSettings, torch_boxes};
    let mut w = empty_world(UVec3::new(6, 3, 6));
    paint(&mut w, meadow);
    let mut s = sim(&mut w, SimConfig::default(), 2);
    let place = |w: &mut lithium_core::World, min: IVec3, max: IVec3, material: u8| {
        let e = Edit::Box {
            min: min.as_dvec3() / 16.0,
            max: max.as_dvec3() / 16.0,
            material,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
            .unwrap();
    };
    let boxes = torch_boxes(
        &TorchSettings::default(),
        IVec3::new(0, GROUND, 0),
        IVec3::Y,
    )
    .unwrap();
    for b in &boxes {
        let material = match b.part {
            TorchPart::Stick => TORCH_WOOD,
            TorchPart::Flame => TORCH_FLAME,
            TorchPart::Core => TORCH_FLAME_CORE,
        };
        place(&mut w, b.min, b.max, material);
    }
    // Every torch voxel in the torch's bounds (the core overwrites part
    // of the head).
    let lo = boxes.iter().fold(IVec3::MAX, |a, b| a.min(b.min));
    let hi = boxes.iter().fold(IVec3::MIN, |a, b| a.max(b.max));
    let torch = |w: &lithium_core::World| {
        [TORCH_WOOD, TORCH_FLAME, TORCH_FLAME_CORE]
            .into_iter()
            .map(|m| count(w, lo, hi, m))
            .sum::<usize>()
    };
    assert_eq!(count(&w, lo, hi, TORCH_FLAME_CORE), 7);
    let whole = torch(&w);
    assert_eq!(whole, 40 + 27);
    let lo = IVec3::new(-40, GROUND, -40);
    let hi = IVec3::new(40, GROUND + 30, 40);
    let dry = count(&w, lo, hi, DRY_GRASS);
    run(&mut w, &mut s, 400);
    assert_eq!(torch(&w), whole, "the torch stands");
    assert_eq!(count(&w, lo, hi, DRY_GRASS), dry, "nothing caught fire");
    assert_eq!(count(&w, lo, hi, EMBER) + count(&w, lo, hi, EMBER_DYING), 0);
    // An ember against the stick burns out without consuming it.
    place(
        &mut w,
        IVec3::new(2, GROUND + 4, 0),
        IVec3::new(3, GROUND + 5, 1),
        EMBER,
    );
    run(&mut w, &mut s, 400);
    assert_eq!(torch(&w), whole, "the ember did not consume the torch");
    // Water over the head flows around it.
    place(
        &mut w,
        IVec3::new(-3, GROUND + 14, -3),
        IVec3::new(5, GROUND + 18, 5),
        WATER,
    );
    run(&mut w, &mut s, 200);
    assert_eq!(torch(&w), whole, "water did not put it out");
}

/// A branch held to its trunk only by leaves falls when the leaves burn out
/// (the burn-out's settle), and the trunk stands.
#[test]
fn burnt_out_leaves_drop_the_branch_they_held() {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| {
        let trunk = v.x == 0 && v.z == 0 && (GROUND..GROUND + 12).contains(&v.y);
        let band = (GROUND + 8..GROUND + 10).contains(&v.y) && (0..2).contains(&v.z);
        match () {
            _ if v.y < GROUND => STONE,
            _ if trunk => WOOD,
            _ if band && (1..3).contains(&v.x) => LEAVES,
            _ if band && (3..23).contains(&v.x) => WOOD,
            _ => AIR,
        }
    });
    let mut s = sim(&mut w, SimConfig::default(), 2);
    // Embers under the leaves.
    let e = Edit::Box {
        min: glam::DVec3::new(1.0, GROUND as f64 + 7.0, 0.0) / 16.0,
        max: glam::DVec3::new(3.0, GROUND as f64 + 8.0, 2.0) / 16.0,
        material: EMBER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
    let branch = |w: &lithium_core::World| {
        let (lo, hi) = (
            IVec3::new(3, GROUND + 6, -1),
            IVec3::new(24, GROUND + 12, 3),
        );
        [WOOD, CHARCOAL, EMBER, EMBER_DYING]
            .iter()
            .map(|&m| count(w, lo, hi, m))
            .sum::<usize>()
    };
    assert_eq!(branch(&w), 80);
    run(&mut w, &mut s, 300);
    let leaves = count(
        &w,
        IVec3::new(1, GROUND + 8, 0),
        IVec3::new(3, GROUND + 10, 2),
        LEAVES,
    );
    eprintln!(
        "after 300 ticks: leaves {leaves}, branch {}, objects {}",
        branch(&w),
        w.objects.len()
    );
    assert_eq!(leaves, 0, "the leaves burnt");
    assert_eq!(branch(&w), 0, "the branch fell");
    assert_eq!(w.objects.len(), 1, "as one debris object");
    let column: Vec<u8> = (GROUND..GROUND + 12)
        .map(|y| w.get_voxel(0, IVec3::new(0, y, 0)))
        .collect();
    eprintln!("trunk {column:?}");
    let trunk = column.iter().filter(|&&m| m != AIR).count();
    assert!(trunk >= 11, "the trunk stands: {trunk}");
}
