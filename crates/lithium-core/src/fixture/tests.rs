//! Tests of popping fixtures (torches): every way a support goes, undo
//! and redo, replays, supports that stay, and the cost path.

use glam::{DVec3, IVec3, UVec3};

use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::destruct::{DestroyCommand, ToolParams};
use crate::history::EditHistory;
use crate::materials::AIR;
use crate::packed::PackedChunk;
use crate::testutil::mat::{DIRT, STONE, TORCH_FLAME, TORCH_FLAME_CORE, TORCH_WOOD};
use crate::torch::{TorchPart, TorchSettings, torch_boxes};
use crate::{CommandKind, Edit};

/// 4^3 chunks around the origin, stone below y = 0.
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

/// Write a torch placed on solid voxel `hit` at face `normal`, straight
/// into the world (not through a history, so nothing checks it).
fn torch(w: &mut World, hit: IVec3, normal: IVec3) -> usize {
    let mut n = 0;
    for b in torch_boxes(&TorchSettings::default(), hit, normal).unwrap() {
        let m = match b.part {
            TorchPart::Stick => TORCH_WOOD,
            TorchPart::Flame => TORCH_FLAME,
            TorchPart::Core => TORCH_FLAME_CORE,
        };
        fill(w, b.min, b.max - IVec3::ONE, m);
    }
    for z in hit.z - 12..hit.z + 12 {
        for y in hit.y - 12..hit.y + 24 {
            for x in hit.x - 12..hit.x + 12 {
                n += is_fixture(w, IVec3::new(x, y, z)) as usize;
            }
        }
    }
    n
}

fn is_fixture(w: &World, v: IVec3) -> bool {
    w.materials.attached(w.get_voxel(0, v))
}

fn fixtures(w: &World, centre: IVec3) -> usize {
    let mut n = 0;
    for z in centre.z - 12..centre.z + 12 {
        for y in centre.y - 12..centre.y + 24 {
            for x in centre.x - 12..centre.x + 12 {
                n += is_fixture(w, IVec3::new(x, y, z)) as usize;
            }
        }
    }
    n
}

/// A brush that removes the voxels `lo..=hi`.
fn dig(lo: IVec3, hi: IVec3) -> Edit {
    Edit::Box {
        min: lo.as_dvec3() / 16.0,
        max: (hi + IVec3::ONE).as_dvec3() / 16.0,
        material: AIR,
    }
}

/// The voxels round the floor torch.
fn area(w: &World) -> Vec<u8> {
    let mut out = Vec::new();
    for z in FLOOR.z - 10..FLOOR.z + 10 {
        for y in FLOOR.y - 8..FLOOR.y + 24 {
            for x in FLOOR.x - 10..FLOOR.x + 10 {
                out.push(w.get_voxel(0, IVec3::new(x, y, z)));
            }
        }
    }
    out
}

const FLOOR: IVec3 = IVec3::new(20, -1, 20);

#[test]
fn a_floor_torch_pops_when_its_floor_is_dug_and_undo_restores_it() {
    let mut w = world();
    let n = torch(&mut w, FLOOR, IVec3::Y);
    assert!(n > 40);
    let before = area(&w);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &dig(FLOOR - IVec3::new(4, 3, 4), FLOOR + IVec3::new(4, 0, 4)),
    )
    .unwrap();
    assert_eq!(fixtures(&w, FLOOR), 0, "the torch popped off");
    assert_eq!(h.undo_depth(), 1, "in the same undo step");
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(fixtures(&w, FLOOR), n);
    assert_eq!(area(&w), before);
    assert!(h.redo(&mut w).unwrap());
    assert_eq!(fixtures(&w, FLOOR), 0);
}

#[test]
fn a_wall_torch_pops_with_its_wall() {
    for normal in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
        let mut w = world();
        // A wall column of dirt 40 voxels tall, standing on the stone.
        let hit = IVec3::new(30, 20, 30);
        fill(
            &mut w,
            hit - normal * 6 - IVec3::new(6, 20, 6),
            hit + IVec3::new(6, 20, 6),
            DIRT,
        );
        // Clear the air side of the wall.
        let air = hit + normal;
        let (lo, hi) = (
            air.min(air + normal * 6) - IVec3::new(6, 20, 6),
            air.max(air + normal * 6) + IVec3::new(6, 20, 6),
        );
        fill(&mut w, lo, hi, AIR);
        let n = torch(&mut w, hit, normal);
        assert!(n > 40, "{normal}");
        let mut h = EditHistory::default();
        // Dig a small hole behind the torch, leaving the wall elsewhere:
        // the stick still touches the rest of it.
        h.apply(&mut w, &dig(hit - IVec3::ONE, hit + IVec3::ONE))
            .unwrap();
        assert_eq!(fixtures(&w, hit), n, "{normal}: other contacts hold it");
        // Take the whole wall away.
        h.apply(
            &mut w,
            &dig(
                hit - normal * 6 - IVec3::new(8, 20, 8),
                hit + IVec3::new(8, 20, 8),
            ),
        )
        .unwrap();
        assert_eq!(fixtures(&w, hit), 0, "{normal}");
    }
}

#[test]
fn a_torch_whose_support_stays_is_untouched() {
    let mut w = world();
    let n = torch(&mut w, FLOOR, IVec3::Y);
    let mut h = EditHistory::default();
    // Dig beside it, below the next voxels, and above it.
    h.apply(
        &mut w,
        &dig(FLOOR + IVec3::new(5, -3, 0), FLOOR + IVec3::new(9, 0, 4)),
    )
    .unwrap();
    h.apply(
        &mut w,
        &dig(
            FLOOR + IVec3::new(-9, -3, -9),
            FLOOR + IVec3::new(-5, 0, -5),
        ),
    )
    .unwrap();
    assert_eq!(fixtures(&w, FLOOR), n);
    // Dig out under half of it: the other half still holds it.
    h.apply(
        &mut w,
        &dig(FLOOR - IVec3::new(2, 2, 2), FLOOR + IVec3::new(0, 0, 2)),
    )
    .unwrap();
    assert_eq!(fixtures(&w, FLOOR), n);
    // Another torch is not held by this one: all of it goes with the floor.
    h.apply(
        &mut w,
        &dig(FLOOR - IVec3::new(3, 3, 3), FLOOR + IVec3::new(3, 0, 3)),
    )
    .unwrap();
    assert_eq!(fixtures(&w, FLOOR), 0);
}

#[test]
fn two_torches_pop_alone() {
    let mut w = world();
    let (a, b) = (IVec3::new(10, -1, 10), IVec3::new(40, -1, 10));
    let n = torch(&mut w, a, IVec3::Y);
    torch(&mut w, b, IVec3::Y);
    let mut h = EditHistory::default();
    h.apply(
        &mut w,
        &dig(a - IVec3::new(3, 3, 3), a + IVec3::new(3, 0, 3)),
    )
    .unwrap();
    assert_eq!(fixtures(&w, a), 0);
    assert_eq!(fixtures(&w, b), n);
}

#[test]
fn a_blast_and_a_cut_pop_it_too() {
    let mut w = world();
    let n = torch(&mut w, FLOOR, IVec3::Y);
    let mut h = EditHistory::default();
    let debris = w.allocate_object_serials(crate::destruct::MAX_DEBRIS_OBJECTS);
    let plan = w
        .plan_destroy(&DestroyCommand {
            origin: FLOOR,
            force: 2 * 1024,
            dir: IVec3::ZERO,
            tool: ToolParams::ROUND,
            seed: 3,
            serial: Some(debris),
        })
        .unwrap();
    h.destroy(&mut w, plan).unwrap();
    assert_eq!(fixtures(&w, FLOOR), 0, "the blast took the floor");
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(fixtures(&w, FLOOR), n);

    // A cut of the floor into an object.
    let cut = crate::command::CutCommand::at_rest(
        crate::FixedEdit::from_edit(&dig(
            FLOOR - IVec3::new(6, 4, 6),
            FLOOR + IVec3::new(6, 0, 6),
        )),
        w.allocate_object_serial(),
    );
    h.cut(&mut w, &cut).unwrap();
    assert_eq!(fixtures(&w, FLOOR), 0);
    assert!(h.undo(&mut w).unwrap());
    assert_eq!(fixtures(&w, FLOOR), n);
}

#[test]
fn a_replay_of_the_log_reproduces_the_pop() {
    let build = || {
        let mut w = world();
        torch(&mut w, FLOOR, IVec3::Y);
        w
    };
    let mut a = build();
    a.log.start();
    let mut h = EditHistory::default();
    h.apply(
        &mut a,
        &dig(FLOOR - IVec3::new(4, 3, 4), FLOOR + IVec3::new(4, 0, 4)),
    )
    .unwrap();
    let log = a.log.take();
    assert_eq!(fixtures(&a, FLOOR), 0);
    let mut b = build();
    for (step, c) in &log {
        b.apply_command(c, *step).unwrap();
    }
    assert_eq!(fixtures(&b, FLOOR), 0);
    assert_eq!(b.state_hash(), a.state_hash());
    assert!(
        log.iter()
            .all(|(_, c)| matches!(c.kind, CommandKind::Edit(_)))
    );
}

#[test]
fn placing_and_far_edits_do_not_scan() {
    let mut w = world();
    torch(&mut w, FLOOR, IVec3::Y);
    let mut h = EditHistory::default();
    // Placing marks nothing, even next to the torch.
    h.apply(
        &mut w,
        &Edit::Box {
            min: DVec3::new(30.0, 0.0, 20.0) / 16.0,
            max: DVec3::new(34.0, 4.0, 24.0) / 16.0,
            material: STONE,
        },
    )
    .unwrap();
    assert_eq!(w.fixtures.scanned, 0);
    // A dig far from it scans only its own neighbourhood (27 bricks at
    // most), never the torch's: nothing is removed.
    h.apply(
        &mut w,
        &dig(IVec3::new(-40, -4, -40), IVec3::new(-36, 0, -36)),
    )
    .unwrap();
    assert!(w.fixtures.scanned <= 27 * 2, "{}", w.fixtures.scanned);
    assert!(fixtures(&w, FLOOR) > 0);
}

#[test]
fn a_pack_without_fixture_materials_records_nothing() {
    assert!(!crate::MaterialRegistry::empty().has_attached());
    assert!(world().materials.has_attached());
    let mut w = world();
    w.materials = crate::MaterialRegistry::empty();
    w.set_voxel(0, FLOOR, AIR).unwrap();
    assert!(w.fixtures.is_empty());
}

/// The neighbourhood of close marks (a bitmap over their box) and of
/// spread ones (a sort) are the same set, ascending.
#[test]
fn near_bricks_is_every_neighbour_once_in_order() {
    let mut h = 9u32;
    for spread in [3, 40, 5000] {
        let mut marked: Vec<IVec3> = (0..60)
            .map(|_| {
                let mut c = || {
                    h = crate::hash::hash_u32(h);
                    (h % spread) as i32 - spread as i32 / 2
                };
                IVec3::new(c(), c(), c())
            })
            .collect();
        marked.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        marked.dedup();
        let mut want: Vec<IVec3> = marked
            .iter()
            .flat_map(|&k| {
                (-1..=1).flat_map(move |z| {
                    (-1..=1).flat_map(move |y| (-1..=1).map(move |x| k + IVec3::new(x, y, z)))
                })
            })
            .collect();
        want.sort_unstable_by_key(|k| (k.z, k.y, k.x));
        want.dedup();
        assert_eq!(near_bricks(&marked), want, "spread {spread}");
    }
}
