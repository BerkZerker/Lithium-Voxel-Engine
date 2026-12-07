//! The light list's tests.

use super::*;
use glam::UVec3;
use lithium_core::testutil::mat::{GLOW, GLOW_BLUE, STONE};
use lithium_core::{LevelConfig, WorldConfig};

fn sync(w: &mut World, list: &mut LightList) -> bool {
    let mut changed = Vec::new();
    let complete = w.dirty.take_changed_bricks(&mut changed);
    list.note_streaming(w);
    list.note_changed(&changed, complete);
    let r = list.update(w, usize::MAX);
    list.finish(glam::DVec3::ZERO);
    w.dirty.clear();
    r
}

#[test]
fn lamps_are_found_and_follow_edits() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    sync(&mut w, &mut list);
    assert!(list.lights().is_empty());
    // A stone slab, one lamp on it and one buried in it.
    for x in 0..16 {
        for z in 0..16 {
            for y in 0..3 {
                w.set_voxel(0, IVec3::new(x, y, z), STONE).unwrap();
            }
        }
    }
    w.set_voxel(0, IVec3::new(8, 3, 8), GLOW).unwrap();
    w.set_voxel(0, IVec3::new(4, 1, 4), GLOW_BLUE).unwrap();
    assert!(sync(&mut w, &mut list));
    assert_eq!(list.lights().len(), 1, "the buried lamp has no open face");
    let l = list.lights()[0];
    assert_eq!((l.voxel, l.material()), ([8, 3, 8], GLOW));
    // On the slab: every face but the one below is open.
    assert_eq!(l.faces(), 0b11_0111);
    assert!(list.draw()[0][0] == list.draw_total() && list.total_power() > 0.0);
    // Remove it: the list empties.
    w.set_voxel(0, IVec3::new(8, 3, 8), 0).unwrap();
    assert!(sync(&mut w, &mut list));
    assert!(list.lights().is_empty());
    assert!(!sync(&mut w, &mut list), "nothing changed");
}

/// A window taller than the light reach takes
/// lights only from the reach box, which follows the camera's chunk
/// even where no slot of the window changed.
#[test]
fn lights_come_from_the_reach_box_only() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(3, 7, 3),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    let mut list = LightList::new();
    list.set_reach(UVec3::splat(3));
    // A lamp on a stone voxel three chunks below the camera's chunk:
    // inside the window (rows -3..=3), outside the reach (-1..=1).
    let v = IVec3::new(8, -3 * 64 + 4, 8);
    w.set_voxel(0, v - IVec3::Y, STONE).unwrap();
    w.set_voxel(0, v, GLOW).unwrap();
    sync(&mut w, &mut list);
    assert!(list.lights().is_empty());
    // Two chunks down: the lamp's row is still in the window and
    // unchanged, but now inside the reach.
    w.recenter_level(0, IVec3::new(0, -2, 0), &mut d).unwrap();
    assert!(sync(&mut w, &mut list));
    assert_eq!(list.lights().len(), 1);
    assert_eq!(list.lights()[0].voxel, v.to_array());
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    assert!(sync(&mut w, &mut list));
    assert!(list.lights().is_empty());
}

/// Over the cap the dimmest lights go, the nearest of them staying, however
/// late the bright one comes in coordinate order.
#[test]
fn a_full_list_cuts_the_dimmest_farthest_lights() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let lum = |m: u8| {
        let e = w.materials.get(m).emission;
        0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2]
    };
    let (bright, dim) = if lum(GLOW) > lum(GLOW_BLUE) {
        (GLOW, GLOW_BLUE)
    } else {
        (GLOW_BLUE, GLOW)
    };
    assert!(lum(bright) > lum(dim));
    let mut list = LightList::new();
    list.cap = 3;
    // The reach box spans chunks -1..=0 in x and z; its centre is
    // chunk 0, where the bright lamp sits, last in z-major order.
    let lamps = [
        (IVec3::new(-56, 8, -56), dim),
        (IVec3::new(-48, 8, -56), dim),
        (IVec3::new(-56, 8, 8), dim),
        (IVec3::new(8, 8, 8), bright),
    ];
    for (v, m) in lamps {
        w.set_voxel(0, v, m).unwrap();
    }
    assert!(sync(&mut w, &mut list));
    let kept: Vec<_> = list.lights().iter().map(|l| l.voxel).collect();
    // Chunk (-1, 0, 0) is nearer the centre than chunk (-1, 0, -1),
    // which keeps the first of its two.
    assert_eq!(kept, vec![[-56, 8, -56], [-56, 8, 8], [8, 8, 8]]);
}

/// Each torch's head flickers with one seed of its own (avoiding a
/// synchronised strobe across torches): the seed table gives every head
/// voxel's cell its anchor's seed, and the frame's clusters hold one torch
/// each.
#[test]
fn each_torch_flickers_with_its_own_seed() {
    use lithium_core::testutil::mat::{TORCH_FLAME, TORCH_FLAME_CORE, TORCH_WOOD};
    use lithium_core::torch::{TorchPart, TorchSettings, torch_boxes};
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    sync(&mut w, &mut list);
    let s = TorchSettings::default();
    // Two torches 9 voxels apart on a floor, one head across a 4-voxel
    // cell border.
    let mut heads = Vec::new();
    for hit in [IVec3::new(10, 4, 10), IVec3::new(19, 4, 10)] {
        let mut head = Vec::new();
        for b in torch_boxes(&s, hit, IVec3::Y).unwrap() {
            let m = match b.part {
                TorchPart::Stick => TORCH_WOOD,
                TorchPart::Flame => TORCH_FLAME,
                TorchPart::Core => TORCH_FLAME_CORE,
            };
            for z in b.min.z..b.max.z {
                for y in b.min.y..b.max.y {
                    for x in b.min.x..b.max.x {
                        w.set_voxel(0, IVec3::new(x, y, z), m).unwrap();
                        if b.glows() {
                            head.push(IVec3::new(x, y, z));
                        }
                    }
                }
            }
        }
        heads.push(head);
    }
    sync(&mut w, &mut list);
    let table = list.take_flicker_table().expect("a new table").to_vec();
    let find = |c: IVec3| {
        let h = clusters::hash3i(c) as usize;
        (0..clusters::FLICKER_PROBES)
            .map(|p| table[(h + p) & (FLICKER_SLOTS - 1)])
            .find(|e| e.voxel == c.to_array())
            .map(|e| e.packed)
    };
    let flicker: Vec<bool> = (0..256).map(|m| m == 69 || m == 70).collect();
    let mut seeds = Vec::new();
    for head in &heads {
        let anchor = head.iter().copied().reduce(IVec3::min).unwrap();
        for &v in head {
            assert_eq!(flicker_anchor(&w, v, &flicker), anchor, "voxel {v}");
        }
        let seed = flicker_seed(anchor);
        for l in list.lights() {
            let v = IVec3::from_array(l.voxel);
            if head.contains(&v) {
                assert_eq!(find(v.div_euclid(IVec3::splat(4))), Some(seed));
            }
        }
        seeds.push(seed);
    }
    assert_ne!(seeds[0], seeds[1]);
    let mut frame = FrameClusters::default();
    let input = FrameInputs {
        camera: glam::DVec3::new(2.0, 1.0, 2.0),
        origin: glam::DVec3::ZERO,
        clock: 1.0,
        amplitude: 0.3,
        range_m: 16.0,
    };
    list.frame_clusters(&mut frame, std::iter::empty(), &input);
    assert_eq!(frame.clusters.len(), 2);
    for c in &frame.clusters {
        assert_eq!(c.flags, CLUSTER_FLICKER | CLUSTER_FLAME);
        assert!(c.power > 0.0 && c.extent > 0.0);
    }
    assert!(frame.pairs.is_empty());
    // A ball between them pairs with both.
    let ball = (
        glam::Vec3::new(1.85, 1.6, 1.3),
        glam::Vec3::new(2.15, 1.9, 1.6),
    );
    list.frame_clusters(&mut frame, std::iter::once(ball), &input);
    assert_eq!(frame.clusters.len(), 2);
    assert_eq!(frame.pairs.len(), 2);
    assert!(list.take_flicker_table().is_none(), "taken");
}

/// A lamp's open faces read its neighbours across brick and chunk
/// borders as the voxels there (the scan reads the neighbouring bricks
/// directly).
#[test]
fn faces_across_brick_and_chunk_borders_read_the_neighbours() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    sync(&mut w, &mut list);
    let mut h = 11u32;
    let mut lamps = Vec::new();
    for _ in 0..400 {
        h = h.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
        // Near the borders at x, z in {-1, 0, 7, 8, ...}.
        let pick = |r: u32| [-2, -1, 0, 1, 6, 7, 8, 9, 15, 16][(r % 10) as usize];
        let v = IVec3::new(pick(h), 4 + (h >> 4) as i32 % 10, pick(h >> 8));
        let m = match h >> 29 {
            0 | 1 => GLOW,
            2 => GLOW_BLUE,
            _ => STONE,
        };
        w.set_voxel(0, v, m).unwrap();
        lamps.push(v);
    }
    sync(&mut w, &mut list);
    let mut want = Vec::new();
    for v in lamps {
        let m = w.get_voxel(0, v);
        if m != GLOW && m != GLOW_BLUE {
            continue;
        }
        let mut faces = 0;
        for (f, d) in super::scan::DIRS.iter().enumerate() {
            if w.get_voxel(0, v + *d) == 0 {
                faces |= 1 << f;
            }
        }
        if faces != 0 {
            want.push((v.to_array(), m, faces));
        }
    }
    want.sort_unstable();
    want.dedup();
    let mut got: Vec<_> = list
        .lights()
        .iter()
        .map(|l| (l.voxel, l.material(), l.faces()))
        .collect();
    got.sort_unstable();
    assert!(want.len() > 50);
    assert_eq!(got, want);
}

/// A frame's rescans stop at the budget, the rest wait their turn oldest
/// first, and a chunk changed every frame does not hold the others back.
#[test]
fn a_budget_spreads_rescans_oldest_first() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(4, 1, 4),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    let lamp = |cx: i32, cz: i32| IVec3::new(cx * 64 + 8, 8, cz * 64 + 8);
    let chunks: Vec<_> = (-2..2).flat_map(|z| (-2..2).map(move |x| (x, z))).collect();
    for &(x, z) in &chunks {
        w.set_voxel(0, lamp(x, z), GLOW).unwrap();
    }
    sync(&mut w, &mut list);
    assert_eq!(list.lights().len(), 16);
    for &(x, z) in &chunks {
        w.set_voxel(0, lamp(x, z), GLOW_BLUE).unwrap();
    }
    let blue = |list: &LightList| {
        list.chunks
            .values()
            .flat_map(|c| &c.lights)
            .filter(|l| l.material() == GLOW_BLUE)
            .count()
    };
    let mut frames = 0;
    while blue(&list) < 16 {
        let mut changed = Vec::new();
        let complete = w.dirty.take_changed_bricks(&mut changed);
        list.note_changed(&changed, complete);
        // One lamp a frame (each chunk costs its light and one).
        assert!(list.update(&w, 1));
        w.dirty.clear();
        frames += 1;
        assert_eq!(blue(&list), frames.min(16), "frame {frames}");
        // The first chunk changes again every frame.
        let m = if frames % 2 == 0 { GLOW_BLUE } else { GLOW };
        w.set_voxel(0, lamp(-2, -2), m).unwrap();
        assert!(frames < 40);
    }
    assert!(frames <= 17);
}

/// The rescans' waves guess each chunk's cost from the lights it had;
/// whether the guess is low (the chunks gained lights) or high (they lost
/// them), a frame takes exactly the chunks the budget takes one at a time,
/// and the list ends as a full scan finds it; scanned one at a time (the
/// pool's tier busy) as well.
#[test]
fn a_budget_takes_the_same_chunks_whatever_the_waves_guess() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(4, 1, 4),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    let chunks: Vec<_> = (-2..2).flat_map(|z| (-2..2).map(move |x| (x, z))).collect();
    // Off the chunks' faces, so a change queues its chunk alone.
    let lamp = |(cx, cz): (i32, i32), j: i32| {
        IVec3::new(cx * 64 + 16 + 2 * (j % 16), 8, cz * 64 + 16 + 2 * (j / 16))
    };
    let set = |w: &mut World, counts: &[i32], m: u8| {
        for (&c, &n) in chunks.iter().zip(counts) {
            for j in 0..40 {
                w.set_voxel(0, lamp(c, j), if j < n { m } else { 0 })
                    .unwrap();
            }
        }
    };
    let ones = vec![1; chunks.len()];
    set(&mut w, &ones, GLOW);
    sync(&mut w, &mut list);
    assert_eq!(list.lights().len(), 16);
    let many: Vec<i32> = (0..chunks.len() as i32)
        .map(|i| 1 + (i * 7) % 13 * 3)
        .collect();
    let budget = 20;
    // A new material each round, so every chunk changes; on the pool,
    // then one at a time (its tier busy).
    let rounds = [
        (many.clone(), GLOW_BLUE, true),
        (ones.clone(), GLOW, true),
        (many, GLOW_BLUE, false),
        (ones, GLOW, false),
    ];
    for (counts, m, parallel) in rounds {
        set(&mut w, &counts, m);
        let mut changed = Vec::new();
        let complete = w.dirty.take_changed_bricks(&mut changed);
        list.note_changed(&changed, complete);
        w.dirty.clear();
        // The queue is in key order; each chunk costs its lights and one.
        let mut left = chunks.len();
        while left > 0 {
            let mut spent = 0;
            while spent < budget && left > 0 {
                spent += counts[chunks.len() - left] as usize + 1;
                left -= 1;
            }
            assert!(list.rescan(&w, budget, parallel));
            assert_eq!(list.queue.len(), left);
        }
        let mut fresh = LightList::new();
        sync(&mut w, &mut fresh);
        let lights = |l: &LightList| -> Vec<Vec<GpuLight>> {
            l.chunks.values().map(|c| c.lights.clone()).collect()
        };
        assert_eq!(lights(&list), lights(&fresh));
    }
}

/// A brick changed on a chunk's face rescans the chunk across it, whose
/// border lamps it opened or closed faces of.
#[test]
fn a_change_on_a_chunk_face_rescans_the_chunk_across_it() {
    let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 1, 2),
        max_trace_distance: f32::INFINITY,
    }]));
    w.dirty.record_changed_bricks(true);
    let mut list = LightList::new();
    // A lamp in the corner of chunk (-1, 0, -1), walled across its +X
    // and +Z faces by voxels of chunks (0, 0, -1) and (-1, 0, 0).
    let lamp = IVec3::new(-1, 8, -1);
    let walls = [IVec3::new(0, 8, -1), IVec3::new(-1, 8, 0)];
    w.set_voxel(0, lamp, GLOW).unwrap();
    for v in walls {
        w.set_voxel(0, v, STONE).unwrap();
    }
    sync(&mut w, &mut list);
    let faces = |list: &LightList| list.lights()[0].faces();
    assert_eq!(faces(&list) & 0b01_0001, 0);
    for v in walls {
        w.set_voxel(0, v, 0).unwrap();
    }
    sync(&mut w, &mut list);
    assert_eq!(faces(&list) & 0b01_0001, 0b01_0001, "both faces opened");
    w.set_voxel(0, walls[0], STONE).unwrap();
    sync(&mut w, &mut list);
    assert_eq!(faces(&list) & 0b01_0001, 0b01_0000, "+X closed again");
}
