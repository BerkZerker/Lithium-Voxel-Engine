use std::collections::BTreeSet;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::Level;
use lithium_core::coords::chunk_size_m;

use super::*;

#[test]
fn rings_then_finer_levels_then_distance() {
    let cam = Vec3::new(1.0, 2.0, 1.0);
    // Level 0 chunks are 4 m, level 3 chunks 32 m.
    let near0 = priority(cam, 0, IVec3::ZERO);
    let near3 = priority(cam, 3, IVec3::ZERO);
    let ring2_l0 = priority(cam, 0, IVec3::new(3, 0, 0)); // 8..12 m away
    let far_l3 = priority(cam, 3, IVec3::new(1, 0, 0)); // 31 m away: ring 0
    assert!(near0 < near3, "same ring: finer first");
    assert!(near3 < ring2_l0, "ring 0 of any level before ring 2");
    assert!(
        far_l3 < ring2_l0,
        "31 m at level 3 is ring 0, before ring 2"
    );
    // Within a ring and level, nearer first.
    let a = priority(cam, 0, IVec3::new(-1, 0, 0));
    let b = priority(cam, 0, IVec3::new(1, 0, 0));
    assert!(a < b, "1 m away before 3 m away");
}

/// A level 0 row of chunks -8..8 along x.
fn row() -> Vec<Level> {
    vec![Level::new(0, UVec3::new(16, 1, 1), 64.0, IVec3::ZERO)]
}

#[test]
fn queue_pops_nearest_and_ignores_chunks_outside_the_window() {
    let levels = row();
    let mut q = RequestQueue::new(&levels);
    for x in [5, -2, 9, 0, 3, 0] {
        q.push(&levels, 0, IVec3::new(x, 0, 0));
    }
    assert_eq!(q.len(), 4, "9 is outside, 0 twice is one request");
    q.prepare(Vec3::splat(0.5), &levels);
    let order: Vec<i32> = std::iter::from_fn(|| q.pop()).map(|r| r.coord.x).collect();
    assert_eq!(order, vec![0, -2, 3, 5]);
    assert!(q.is_empty());
}

#[test]
fn adding_requests_rekeys_the_queue_for_the_current_camera() {
    let levels = row();
    let mut q = RequestQueue::new(&levels);
    for x in [-3, 0, 3] {
        q.push(&levels, 0, IVec3::new(x, 0, 0));
    }
    q.prepare(Vec3::new(-10.0, 0.5, 0.5), &levels);
    assert_eq!(q.pop().map(|r| r.coord.x), Some(-3));
    // Without new entries the order is kept (no per-frame re-key) ...
    q.prepare(Vec3::new(20.0, 0.5, 0.5), &levels);
    assert_eq!(q.pop().map(|r| r.coord.x), Some(0));
    // ... a push re-keys everything for the camera of that frame.
    q.push(&levels, 0, IVec3::new(-1, 0, 0));
    q.prepare(Vec3::new(20.0, 0.5, 0.5), &levels);
    let order: Vec<i32> = std::iter::from_fn(|| q.pop()).map(|r| r.coord.x).collect();
    assert_eq!(order, vec![3, -1]);
}

/// xorshift64*: a fixed stream without a dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn range(&mut self, lo: i32, hi: i32) -> i32 {
        lo + self.below((hi - lo + 1) as u64) as i32
    }
}

/// The order the queue must reproduce: every requested in-window chunk
/// keyed for the key camera and fully sorted (the pre- queue, minus its
/// stale entries and with exact key ties broken by level and z, y, x).
#[derive(Default)]
struct Model {
    set: BTreeSet<(usize, [i32; 3])>,
    /// The set sorted at the last re-key, most urgent last.
    sorted: Vec<(usize, IVec3)>,
    dirty: bool,
}

impl Model {
    fn push(&mut self, levels: &[Level], li: usize, c: IVec3) {
        self.dirty = true;
        if levels[li].contains(c) {
            self.set.insert((li, c.to_array()));
        }
    }

    fn prepare(&mut self, camera: Vec3, levels: &[Level]) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        self.sorted.clear();
        self.sorted
            .extend(self.set.iter().map(|&(li, c)| (li, IVec3::from_array(c))));
        self.sorted.sort_by_key(|&(li, c)| {
            let key = priority(camera, levels[li].lod, c);
            std::cmp::Reverse((key, li, c.z, c.y, c.x))
        });
    }

    fn pop(&mut self) -> Option<(usize, IVec3)> {
        let (li, c) = self.sorted.pop()?;
        assert!(self.set.remove(&(li, c.to_array())), "a pop after a push");
        Some((li, c))
    }
}

/// Random flights, jumps, re-requests (also outside the windows), scans
/// and pops over windows of several shapes and lods, the camera often on
/// chunk boundaries (exact key ties): the ring walk pops exactly the
/// model's order.
#[test]
fn the_ring_walk_pops_in_full_sort_order() {
    for seed in 1..=24u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let n = 1 + rng.below(4) as usize;
        let mut levels: Vec<Level> = (0..n)
            .map(|li| {
                let dims = UVec3::new(
                    1 + rng.below(9) as u32,
                    1 + rng.below(7) as u32,
                    1 + rng.below(9) as u32,
                );
                Level::new(li as u8 + (seed % 3 == 0) as u8, dims, 64.0, IVec3::ZERO)
            })
            .collect();
        let mut q = RequestQueue::new(&levels);
        let mut m = Model::default();
        let mut camera = Vec3::new(0.5, 1.0, 0.5);
        let scan = |levels: &[Level], q: &mut RequestQueue, m: &mut Model, rng: &mut Rng| {
            q.clear();
            m.set.clear();
            m.sorted.clear();
            for (li, l) in levels.iter().enumerate() {
                for c in l.window_coords() {
                    if rng.below(4) != 0 {
                        q.push(levels, li, c);
                        m.push(levels, li, c);
                    }
                }
            }
        };
        scan(&levels, &mut q, &mut m, &mut rng);
        let mut popped = 0;
        for _ in 0..300 {
            match rng.below(10) {
                0..=4 => {
                    // Move: small steps, sometimes snapped to a boundary.
                    let step = Vec3::new(
                        rng.range(-30, 30) as f32 * 0.1,
                        rng.range(-10, 10) as f32 * 0.1,
                        rng.range(-30, 30) as f32 * 0.1,
                    );
                    camera += step;
                    if rng.below(3) == 0 {
                        camera = (camera * 0.5).round() * 2.0;
                    }
                    if rng.below(40) == 0 {
                        camera += Vec3::new(rng.range(-200, 200) as f32, 0.0, 0.0);
                    }
                    for li in 0..levels.len() {
                        let center = (camera / chunk_size_m(levels[li].lod)).floor().as_ivec3();
                        let delta = levels[li].recenter(center);
                        for c in &delta.invalidated {
                            m.set.remove(&(li, c.to_array()));
                        }
                        for &c in &delta.required {
                            q.push(&levels, li, c);
                            m.push(&levels, li, c);
                        }
                    }
                }
                5 => {
                    // Cancelled or retried chunks, some outside the window.
                    for _ in 0..rng.below(6) {
                        let li = rng.below(levels.len() as u64) as usize;
                        let l = &levels[li];
                        let c = l.origin
                            + IVec3::new(
                                rng.range(-2, l.dims.x as i32 + 1),
                                rng.range(-2, l.dims.y as i32 + 1),
                                rng.range(-2, l.dims.z as i32 + 1),
                            );
                        q.push(&levels, li, c);
                        m.push(&levels, li, c);
                    }
                }
                6 if rng.below(8) == 0 => scan(&levels, &mut q, &mut m, &mut rng),
                _ => {}
            }
            q.prepare(camera, &levels);
            m.prepare(camera, &levels);
            for _ in 0..rng.below(40) {
                let got = q.pop().map(|r| (r.level, r.coord));
                assert_eq!(got, m.pop(), "seed {seed}, pop {popped}");
                popped += 1;
            }
            assert_eq!(q.len(), m.set.len(), "seed {seed}");
        }
        while let Some(want) = m.pop() {
            assert_eq!(
                q.pop().map(|r| (r.level, r.coord)),
                Some(want),
                "seed {seed}"
            );
        }
        assert_eq!(q.pop(), None);
    }
}
