//! The reaction rows (`docs/systems/heat.md` §6): validation names the row,
//! snow melts by a torch, disturbed water freezes in the cold while painted
//! (generated) water does not, lava touched by water becomes obsidian with
//! steam only once a write disturbed it, generated terrain stays, and the
//! result does not depend on the thread count.

mod common;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_sim::SimConfig;
use lithium_sim::rules::ReactionsFile;

use common::*;

const GROUND: i32 = 31;

fn edit_box(w: &mut World, min: Vec3, max: Vec3, material: u8) {
    let e = Edit::Box {
        min: min.as_dvec3(),
        max: max.as_dvec3(),
        material,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
}

/// Metres of voxel coordinate `v`.
fn m(v: i32) -> f32 {
    v as f32 / 16.0
}

/// No water simulation (poured water stays where it is put).
fn still() -> SimConfig {
    let mut c = SimConfig::default();
    c.water.enabled = false;
    c
}

/// The water running (the water rows on it).
fn v2_water() -> SimConfig {
    SimConfig::default()
}

#[test]
fn rows_validate_and_name_the_row() {
    let base = "[heat]\nevery_ticks = 5\nconduct_per_mille = 100\nloss_per_mille = 60\ndrive_per_mille = 200\nspawn_c = 1.0\nsleep_c = 0.5\nambient_c = 15.0\nbricks_per_tick = 64\nmax_bricks = 64\n";
    let row = |body: &str| format!("{base}[[reaction]]\nname = \"melt\"\n{body}");
    let bad = [
        (row("a = \"snow\"\na_becomes = \"keep\"\n"), "does nothing"),
        (
            row("a = \"snow\"\na_becomes = \"air\"\nb_becomes = \"air\"\n"),
            "needs a contact",
        ),
        (
            row("a = \"snow\"\na_becomes = \"air\"\nchance_per_tick = 0\n"),
            "chance_per_tick",
        ),
        (
            row("a = \"snow\"\na_becomes = \"air\"\nabove_c = 5.0\nbelow_c = 1.0\n"),
            "above_c",
        ),
        (
            format!(
                "{}[[reaction]]\nname = \"melt\"\na = \"ice\"\na_becomes = \"water\"\n",
                row("a = \"snow\"\na_becomes = \"air\"\n")
            ),
            "earlier row",
        ),
        (
            "[[reaction]]\nname = \"melt\"\na = \"snow\"\na_becomes = \"air\"\nabove_c = 0.0\n"
                .to_owned(),
            "[heat]",
        ),
    ];
    for (text, want) in bad {
        let e = ReactionsFile::from_toml(&text).unwrap_err().to_string();
        assert!(e.contains("\"melt\"") || e.contains("[heat]"), "{e}");
        assert!(e.contains(want), "{e} lacks {want:?}");
    }
    // A material the pack lacks names the row.
    let f = ReactionsFile::from_toml(&row("a = \"plutonium\"\na_becomes = \"air\"\n")).unwrap();
    let e = f
        .rule(&lithium_gen::testutil::world_materials())
        .unwrap_err()
        .to_string();
    assert!(e.contains("melt") && e.contains("plutonium"), "{e}");
    // The default pack's file is valid.
    let d = default_reactions();
    assert!(
        d.rule(&lithium_gen::testutil::world_materials())
            .unwrap()
            .is_some()
    );
}

/// Stone below the floor, a snow layer 3 voxels deep on it, and the
/// torch's footing at the origin (2 x 3 x 2: stone, its wood on top):
/// snow is ground cover and holds no torch, and a flame without its wood
/// pops off at once.
fn snowfield(v: IVec3) -> u8 {
    let footing = (0..2).contains(&v.x) && (0..2).contains(&v.z);
    match v.y {
        y if y < GROUND => STONE,
        y if y < GROUND + 2 && footing => STONE,
        y if y < GROUND + 3 && footing => TORCH_WOOD,
        y if y < GROUND + 3 => SNOW,
        _ => AIR,
    }
}

fn snow_torch_run(threads: usize) -> (World, Vec<u64>) {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, snowfield);
    let mut s = reaction_sim(&mut w, SimConfig::default(), &default_reactions(), threads);
    let core = w.materials.id_of("torch_flame_core").unwrap();
    let y = m(GROUND + 3);
    edit_box(
        &mut w,
        Vec3::new(0.0, y, 0.0),
        Vec3::new(0.125, y + 0.1875, 0.125),
        core,
    );
    let hashes = run(&mut w, &mut s, 1200);
    (w, hashes)
}

#[test]
fn snow_melts_by_a_torch() {
    let (w, _) = snow_torch_run(2);
    let snow = |lo: IVec3, hi: IVec3| count(&w, lo, hi, SNOW);
    let ring = |r: i32| {
        snow(
            IVec3::new(-r, GROUND, -r),
            IVec3::new(r + 2, GROUND + 3, r + 2),
        )
    };
    let near = ring(6);
    let near_all = (6 * 2 + 2) * (6 * 2 + 2) * 3;
    // Far away (6 m) the snow lies untouched.
    let far = snow(IVec3::new(96, GROUND, 96), IVec3::new(112, GROUND + 3, 112));
    eprintln!("snow left within 6 voxels of the torch: {near} of {near_all}; far {far}");
    assert!(near < near_all / 2, "{near} of {near_all}");
    assert_eq!(far, 16 * 16 * 3);
}

/// A painted pool of water (the "generated" lake) beside dry ground.
fn pool(v: IVec3) -> u8 {
    match v.y {
        y if y < GROUND => STONE,
        y if y < GROUND + 4 && v.x > 32 && v.x < 64 && v.z > -16 && v.z < 16 => WATER,
        y if y < GROUND + 4 && (v.x <= 32 || v.x >= 64 || v.z <= -16 || v.z >= 16) => STONE,
        _ => AIR,
    }
}

fn cold() -> ReactionsFile {
    let mut f = default_reactions();
    f.heat.as_mut().unwrap().ambient_c = -10.0;
    f
}

#[test]
fn water_freezes_in_the_cold_but_not_generated_lakes() {
    for config in [still(), v2_water()] {
        water_freezes_with(config);
    }
}

fn water_freezes_with(config: SimConfig) {
    let core = if config.water.enabled {
        "water"
    } else {
        "still"
    };
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, pool);
    let mut s = reaction_sim(&mut w, config, &cold(), 2);
    s.wake_bricks(&mut w, IVec3::new(-16, 0, -16), IVec3::new(16, 8, 16));
    run(&mut w, &mut s, 600);
    let lake = (IVec3::new(33, GROUND, -15), IVec3::new(64, GROUND + 4, 16));
    assert_eq!(count(&w, lake.0, lake.1, ICE), 0, "the painted lake froze");
    // Dig a pit in the stone and pour water into it: its surface freezes.
    edit_box(
        &mut w,
        Vec3::new(m(-8), m(GROUND), m(-8)),
        Vec3::new(m(8), m(GROUND + 4), m(8)),
        WATER,
    );
    run(&mut w, &mut s, 1200);
    let top = count(
        &w,
        IVec3::new(-8, GROUND + 3, -8),
        IVec3::new(8, GROUND + 4, 8),
        ICE,
    );
    let below = count(
        &w,
        IVec3::new(-8, GROUND, -8),
        IVec3::new(8, GROUND + 3, 8),
        ICE,
    );
    eprintln!("{core:?}: poured water: {top} of 256 surface voxels froze, {below} below");
    assert!(top > 200, "{core:?}: {top}");
    assert_eq!(below, 0, "{core:?}");
    assert_eq!(count(&w, lake.0, lake.1, ICE), 0, "{core:?}");
}

/// A painted lake 8 m wide and four voxels deep, its level at a layer's
/// boundary, in a stone basin four voxels deeper than it.
fn basin(v: IVec3) -> u8 {
    let inside = v.x.abs() < 64 && v.z.abs() < 64;
    match v.y {
        y if y < GROUND => STONE,
        y if y < GROUND + 4 && inside => WATER,
        y if y < GROUND + 8 && !inside => STONE,
        _ => AIR,
    }
}

/// Water poured on a cold lake raises it by under a voxel and the lake
/// redraws its top layer whole at the new level; that redraw is no
/// disturbance, so only the water near the pour freezes (TFL: the whole
/// pond turned to an ice and water checker and drained into ice, 282
/// bodies).
#[test]
fn a_cold_lake_raised_by_a_pour_freezes_only_near_it() {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, basin);
    let mut s = reaction_sim(&mut w, v2_water(), &cold(), 2);
    run(&mut w, &mut s, 30);
    let lake = (IVec3::new(-63, GROUND, -63), IVec3::new(64, GROUND + 6, 64));
    assert_eq!(count(&w, lake.0, lake.1, ICE), 0, "the painted lake froze");
    // 12 x 8 x 12 voxels on 127 x 127 columns: 0.07 voxel of rise.
    edit_box(
        &mut w,
        Vec3::new(m(-6), m(GROUND + 4), m(-6)),
        Vec3::new(m(6), m(GROUND + 12), m(6)),
        WATER,
    );
    run(&mut w, &mut s, 600);
    let near = (
        IVec3::new(-24, GROUND, -24),
        IVec3::new(24, GROUND + 12, 24),
    );
    let ice = count(&w, lake.0, lake.1, ICE);
    let ice_near = count(&w, near.0, near.1, ICE);
    let top = count(
        &w,
        IVec3::new(-63, GROUND + 4, -63),
        IVec3::new(64, GROUND + 5, 64),
        WATER,
    );
    let core = s.water().core();
    eprintln!(
        "ice {ice}, near the pour {ice_near}; water in the new layer {top}; bodies {}",
        core.stats().bodies
    );
    assert!(top > 15_000, "the lake drew its new layer: {top}");
    assert_eq!(ice, ice_near, "ice away from the pour");
    assert_eq!(core.stats().bodies, 1, "one lake");
}

/// Painted lava face to face with painted water.
fn contact(lava: u8) -> impl Fn(IVec3) -> u8 {
    move |v: IVec3| match v.y {
        y if y < GROUND => STONE,
        y if y < GROUND + 2 && v.x < 0 => lava,
        y if y < GROUND + 2 => WATER,
        _ => AIR,
    }
}

#[test]
fn lava_and_water_make_obsidian_once_disturbed() {
    for config in [still(), v2_water()] {
        obsidian_with(config);
    }
}

fn obsidian_with(config: SimConfig) {
    let core = if config.water.enabled {
        "water"
    } else {
        "still"
    };
    let mats = lithium_gen::testutil::world_materials();
    let (lava, obsidian) = (mats.id_of("lava").unwrap(), mats.id_of("obsidian").unwrap());
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, contact(lava));
    w.observe.enable_particles();
    let mut s = reaction_sim(&mut w, config, &default_reactions(), 2);
    s.wake_bricks(&mut w, IVec3::new(-16, 0, -16), IVec3::new(16, 8, 16));
    run(&mut w, &mut s, 200);
    let shore = (IVec3::new(-64, GROUND, -64), IVec3::new(64, GROUND + 2, 64));
    assert_eq!(
        count(&w, shore.0, shore.1, obsidian),
        0,
        "{core:?}: generated contact reacted"
    );
    // A splash of water placed on the shore at z 0..8 disturbs it.
    edit_box(
        &mut w,
        Vec3::new(0.0, m(GROUND + 2), 0.0),
        Vec3::new(m(4), m(GROUND + 3), m(8)),
        WATER,
    );
    run(&mut w, &mut s, 20);
    let made = count(&w, shore.0, shore.1, obsidian);
    eprintln!("{core:?}: obsidian: {made}");
    // The disturbed lava voxels touching water: x = -1, z around 0..8.
    assert!(made >= 8, "{core:?}: {made}");
    assert!(made <= 2 * 12 * 3, "{core:?}: {made}");
    assert_eq!(
        w.get_voxel(0, IVec3::new(-1, GROUND, 3)),
        obsidian,
        "{core:?}"
    );
    assert_eq!(w.get_voxel(0, IVec3::new(-1, GROUND, 40)), lava, "{core:?}");
    let mut sources = lithium_core::observe::ParticleSources::default();
    w.observe.take_particle_sources(&mut sources);
    assert!(!sources.puffs.is_empty());
}

/// Generated terrain stays under the reaction rows with every brick
/// awake (spawn meadow and the nearest generated lava).
#[test]
fn generated_terrain_does_not_react() {
    let g = lithium_gen::testutil::world_pipeline(3);
    let y = g.height_at(0.0, 0.0);
    let spawn = lithium_core::coords::world_to_chunk(Vec3::new(0.0, y, 0.0), 0);
    let lava = lithium_core::coords::world_to_chunk(Vec3::new(-70.0, 3.0, 70.0), 0);
    for centre in [spawn, lava] {
        let mut w = generated_world(&g, UVec3::new(3, 3, 3), centre);
        let before = count(&w, (centre - 1) * 64, (centre + 2) * 64, AIR);
        let mut s = reaction_sim(&mut w, SimConfig::default(), &cold(), 2);
        s.set_anchors(&[lithium_core::Anchor::new(
            (centre * 64 + 32).as_dvec3() / 16.0,
            48.0,
        )]);
        s.wake_bricks(&mut w, (centre - 1) * 8, (centre + 2) * 8);
        run(&mut w, &mut s, 2000);
        assert_eq!(
            count(&w, (centre - 1) * 64, (centre + 2) * 64, AIR),
            before,
            "{centre}"
        );
        assert!(s.heat().unwrap().is_empty());
    }
}

#[test]
fn reactions_thread_count_independent() {
    let (_, a) = snow_torch_run(1);
    let (_, b) = snow_torch_run(4);
    assert_eq!(a, b);
}

/// Stone below the floor, a block of `m` 24 voxels deep on it, and a
/// one-voxel stone pillar up to [`SOURCE`] with the torch's wood on top
/// for its flame to stand on (ground cover holds no torch, and a flame
/// without its wood pops off).
fn block_of(m: u8) -> impl Fn(IVec3) -> u8 {
    move |v| match v.y {
        y if y < GROUND => STONE,
        y if y < SOURCE.y - 1 && v.x == SOURCE.x && v.z == SOURCE.z => STONE,
        y if y < SOURCE.y && v.x == SOURCE.x && v.z == SOURCE.z => TORCH_WOOD,
        y if y < GROUND + 24 => m,
        _ => AIR,
    }
}

/// Whether offset `d` from [`SOURCE`] is the torch's pillar.
fn pillar(d: IVec3) -> bool {
    d.x == 0 && d.z == 0 && d.y < 0 && SOURCE.y + d.y >= GROUND
}

/// Where [`melt_run`] sets its one voxel of torch flame core.
const SOURCE: IVec3 = IVec3::new(0, GROUND + 12, 0);

/// One voxel of torch flame core set into a block of `m` at [`SOURCE`],
/// run for 60 s.
fn melt_run(m: u8, config: SimConfig) -> (World, lithium_sim::Simulation) {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, block_of(m));
    let mut s = reaction_sim(&mut w, config, &default_reactions(), 2);
    let core = w.materials.id_of("torch_flame_core").unwrap();
    let lo = SOURCE.as_vec3() / 16.0;
    edit_box(&mut w, lo, lo + Vec3::splat(1.0 / 16.0), core);
    run(&mut w, &mut s, 1200);
    (w, s)
}

/// Heat reaches a sphere, not a cube: around one source voxel with the
/// default 8 voxel reach, every snow voxel closer than 8 voxels melts and
/// none farther does: 7 voxels out on an axis melts, 8 stays; (4, 4, 4)
/// off the diagonal (6.9 voxels) melts, (5, 5, 5) (8.7 voxels, inside the
/// cube a Chebyshev reach of 7 would melt) stays. Far away the snow lies
/// untouched.
#[test]
fn snow_melts_in_a_sphere_round_a_heat_source() {
    let (w, s) = melt_run(SNOW, still());
    let at = |d: IVec3| w.get_voxel(0, SOURCE + d);
    assert_eq!(at(IVec3::new(7, 0, 0)), AIR);
    assert_eq!(at(IVec3::new(0, 0, -7)), AIR);
    assert_eq!(at(IVec3::new(0, 7, 0)), AIR);
    assert_eq!(at(IVec3::new(8, 0, 0)), SNOW);
    assert_eq!(at(IVec3::new(0, 8, 0)), SNOW);
    assert_eq!(at(IVec3::new(4, 4, 4)), AIR);
    assert_eq!(at(IVec3::new(5, 5, 5)), SNOW);
    assert_eq!(at(IVec3::new(-5, -5, 5)), SNOW);
    // Exactly the ball.
    let (mut melted, mut kept) = (0, 0);
    for z in -12..=12 {
        for y in -12..=11 {
            for x in -12..=12 {
                let d = IVec3::new(x, y, z);
                if d == IVec3::ZERO || pillar(d) {
                    continue;
                }
                let inside = d.length_squared() < 64;
                assert_eq!(at(d), if inside { AIR } else { SNOW }, "at {d}");
                if inside {
                    melted += 1;
                } else {
                    kept += 1;
                }
            }
        }
    }
    eprintln!("melted {melted} snow voxels within the reach, kept {kept} round them");
    // The voxel temperatures the rows read: warm near the source, the
    // ambient past the reach.
    let (t, reached) = s.temperature_at(SOURCE + IVec3::new(3, 0, 0)).unwrap();
    assert!(reached && t > 15_000, "{t}");
    assert_eq!(
        s.temperature_at(SOURCE + IVec3::new(5, 5, 5)),
        Some((15_000, false))
    );
    let far = count(
        &w,
        IVec3::new(96, GROUND, 96),
        IVec3::new(112, GROUND + 24, 112),
        SNOW,
    );
    assert_eq!(far, 16 * 16 * 24);
}

/// Ice inside the sphere melts to water the water takes in: the ice outside
/// the reach stays, and the world's water, the core's and the ledger (the
/// melt booked as `reactions`) balance exactly. Every ice voxel inside
/// melts, the one the melt's own stream falls across too (the stream's
/// drawn sheet counted as holding water there).
#[test]
fn ice_melts_to_water_inside_the_reach() {
    let (w, s) = melt_run(ICE, v2_water());
    let (mut ice_in, mut ice_out, mut out_all, mut water) = (0, 0, 0, 0i64);
    for z in -16..=16 {
        for y in GROUND - SOURCE.y..GROUND + 24 - SOURCE.y {
            for x in -16..=16 {
                let d = IVec3::new(x, y, z);
                if d == IVec3::ZERO || pillar(d) {
                    continue;
                }
                let inside = d.length_squared() < 64;
                out_all += (!inside) as usize;
                match w.get_voxel(0, SOURCE + d) {
                    ICE if inside => ice_in += 1,
                    ICE => ice_out += 1,
                    WATER => water += 1,
                    _ => {}
                }
            }
        }
    }
    eprintln!("ice left inside {ice_in}, outside {ice_out} of {out_all}; water voxels {water}");
    let ws = s.water();
    let f = lithium_sim::water::FILL as i64;
    assert_eq!(ice_in, 0, "ice inside the reach melted");
    assert_eq!(ice_out, out_all, "ice outside the reach stays");
    assert!(ws.ledger().reactions < 0, "the melt is booked");
    assert_eq!(
        water * f + ws.core().fill() + ws.ledger().total(),
        0,
        "the melt's water balances"
    );
}
