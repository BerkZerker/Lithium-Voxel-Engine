//! Tests of falling foliage: the reach rule against a brute-force
//! distance, the fall over [`FALL_TICKS`] and under the default write
//! budget, the particle sources, undo and redo, saves and recordings.
//! Objects shedding their leaves are in `tests/shed.rs`.

mod shed;
mod support;

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::history::EditHistory;
use crate::materials::AIR;
use crate::packed::PackedChunk;
use crate::testutil::mat::{DIRT, GRASS_BLADE, LEAVES, STONE, WOOD};
use crate::{CommandKind, Edit};

/// The write budget: every crown here falls in [`FALL_TICKS`] (the
/// default, [`DEFAULT_FOLIAGE_WRITES`], is tested on its own).
const FAST: FoliageBudget = FoliageBudget {
    checks: true,
    search: 1 << 17,
    writes: 4096,
};

/// One level of 4^3 chunks around the origin: stone below y = 0.
fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

fn fill(w: &mut World, lo: IVec3, hi: IVec3, m: u8) {
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                w.set_voxel(0, IVec3::new(x, y, z), m).unwrap();
            }
        }
    }
}

fn count(w: &World, lo: IVec3, hi: IVec3, m: u8) -> usize {
    let mut n = 0;
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                n += (w.get_voxel(0, IVec3::new(x, y, z)) == m) as usize;
            }
        }
    }
    n
}

/// A 2 x 2 trunk from the ground to y = 29 at `x`, z 0..=1.
fn trunk(w: &mut World, x: i32) {
    fill(w, IVec3::new(x, 0, 0), IVec3::new(x + 1, 29, 1), WOOD);
}

/// A stone post at `(x, z)` from the ground to just under `top`: it holds
/// a crown it touches, so a crown no wood holds dies as leaves instead of
/// falling as an object (`tests/support.rs`).
fn post(w: &mut World, x: i32, z: i32, top: i32) {
    fill(w, IVec3::new(x, 0, z), IVec3::new(x, top - 1, z), STONE);
}

/// The brush that removes the trunk at `x`.
fn cut_trunk(x: i32) -> Edit {
    Edit::Box {
        min: DVec3::new(x as f64, 0.0, 0.0) / 16.0,
        max: DVec3::new((x + 2) as f64, 30.0, 2.0) / 16.0,
        material: AIR,
    }
}

/// Step the fall until nothing is left; returns the ticks and the
/// voxels that fell.
fn fall_out(w: &mut World) -> (u32, u32) {
    let (mut ticks, mut fell) = (0, 0);
    while !w.foliage.is_empty() {
        let mut changed = Vec::new();
        fell += w.step_foliage(FAST, &mut changed).fell;
        w.propagate_changed(changed).unwrap();
        ticks += 1;
        assert!(ticks < 10 * FALL_TICKS, "the fall ends");
    }
    (ticks, fell)
}

/// The leaf crown of the tests: a slab over two trunks.
const SLAB_LO: IVec3 = IVec3::new(-8, 30, -4);
const SLAB_HI: IVec3 = IVec3::new(47, 34, 5);

#[test]
fn a_cut_trunk_drops_its_crown_and_other_wood_keeps_its_reach() {
    let mut w = world();
    trunk(&mut w, 0);
    trunk(&mut w, 40);
    fill(&mut w, SLAB_LO, SLAB_HI, LEAVES);
    // Ground cover never detaches.
    fill(
        &mut w,
        IVec3::new(-6, 0, 3),
        IVec3::new(-2, 0, 5),
        GRASS_BLADE,
    );
    let leaves = count(&w, SLAB_LO, SLAB_HI, LEAVES);
    // Nothing detaches while both trunks stand.
    let check = w.foliage_check_for([IVec3::new(-2, 0, -1), IVec3::new(6, 4, 1)]);
    assert!(w.plan_foliage(&check.unwrap()).detached.voxels.is_empty());

    let mut h = EditHistory::default();
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    // The expected: leaves farther than the reach (24, Chebyshev through
    // the convex slab) from the second trunk's wood.
    let wood_b = |v: IVec3| {
        let c = IVec3::new(v.x.clamp(40, 41), v.y.clamp(0, 29), v.z.clamp(0, 1));
        (v - c).abs().max_element()
    };
    let mut expected = 0;
    for z in SLAB_LO.z..=SLAB_HI.z {
        for y in SLAB_LO.y..=SLAB_HI.y {
            for x in SLAB_LO.x..=SLAB_HI.x {
                expected += (wood_b(IVec3::new(x, y, z)) > 24) as usize;
            }
        }
    }
    assert!(expected > 1000, "{expected}");
    assert_eq!(w.foliage.falling(), expected, "the detached voxels");
    let job = &w.foliage.jobs()[0];
    assert_eq!(job.per_tick, (expected as u32).div_ceil(FALL_TICKS));

    // They fall over FALL_TICKS ticks, a share each tick, as particles.
    w.observe.enable_particles();
    let mut changed = Vec::new();
    let first = w.step_foliage(FAST, &mut changed);
    w.propagate_changed(changed).unwrap();
    assert_eq!(first.fell, job_share(expected));
    let mut sources = crate::observe::ParticleSources::default();
    w.observe.take_particle_sources(&mut sources);
    assert_eq!(sources.leaves.len(), first.fell as usize);
    assert!(
        sources
            .leaves
            .iter()
            .all(|&(v, m)| m == LEAVES && w.get_voxel(0, v) == AIR)
    );
    let (ticks, fell) = fall_out(&mut w);
    assert!(ticks < FALL_TICKS && ticks + 3 >= FALL_TICKS, "{ticks}");
    assert_eq!(fell + first.fell, expected as u32);
    assert_eq!(count(&w, SLAB_LO, SLAB_HI, LEAVES), leaves - expected);
    // What stayed is held by the second trunk.
    for z in SLAB_LO.z..=SLAB_HI.z {
        for x in SLAB_LO.x..=SLAB_HI.x {
            let v = IVec3::new(x, 32, z);
            assert_eq!(w.get_voxel(0, v) == LEAVES, wood_b(v) <= 24, "{v}");
        }
    }
    assert_eq!(
        count(&w, IVec3::new(-6, 0, 3), IVec3::new(-2, 0, 5), GRASS_BLADE),
        15
    );
}

fn job_share(n: usize) -> u32 {
    (n as u32).div_ceil(FALL_TICKS)
}

#[test]
fn undo_brings_the_leaves_back_and_redo_lets_them_fall() {
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    post(&mut w, 7, 7, 30);
    let before = w.state_hash();
    let leaves = count(&w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    let mut h = EditHistory::default();
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    assert_eq!(w.foliage.falling(), leaves, "the whole crown");
    for _ in 0..FALL_TICKS / 2 {
        let mut changed = Vec::new();
        w.step_foliage(FAST, &mut changed);
        w.propagate_changed(changed).unwrap();
    }
    let half = count(&w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    assert!(half > 0 && half < leaves, "{half} of {leaves}");
    let mid = w.state_hash();

    // Undo: the trunk and every leaf, fallen or not, come back, and the
    // fall stops.
    assert!(h.undo(&mut w).unwrap());
    assert!(w.foliage.is_empty());
    assert_eq!(w.state_hash(), before);
    let (ticks, _) = fall_out(&mut w);
    assert_eq!(ticks, 0);

    // Redo: as undo found it, half fallen, and the fall goes on.
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(w.state_hash(), mid);
    fall_out(&mut w);
    assert_eq!(
        count(&w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES),
        0
    );
    // Undo after the fall ended brings them back too.
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(w.state_hash(), before);
}

#[test]
fn a_replayed_check_detaches_the_same() {
    let build = || {
        let mut w = world();
        trunk(&mut w, 0);
        fill(&mut w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
        w
    };
    let mut a = build();
    a.log.start();
    let mut h = EditHistory::default();
    h.apply(&mut a, &cut_trunk(0)).unwrap();
    let log = a.log.take();
    assert!(
        log.iter()
            .any(|(_, c)| matches!(c.kind, CommandKind::CheckFoliage(_))),
        "the history issued the check"
    );
    let mut b = build();
    for (step, c) in &log {
        b.apply_command(c, *step).unwrap();
    }
    assert_eq!(b.foliage, a.foliage);
    assert_eq!(b.state_hash(), a.state_hash());
}

#[test]
fn a_cut_of_wood_and_a_brush_through_leaves_alone() {
    // A cut into an object takes the trunk: the crown, held by a post,
    // dies.
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    post(&mut w, 7, 7, 30);
    let mut h = EditHistory::default();
    let cut = crate::command::CutCommand::at_rest(
        crate::FixedEdit::from_edit(&cut_trunk(0)),
        w.allocate_object_serial(),
    );
    assert!(h.cut(&mut w, &cut).unwrap().is_some());
    assert!(w.foliage.falling() > 0, "the crown detached");
    assert!(h.undo(&mut w).unwrap());
    assert!(w.foliage.is_empty());

    // A brush through the leaves only: the trunk still holds the rest.
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    h.apply(
        &mut w,
        &Edit::Sphere {
            center: DVec3::new(3.0, 34.0, 3.0) / 16.0,
            radius: 3.0 / 16.0,
            material: AIR,
        },
    )
    .unwrap();
    assert!(w.foliage.is_empty());
    // Dirt is not wood: leaves on a dirt column fall once the trunk goes.
    fill(&mut w, IVec3::new(4, 0, 4), IVec3::new(5, 29, 5), DIRT);
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    assert_eq!(
        w.foliage.falling(),
        count(&w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES)
    );
}

#[test]
fn queued_checks_run_together_on_a_round() {
    let mut w = world();
    let crown = |x: i32| (IVec3::new(x - 4, 30, -4), IVec3::new(x + 5, 33, 5));
    for x in [-120, 8, 100] {
        trunk(&mut w, x);
        let (lo, hi) = crown(x);
        fill(&mut w, lo, hi, LEAVES);
        post(&mut w, x + 5, 5, 30);
        fill(&mut w, IVec3::new(x, 0, 0), IVec3::new(x + 1, 29, 1), AIR);
    }
    // One check per brick, sorted and deduplicated; a later call queues
    // after them.
    let mut keys = vec![
        IVec3::new(1, 3, 0),
        IVec3::new(-15, 0, 0),
        IVec3::new(-15, 3, 0),
        IVec3::new(1, 3, 0),
    ];
    w.queue_foliage_checks(&mut keys);
    assert!(keys.is_empty());
    w.queue_foliage_checks(&mut vec![IVec3::new(12, 0, 0), IVec3::new(12, 3, 0)]);
    let mins: Vec<(i32, i32)> = w
        .foliage
        .checks()
        .iter()
        .map(|c| (c.min.x, c.min.y))
        .collect();
    assert_eq!(mins, [(-15, 0), (-15, 3), (1, 3), (12, 0), (12, 3)]);
    assert!(w.foliage.checks().iter().all(|c| c.min == c.max));
    // Off a round's tick nothing is searched.
    let off = FoliageBudget {
        checks: false,
        ..FAST
    };
    let mut changed = Vec::new();
    let s = w.step_foliage(off, &mut changed);
    assert_eq!((s.checks, s.visited), (0, 0));
    assert_eq!(w.foliage.checks().len(), 5);
    // A round runs them all as one search: the three crowns, one job.
    let s = w.step_foliage(FAST, &mut changed);
    assert_eq!(s.checks, 5);
    assert!(w.foliage.checks().is_empty());
    assert_eq!(w.foliage.jobs().len(), 1);
    w.propagate_changed(changed).unwrap();
    fall_out(&mut w);
    for x in [-120, 8, 100] {
        let (lo, hi) = crown(x);
        assert_eq!(count(&w, lo, hi, LEAVES), 0, "the crown at {x}");
    }
}

#[test]
fn a_save_in_the_middle_of_a_fall_goes_on_the_same() {
    let dir = std::env::temp_dir().join(format!("lithium-foliage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.lsave");
    let mut w = world();
    trunk(&mut w, 0);
    fill(&mut w, IVec3::new(-6, 30, -6), IVec3::new(7, 37, 7), LEAVES);
    post(&mut w, 7, 7, 30);
    let mut h = EditHistory::default();
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    let mut keys = vec![IVec3::new(5, 5, 5)];
    w.queue_foliage_checks(&mut keys);
    for _ in 0..3 {
        let mut changed = Vec::new();
        w.step_foliage(
            FoliageBudget {
                checks: true,
                search: 1,
                writes: 4096,
            },
            &mut changed,
        );
        w.propagate_changed(changed).unwrap();
    }
    let mut keys = vec![IVec3::new(-5, 5, 5)];
    w.queue_foliage_checks(&mut keys);
    assert!(!w.foliage.jobs().is_empty() && !w.foliage.checks().is_empty());
    let meta = crate::SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();
    let mut w2 = world();
    w2.load_edits(&path).unwrap();
    let coords: Vec<IVec3> = w2.levels[0].window_coords().collect();
    for c in coords {
        if w2.chunk_ref(0, c) == crate::refs::ChunkRef::UNLOADED
            && w2.restore_stored(0, c).is_none()
        {
            let p = if c.y < 0 {
                PackedChunk::uniform(STONE)
            } else {
                PackedChunk::empty()
            };
            w2.insert_packed(0, c, &p).unwrap();
        }
    }
    assert_eq!(w2.foliage, w.foliage);
    assert_eq!(w2.state_hash(), w.state_hash());
    fall_out(&mut w);
    fall_out(&mut w2);
    assert_eq!(w2.state_hash(), w.state_hash());
    std::fs::remove_dir_all(&dir).ok();
}

/// Under the default budget every dying crown goes in [`FALL_TICKS`]
/// whatever its size, each voxel a particle source (the particles show
/// their share), the jobs taking their shares in serial order.
#[test]
fn the_default_budget_lets_every_dying_crown_go_in_fall_ticks() {
    let mut w = world();
    for x in [0, 40] {
        trunk(&mut w, x);
        fill(
            &mut w,
            IVec3::new(x - 6, 30, -6),
            IVec3::new(x + 7, 37, 7),
            LEAVES,
        );
        post(&mut w, x + 7, 7, 30);
    }
    let mut h = EditHistory::default();
    h.apply(&mut w, &cut_trunk(0)).unwrap();
    h.apply(&mut w, &cut_trunk(40)).unwrap();
    assert_eq!(w.foliage.jobs().len(), 2);
    let total = w.foliage.falling();
    assert_eq!(total, 2 * 14 * 8 * 14);
    w.observe.enable_particles();
    let mut sources = crate::observe::ParticleSources::default();
    let (mut ticks, mut shown) = (0u32, 0usize);
    while !w.foliage.is_empty() {
        let mut changed = Vec::new();
        let s = w.step_foliage(FoliageBudget::default(), &mut changed);
        w.propagate_changed(changed).unwrap();
        assert!(s.fell <= DEFAULT_FOLIAGE_WRITES);
        w.observe.take_particle_sources(&mut sources);
        assert_eq!(sources.leaves.len(), s.fell as usize, "every leaf a source");
        shown += sources.leaves.len();
        sources.clear();
        ticks += 1;
        assert!(ticks < 10_000, "the fall ends");
    }
    assert_eq!(shown, total);
    assert!(ticks <= FALL_TICKS && ticks + 3 >= FALL_TICKS, "{ticks}");
    for x in [0, 40] {
        assert_eq!(
            count(
                &w,
                IVec3::new(x - 6, 30, -6),
                IVec3::new(x + 7, 37, 7),
                LEAVES
            ),
            0
        );
    }
}

#[test]
fn leaves_a_destroy_cuts_loose_fall_as_leaves_not_remnants() {
    // A leaf ball held by one wood voxel at its heart (and a stone post);
    // a light pickaxe hit frees the wood (a remnant), the leaves around
    // the crater hang on no wood and fall as leaves.
    let mut w = world();
    let (lo, hi) = (IVec3::new(4, 4, -6), IVec3::new(16, 16, 6));
    fill(&mut w, lo, hi, LEAVES);
    post(&mut w, 4, -6, 4);
    let heart = IVec3::new(10, 10, 0);
    fill(&mut w, heart, heart, WOOD);
    let serial = w.allocate_object_serials(crate::destruct::MAX_DEBRIS_OBJECTS);
    let cmd = crate::testutil::tools::pickaxe()
        .command(heart, glam::Vec3::Z, 0.15, 5)
        .with_serial(serial);
    let plan = w.plan_destroy(&cmd).unwrap();
    assert!(!plan.remnants.is_empty(), "the loose wood is a remnant");
    assert!(
        plan.remnants.iter().all(|&(_, m)| m != LEAVES),
        "leaves are never remnant cubes"
    );
    EditHistory::default().destroy(&mut w, plan).unwrap();
    assert_eq!(
        count(&w, heart, heart, WOOD),
        0,
        "the pickaxe took the wood"
    );
    let left = count(&w, lo, hi, LEAVES);
    assert!(left > 0);
    let (_, fell) = fall_out(&mut w);
    assert_eq!(fell as usize, left, "every leaf left fell as a leaf");
    assert_eq!(count(&w, lo, hi, LEAVES), 0);
}

/// When the round's search gives up (a canopy past
/// [`MAX_FOLIAGE_SEARCH`]), the checks run one by one under their own
/// budget, not one a round: a burning forest's full queue drained one
/// check every [`DEFAULT_CHECK_EVERY`] ticks.
#[test]
fn a_round_that_gives_up_runs_the_checks_under_their_own_budget() {
    let mut w = world();
    // 70 x 60 x 70 leaves, held by a trunk: past the cap from its middle.
    fill(
        &mut w,
        IVec3::new(-35, 0, -35),
        IVec3::new(34, 59, 34),
        LEAVES,
    );
    fill(&mut w, IVec3::new(0, 0, 0), IVec3::new(1, 59, 1), WOOD);
    // Four bricks without foliage, older (lower z) than the canopy's.
    let mut keys: Vec<IVec3> = (0..4).map(|i| IVec3::new(-12 + 3 * i, 1, -12)).collect();
    keys.push(IVec3::new(0, 3, 0));
    w.queue_foliage_checks(&mut keys);
    assert_eq!(w.foliage.checks().len(), 5);
    let mut changed = Vec::new();
    let s = w.step_foliage(FAST, &mut changed);
    assert!(s.visited as usize > 2 * MAX_FOLIAGE_SEARCH, "{s:?}");
    assert_eq!(s.checks, 5);
    assert!(w.foliage.checks().is_empty());
    assert_eq!(s.detached, 0);
}
