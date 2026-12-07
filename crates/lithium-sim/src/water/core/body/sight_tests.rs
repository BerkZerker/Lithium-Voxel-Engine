//! First sight in turns: water streamed in that would not fit a tick's
//! budget is found nearest the anchor first, a body's first refresh waiting
//! a tick when its discovery spent the budget, and in the end the bodies
//! are those a tick without a budget finds; the mass is exact every tick.

use lithium_core::materials::AIR;

use super::tests::{T, v, water};

/// Three pools at growing distance from the anchor (chunk 0) in pits 8
/// voxels deep: 32 x 32, 32 x 32 and 64 x 64, each 6 voxels of water.
fn pools() -> T {
    let pit = |x: i32, z: i32, n: i32| {
        [
            (v(x, -8, z), v(x + n, 0, z + n), AIR),
            (v(x, -8, z), v(x + n, -2, z + n), water()),
        ]
    };
    let mut boxes = Vec::new();
    boxes.extend(pit(0, 0, 32));
    boxes.extend(pit(64, 64, 32));
    boxes.extend(pit(-120, -120, 64));
    T::new(&boxes)
}

#[test]
fn first_sight_spreads_nearest_first_and_ends_where_one_tick_does() {
    let mut whole = pools();
    whole.tick();
    let mut t = pools();
    t.b.sight = 16_384;
    let m0 = t.mass();
    t.tick();
    assert_eq!(t.mass(), m0, "mass after the first tick");
    // The nearest pool is found first, its first refresh waits a tick;
    // the farthest is not found yet.
    assert!(
        t.b.owner(v(4, -4, 4)).is_some(),
        "the nearest pool is found"
    );
    assert!(t.b.owner(v(-100, -4, -100)).is_none(), "the far pool waits");
    for _ in 0..8 {
        t.tick();
        assert_eq!(t.mass(), m0, "mass while the first sight spreads");
    }
    assert!(t.b.waiting.is_empty() && t.b.loose.is_empty());
    for p in [v(4, -4, 4), v(70, -4, 70), v(-100, -4, -100)] {
        let (a, b) = (whole.body_at(p), t.body_at(p));
        assert_eq!(
            (a.volume(), a.level(), a.voxels()),
            (b.volume(), b.level(), b.voxels()),
            "the pool at {p} as one tick finds it"
        );
    }
}

#[test]
fn a_world_whose_first_sight_fits_is_found_in_one_tick() {
    let mut t = pools();
    t.tick();
    assert!(t.b.waiting.is_empty() && t.b.loose.is_empty());
    for p in [v(4, -4, 4), v(70, -4, 70), v(-100, -4, -100)] {
        assert!(t.body_at(p).cap().is_some(), "the pool at {p} is refreshed");
    }
}

/// The first sight's front found by its ball search is the one the whole
/// walk gives, on random loose water, placed water and anchors, near and
/// far.
#[test]
fn the_sight_search_finds_the_front_a_whole_walk_finds() {
    use super::flood::{BKey, Cells, unbkey};
    use super::sight::{front, search};
    use glam::IVec3;

    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = move |n: u64| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s % n
    };
    for round in 0..300 {
        let mut loose = Cells::new();
        let mut placed = Cells::new();
        let (w, h) = (1 + rnd(48) as i32, 1 + rnd(6) as i32);
        let density = 1 + rnd(100);
        for z in -w..w {
            for y in -h..h {
                for x in -w..w {
                    if rnd(100) >= density {
                        continue;
                    }
                    let m: [u64; 8] = match rnd(4) {
                        0 => [u64::MAX; 8],
                        1 => [0; 8],
                        _ => std::array::from_fn(|_| rnd(u64::MAX)),
                    };
                    loose.insert((z, y, x), m);
                    match rnd(8) {
                        0 => {
                            placed.insert((z, y, x), m);
                        }
                        1 => {
                            placed.insert((z, y, x), std::array::from_fn(|i| m[i] & rnd(u64::MAX)));
                        }
                        _ => {}
                    }
                }
            }
        }
        let reach = if rnd(4) == 0 { 40 } else { 6 };
        let anchors: Vec<IVec3> = (0..rnd(4))
            .map(|_| {
                let mut c = || rnd(2 * reach + 1) as i32 - reach as i32;
                IVec3::new(c(), c() / 4, c())
            })
            .collect();
        let n = [1, 7, 64, 500, 5000][rnd(5) as usize];
        let mut whole: Vec<(i64, BKey)> = loose
            .iter()
            .filter(|(k, m)| {
                let p = placed.get(k).copied().unwrap_or([0; 8]);
                (0..8).any(|z| m[z] & !p[z] != 0)
            })
            .map(|(k, _)| {
                let c = unbkey(*k).as_i64vec3() * 8 + 4;
                let d = anchors
                    .iter()
                    .map(|a| (c - (a.as_i64vec3() * 64 + 32)).length_squared())
                    .min()
                    .unwrap_or(0);
                (d, *k)
            })
            .collect();
        whole.sort_unstable();
        whole.truncate(n);
        let mut found = Vec::new();
        search(&loose, &placed, &anchors, n, &mut found);
        front(&mut found, n);
        assert_eq!(found, whole, "round {round}: {anchors:?}, front {n}");
    }
}
