//! The bit-parallel floods against a voxel-by-voxel search (they fill runs
//! along x whole and take full rows and bricks at once).

use std::collections::{BTreeSet, VecDeque};

use glam::IVec3;

use super::flood::{
    BKey, Cells, Flood3, Layer, bkey, count, fill_x, flood2, flood3, has, insert, unbkey,
};

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

#[test]
fn fill_x_fills_the_runs_its_seeds_touch() {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..20_000 {
        let e = r.next() | r.next();
        let m = r.next() & r.next() & r.next() & e;
        let mut want = 0u64;
        for row in 0..8 {
            for x in 0..8 {
                let b = row * 8 + x;
                if (m >> b) & 1 == 0 {
                    continue;
                }
                // Walk the run both ways from the seed.
                for dir in [-1i32, 1] {
                    let mut xx = x as i32;
                    while (0..8).contains(&xx) && (e >> (row * 8 + xx as u64)) & 1 != 0 {
                        want |= 1 << (row * 8 + xx as u64);
                        xx += dir;
                    }
                }
            }
        }
        assert_eq!(fill_x(m, e), want, "e {e:#x} m {m:#x}");
    }
}

/// The voxels of a box of 3 x 2 x 3 bricks that are eligible, at
/// `density` out of 8 (full bricks among them).
fn world(r: &mut Rng, density: u64) -> Cells {
    let mut e = Cells::new();
    for z in -1..2 {
        for y in 0..2 {
            for x in -1..2 {
                let mut m = [0u64; 8];
                let full = r.next().is_multiple_of(4);
                for w in m.iter_mut() {
                    *w = if full {
                        u64::MAX
                    } else {
                        let mut v = 0;
                        for _ in 0..density {
                            v |= r.next() & r.next();
                        }
                        v
                    };
                }
                e.insert(bkey(IVec3::new(x, y, z)), m);
            }
        }
    }
    e
}

fn naive3(e: &Cells, seed: IVec3) -> BTreeSet<(i32, i32, i32)> {
    let mut out = BTreeSet::new();
    let mut q = VecDeque::from([seed]);
    while let Some(v) = q.pop_front() {
        if !has(e, v) || !out.insert((v.z, v.y, v.x)) {
            continue;
        }
        for d in [
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Y,
            IVec3::NEG_Y,
            IVec3::Z,
            IVec3::NEG_Z,
        ] {
            q.push_back(v + d);
        }
    }
    out
}

fn voxels(c: &Cells) -> BTreeSet<(i32, i32, i32)> {
    let mut out = BTreeSet::new();
    for (k, m) in c {
        let base = unbkey(*k) * 8;
        for (z, &w) in m.iter().enumerate() {
            for i in 0..64 {
                if (w >> i) & 1 != 0 {
                    let v = base + IVec3::new(i & 7, i >> 3, z as i32);
                    out.insert((v.z, v.y, v.x));
                }
            }
        }
    }
    out
}

#[test]
fn flood3_finds_what_a_voxel_search_finds() {
    let mut r = Rng(0x1234_5678_9ABC_DEF1);
    for round in 0..300 {
        let e = world(&mut r, 1 + round % 4);
        let seed = IVec3::new(
            (r.next() % 24) as i32 - 8,
            (r.next() % 16) as i32,
            (r.next() % 24) as i32 - 8,
        );
        let mut s = Cells::new();
        insert(&mut s, seed);
        let (got, over) = flood3(&s, u64::MAX, &mut |gb| {
            e.get(&bkey(gb)).copied().unwrap_or([0; 8])
        });
        assert!(!over);
        assert_eq!(voxels(&got), naive3(&e, seed), "round {round}");
        assert!(got.values().all(|m| *m != [0; 8]));
    }
}

/// A flood stopped every few bricks and gone on finds what one run finds (a
/// sea's first sight over ticks), at the cap too.
#[test]
fn a_flood_carried_over_calls_finds_what_one_run_finds() {
    let mut r = Rng(0x0BAD_5EED_1234_5678);
    for round in 0..300 {
        let e = world(&mut r, 1 + round % 4);
        let seed = IVec3::new(
            (r.next() % 24) as i32 - 8,
            (r.next() % 16) as i32,
            (r.next() % 24) as i32 - 8,
        );
        let mut s = Cells::new();
        insert(&mut s, seed);
        let max = if round % 3 == 0 {
            r.next() % 2000
        } else {
            u64::MAX
        };
        let mut read = |gb: IVec3| e.get(&bkey(gb)).copied().unwrap_or([0; 8]);
        let want = flood3(&s, max, &mut read);
        let mut f = Flood3::new(&s);
        let step = 1 + r.next() % 4;
        let mut calls = 0;
        let got = loop {
            calls += 1;
            if let Some(done) = f.run(max, step, &mut read) {
                break done;
            }
            assert!(
                f.bricks() <= calls * step,
                "round {round}: read past its limit"
            );
        };
        assert_eq!(got, want, "round {round}");
    }
}

/// A flood that hands on what it reached at each stop (joined to a sea as
/// it goes) finds, in its parts, what one run finds, each voxel once.
#[test]
fn a_flood_told_at_each_stop_finds_what_one_run_finds_once() {
    let mut r = Rng(0x7011_D0FF_5EA0_0892);
    for round in 0..300 {
        let e = world(&mut r, 1 + round % 4);
        let seed = IVec3::new(
            (r.next() % 24) as i32 - 8,
            (r.next() % 16) as i32,
            (r.next() % 24) as i32 - 8,
        );
        let mut s = Cells::new();
        insert(&mut s, seed);
        let mut read = |gb: IVec3| e.get(&bkey(gb)).copied().unwrap_or([0; 8]);
        let (want, _) = flood3(&s, u64::MAX, &mut read);
        let mut f = Flood3::new(&s);
        let step = 1 + r.next() % 4;
        let mut all = Cells::new();
        let mut n = 0;
        let last = loop {
            if let Some((done, _)) = f.run(u64::MAX, step, &mut read) {
                break done;
            }
            let part = f.reached();
            n += count(&part);
            super::cells::union(&mut all, &part);
            f.told();
        };
        n += count(&last);
        super::cells::union(&mut all, &last);
        assert_eq!(all, want, "round {round}");
        assert_eq!(n, count(&want), "round {round}: each voxel once");
    }
}

/// Water a write removed from a flood carried over calls (a dig edits it
/// instead of starting it again) is left out of what it finds, which holds
/// all the seed's water after the write and nothing the seed's water before
/// it did not hold.
#[test]
fn a_flood_edited_between_calls_finds_the_water_left() {
    let mut r = Rng(0x5EED_0920_ABCD_EF01);
    let mut edited = 0;
    for round in 0..300 {
        let before = world(&mut r, 1 + round % 4);
        let seed = IVec3::new(
            (r.next() % 24) as i32 - 8,
            (r.next() % 16) as i32,
            (r.next() % 24) as i32 - 8,
        );
        let mut s = Cells::new();
        insert(&mut s, seed);
        let mut after = before.clone();
        let mut gone: Vec<(BKey, [u64; 8])> = Vec::new();
        for (k, m) in after.iter_mut() {
            if r.next().is_multiple_of(3) {
                let cut: [u64; 8] = std::array::from_fn(|z| m[z] & r.next() & r.next());
                for z in 0..8 {
                    m[z] &= !cut[z];
                }
                gone.push((*k, cut));
            }
        }
        let mut f = Flood3::new(&s);
        let calls = 1 + r.next() % 3;
        let mut got = None;
        for _ in 0..calls {
            got = f.run(u64::MAX, 1 + r.next() % 3, &mut |gb| {
                before.get(&bkey(gb)).copied().unwrap_or([0; 8])
            });
            if got.is_some() {
                break;
            }
        }
        if got.is_some() {
            continue;
        }
        edited += 1;
        for (k, cut) in &gone {
            f.remove(*k, cut);
        }
        let (got, _) = f
            .run(u64::MAX, u64::MAX, &mut |gb| {
                after.get(&bkey(gb)).copied().unwrap_or([0; 8])
            })
            .expect("no read limit");
        let (all, _) = flood3(&s, u64::MAX, &mut |gb| {
            before.get(&bkey(gb)).copied().unwrap_or([0; 8])
        });
        let (left, _) = flood3(&s, u64::MAX, &mut |gb| {
            after.get(&bkey(gb)).copied().unwrap_or([0; 8])
        });
        assert!(
            got.values().all(|m| *m != [0; 8]),
            "round {round}: no empty bricks"
        );
        assert!(
            super::flood::minus(&got, &all).is_empty(),
            "round {round}: only the seed's water before"
        );
        assert!(
            super::cells::both(&got, &{
                let mut g = Cells::new();
                for (k, c) in &gone {
                    g.insert(*k, *c);
                }
                g
            })
            .is_empty(),
            "round {round}: none of the water removed"
        );
        assert!(
            super::flood::minus(&left, &got).is_empty(),
            "round {round}: all the seed's water after"
        );
    }
    assert!(edited >= 100, "{edited} floods edited");
}

#[test]
fn flood2_finds_what_a_voxel_search_finds() {
    let mut r = Rng(0x0F0F_1E1E_2D2D_3C3C);
    for round in 0..500 {
        let mut e = Layer::new();
        for bz in -1..2 {
            for bx in -1..2 {
                let m = if r.next().is_multiple_of(4) {
                    u64::MAX
                } else {
                    r.next() | (r.next() & r.next())
                };
                e.insert((bz, bx), m);
            }
        }
        let (x, z) = ((r.next() % 24) as i32 - 8, (r.next() % 24) as i32 - 8);
        let mut s = Layer::new();
        s.insert((z >> 3, x >> 3), 1u64 << ((x & 7) + 8 * (z & 7)));
        let (got, _) = flood2(&s, u64::MAX, &mut |c| e.get(&c).copied().unwrap_or(0));
        let at = |x: i32, z: i32| {
            e.get(&(z >> 3, x >> 3))
                .is_some_and(|m| (m >> ((x & 7) + 8 * (z & 7))) & 1 != 0)
        };
        let mut want = BTreeSet::new();
        let mut q = VecDeque::from([(x, z)]);
        while let Some((x, z)) = q.pop_front() {
            if !at(x, z) || !want.insert((z, x)) {
                continue;
            }
            q.extend([(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)]);
        }
        let mut have = BTreeSet::new();
        for (&(bz, bx), &m) in &got {
            assert_ne!(m, 0);
            for i in 0..64 {
                if (m >> i) & 1 != 0 {
                    have.insert((bz * 8 + (i >> 3), bx * 8 + (i & 7)));
                }
            }
        }
        assert_eq!(have, want, "round {round}");
    }
}

#[test]
fn halo_is_the_voxels_beside_and_not_in() {
    let mut r = Rng(0x7777_1234_ABCD_0001);
    for round in 0..100 {
        let c = world(&mut r, 1 + round % 3);
        let all = voxels(&c);
        let mut want = BTreeSet::new();
        for &(z, y, x) in &all {
            for (dx, dy, dz) in [
                (1, 0, 0),
                (-1, 0, 0),
                (0, 1, 0),
                (0, -1, 0),
                (0, 0, 1),
                (0, 0, -1),
            ] {
                let n = (z + dz, y + dy, x + dx);
                if !all.contains(&n) {
                    want.insert(n);
                }
            }
        }
        let h = super::flood::halo(&c);
        assert!(h.values().all(|m| *m != [0; 8]));
        assert_eq!(voxels(&h), want, "round {round}");
    }
}

/// The halo gathered on the pool is the one-thread halo, and `both` is the
/// same whichever set is the smaller.
#[test]
fn halo_par_is_halo_and_both_is_symmetric() {
    let mut r = Rng(0x0825_4A10_77E3_9B01);
    for round in 0..200 {
        let c = world(&mut r, 1 + round % 3);
        assert_eq!(
            super::flood::halo_par(&c),
            super::flood::halo_seq(&c),
            "round {round}"
        );
        let d = world(&mut r, 1 + round % 2);
        assert_eq!(
            super::cells::both(&c, &d),
            super::cells::both(&d, &c),
            "round {round}"
        );
    }
}

/// `union_owned` (the smaller set merged into the larger) is `union`.
#[test]
fn union_owned_is_union() {
    let mut r = Rng(0x51_7CC1_B727_220A);
    let cells = |n: usize, r: &mut Rng| -> Cells {
        let mut c = Cells::new();
        for _ in 0..n {
            let k = (
                (r.next() % 6) as i32,
                (r.next() % 6) as i32,
                (r.next() % 6) as i32,
            );
            let m: [u64; 8] = std::array::from_fn(|_| r.next() & r.next());
            if m != [0; 8] {
                c.insert(k, m);
            }
        }
        c
    };
    for round in 0..400 {
        let a = cells(1 + round % 150, &mut r);
        let b = cells(round % 120, &mut r);
        let mut u = a.clone();
        super::cells::union(&mut u, &b);
        let mut v = a.clone();
        super::cells::union_owned(&mut v, b.clone());
        assert_eq!(v, u, "union_owned, round {round}");
        let mut w = b.clone();
        super::cells::union_owned(&mut w, a.clone());
        assert_eq!(w, u, "union_owned the other way, round {round}");
    }
}
