//! The parts of a tick's prepare phase (`tick.rs`): the change journal
//! turned into per-brick touches, touches kept in frozen records, and the
//! work list.

use glam::IVec3;
use lithium_core::journal::{BrickChange, ChangeSource};
use lithium_core::{SimRecord, World};
use rayon::prelude::*;

use crate::exec::{AWAKE, PROBE, Placed, Work};
use crate::mask::{self, Mask};
use crate::state::{ActiveChunk, BrickKey, Key, SimState, brick_key, brick_of};
use crate::tick::Scratch;

/// One brick the journal touched: what to wake and mark.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Touch {
    pub(crate) key: BrickKey,
    /// Voxels to mark disturbed (changed voxels and their 26 neighbours).
    pub(crate) disturbed: Mask,
    /// Voxels with a changed face neighbour.
    pub(crate) neighbour: Mask,
    /// The brick's own voxels changed (its tickable classes are stale).
    pub(crate) changed: bool,
}

/// Global brick `gb` as one integer ordered like [`brick_key`]: chunk
/// (z, y, x), then the brick index in the chunk.
#[inline]
pub(crate) fn packed_brick(gb: IVec3) -> u128 {
    let c = gb >> 3i32;
    let u = |v: i32| (v as u32 ^ 0x8000_0000) as u128;
    let l = gb & 7;
    (u(c.z) << 73) | (u(c.y) << 41) | (u(c.x) << 9) | (l.x + l.y * 8 + l.z * 64) as u128
}

/// The 26 neighbour offsets, in z, y, x order.
fn neighbours() -> impl Iterator<Item = IVec3> {
    (-1..=1).flat_map(|z| {
        (-1..=1).flat_map(move |y| {
            (-1..=1)
                .map(move |x| IVec3::new(x, y, z))
                .filter(|d| *d != IVec3::ZERO)
        })
    })
}

/// Which faces of the 8^3 grid a mask touches: bits -x, +x, -y, +y, -z,
/// +z (a change spills into a neighbour brick only across a touched face).
fn faces(m: &Mask) -> u8 {
    const COL0: u64 = 0x0101_0101_0101_0101;
    const COL7: u64 = 0x8080_8080_8080_8080;
    let or = m.iter().fold(0u64, |a, &w| a | w);
    ((or & COL0 != 0) as u8)
        | ((or & COL7 != 0) as u8) << 1
        | ((or & 0xFF != 0) as u8) << 2
        | ((or >> 56 != 0) as u8) << 3
        | ((m[0] != 0) as u8) << 4
        | ((m[7] != 0) as u8) << 5
}

/// Whether a mask touching `faces` spills into the neighbour at `d`.
fn spills(faces: u8, d: IVec3) -> bool {
    let axis = |c: i32, lo: u8, hi: u8| match c {
        -1 => faces & lo != 0,
        1 => faces & hi != 0,
        _ => true,
    };
    axis(d.x, 1, 2) && axis(d.y, 4, 8) && axis(d.z, 16, 32)
}

/// Turn `journal` into per-brick touches (sorted by brick and merged)
/// and the command writes on-place rules see.
pub(crate) fn collect_touches(sc: &mut Scratch, journal: &[BrickChange], place_rules: bool) {
    sc.raw.clear();
    sc.placed.clear();
    sc.raw_index.reset(journal);
    // The written bricks' own touches first, then what spills into their
    // neighbours: a spill into a touch already disturbed and marked
    // everywhere changes nothing and is skipped before it is computed
    // (inside the dig's box every neighbour is such a brick). The order of
    // `raw` is not kept: its keys are unique and sorted below.
    for (seq, e) in journal.iter().enumerate() {
        let gb = e.brick;
        let full = e.changed == mask::FULL;
        // A water body's level redraw wakes, but disturbs nothing.
        let level = e.source == ChangeSource::WaterLevel;
        merge_touch(
            &mut sc.raw,
            &mut sc.raw_index,
            gb,
            Touch {
                key: brick_key(gb),
                disturbed: if level {
                    mask::EMPTY
                } else if full {
                    mask::FULL
                } else {
                    mask::dilate(&e.changed)
                },
                neighbour: if full {
                    mask::FULL
                } else {
                    mask::dilate6(&e.changed)
                },
                changed: true,
            },
        );
        if place_rules && e.source == ChangeSource::Command {
            sc.placed.push(Placed {
                key: brick_key(e.brick),
                // After the writes a thawed chunk held (`take_held`).
                seq: seq as u32 + 1,
                changed: e.changed,
                step: e.step,
            });
        }
    }
    for e in journal {
        let gb = e.brick;
        let f = faces(&e.changed);
        for d in neighbours() {
            if !spills(f, d) {
                continue;
            }
            let nb = gb + d;
            let slot = *sc.raw_index.slot(nb, brick_key(nb));
            if slot != u32::MAX {
                let t = &sc.raw[slot as usize];
                if t.disturbed == mask::FULL && t.neighbour == mask::FULL {
                    continue;
                }
            }
            let spill = mask::dilate_spill(&e.changed, d);
            if mask::any(&spill) {
                merge_touch(
                    &mut sc.raw,
                    &mut sc.raw_index,
                    nb,
                    Touch {
                        key: brick_key(nb),
                        disturbed: if e.source == ChangeSource::WaterLevel {
                            mask::EMPTY
                        } else {
                            spill
                        },
                        neighbour: mask::dilate6_spill(&e.changed, d),
                        changed: false,
                    },
                );
            }
        }
    }
    // One touch per brick (merged as they came: the masks are unions),
    // then sorted by key through small (key, index) pairs.
    sc.order.clear();
    sc.order
        .extend(sc.raw.iter().enumerate().map(|(i, t)| (t.key, i as u32)));
    sc.order.sort_unstable();
    sc.touches.clear();
    sc.touches
        .extend(sc.order.iter().map(|&(_, i)| sc.raw[i as usize]));
    sc.placed.sort_unstable_by_key(|p| (p.key, p.seq));
}

/// Where each brick's touch sits in the tick's raw touches (lookups only:
/// the order of `raw` is that of the journal, never of the index). A
/// journal whose bricks fill their box (an edit's, a body's write-back)
/// indexes a dense grid over the box padded by one brick; a scattered one a
/// hash map (the dig's 9, 000 bricks made 240, 000 hash lookups).
#[derive(Default)]
pub(crate) struct TouchIndex {
    map: crate::keymap::KeyMap<BrickKey, u32>,
    grid: Vec<u32>,
    lo: IVec3,
    size: IVec3,
}

/// Most cells of the dense grid per journal entry.
const GRID_PER_ENTRY: i64 = 64;
/// Most cells of the dense grid (16 MB).
const GRID_MAX: i64 = 1 << 22;

impl TouchIndex {
    /// Empty the index for `journal`'s bricks.
    fn reset(&mut self, journal: &[lithium_core::journal::BrickChange]) {
        self.map.clear();
        self.grid.clear();
        self.size = IVec3::ZERO;
        let Some(first) = journal.first() else {
            return;
        };
        let (mut lo, mut hi) = (first.brick, first.brick);
        for e in journal {
            lo = lo.min(e.brick);
            hi = hi.max(e.brick);
        }
        let (lo, hi) = (lo - IVec3::ONE, hi + IVec3::ONE);
        let size = (hi - lo + IVec3::ONE).as_i64vec3();
        let cells = size.x * size.y * size.z;
        if cells <= GRID_MAX.min(journal.len() as i64 * GRID_PER_ENTRY) {
            self.grid.resize(cells as usize, u32::MAX);
            self.lo = lo;
            self.size = size.as_ivec3();
        }
    }

    /// The slot of brick `gb` (`u32::MAX` while it has no touch).
    #[inline]
    fn slot(&mut self, gb: IVec3, key: BrickKey) -> &mut u32 {
        if self.size == IVec3::ZERO {
            return self.map.entry(key).or_insert(u32::MAX);
        }
        let l = gb - self.lo;
        &mut self.grid[(l.x + self.size.x * (l.y + self.size.y * l.z)) as usize]
    }
}

/// Add touch `t` of brick `gb` to the tick's raw touches, merged into the
/// brick's touch when it has one.
fn merge_touch(raw: &mut Vec<Touch>, index: &mut TouchIndex, gb: IVec3, t: Touch) {
    let slot = index.slot(gb, t.key);
    if *slot == u32::MAX {
        *slot = raw.len() as u32;
        raw.push(t);
    } else {
        let kept = &mut raw[*slot as usize];
        kept.disturbed = mask::or(&kept.disturbed, &t.disturbed);
        kept.neighbour = mask::or(&kept.neighbour, &t.neighbour);
        kept.changed |= t.changed;
    }
}

/// Keep the touches of chunk `c`, which cannot simulate now, in its frozen
/// record: its bricks wake and their voxels stay disturbed when it thaws,
/// and the voxels commands wrote (`placed`, the chunk's) meet their
/// on-place rules then.
pub(crate) fn record_touches(
    world: &mut World,
    c: IVec3,
    t: u64,
    touches: &[Touch],
    placed: &[Placed],
) {
    let mut rec = world.edited.take_sim_record(c).unwrap_or(SimRecord {
        tick: t,
        ..Default::default()
    });
    for p in placed {
        match rec.placed.binary_search_by_key(&p.key.1, |d| d.0) {
            Ok(i) => rec.placed[i].1 = mask::or(&rec.placed[i].1, &p.changed),
            Err(i) => rec.placed.insert(i, (p.key.1, p.changed)),
        }
    }
    for tch in touches {
        mask::set(&mut rec.awake, tch.key.1 as usize);
        match rec.disturbed.binary_search_by_key(&tch.key.1, |d| d.0) {
            Ok(i) => rec.disturbed[i].1 = mask::or(&rec.disturbed[i].1, &tch.disturbed),
            Err(i) => rec.disturbed.insert(i, (tch.key.1, tch.disturbed)),
        }
    }
    world.edited.put_sim_record(c, rec);
}

/// Move the command writes the chunks thawed since the last prepare held
/// into this tick's `sc.placed`, as written at the tick's first step (a
/// frozen chunk's time stands still), before the journal's.
pub(crate) fn take_held(st: &mut SimState, sc: &mut Scratch, step: u64) {
    if st.held.is_empty() {
        return;
    }
    st.held.sort_unstable();
    st.held.dedup();
    for k in st.held.drain(..) {
        let Some(a) = st.active.get_mut(&k) else {
            continue;
        };
        for (b, changed) in a.placed.drain(..) {
            sc.placed.push(Placed {
                key: (k, b),
                seq: 0,
                changed,
                step,
            });
        }
    }
    sc.placed.sort_unstable_by_key(|p| (p.key, p.seq));
}

/// The work list: per active chunk in key order, the union of its awake
/// bricks and the bricks with due entries, in brick order, with their
/// entries, command writes and neighbour-change masks attached.
pub(crate) fn build_work(st: &SimState, sc: &mut Scratch) {
    sc.work.clear();
    let sleep_after = st.config.sleep_after;
    let never_sleep = st.config.never_sleep;
    let (due, touches, placed) = (&sc.due, &sc.touches, &sc.placed);
    // One chunk's work in brick order, its cursors found by search (the
    // lists are in key order): the chunks on the pool when there are
    // many, joined in key order.
    let chunk_work = |(k, a): (&Key, &ActiveChunk)| -> Vec<Work> {
        let mut out = Vec::new();
        let mut di = due.partition_point(|e| brick_key(e.voxel >> 3).0 < *k);
        let mut ti = touches.partition_point(|x| x.key.0 < *k);
        let mut pi = placed.partition_point(|x| x.key.0 < *k);
        let mut awake = mask::iter(&a.awake).peekable();
        let mut disturbed = a.disturbed.iter().peekable();
        loop {
            let next_awake = awake.peek().map(|&i| i as u16);
            let next_due = due
                .get(di)
                .map(|e| brick_key(e.voxel >> 3))
                .filter(|bk| bk.0 == *k)
                .map(|bk| bk.1);
            let bi = match (next_awake, next_due) {
                (None, None) => break,
                (Some(x), None) | (None, Some(x)) => x,
                (Some(x), Some(y)) => x.min(y),
            };
            let is_awake = next_awake == Some(bi);
            if is_awake {
                awake.next();
            }
            let bk: BrickKey = (*k, bi);
            let d0 = di;
            while di < due.len() && brick_key(due[di].voxel >> 3) == bk {
                di += 1;
            }
            while ti < touches.len() && touches[ti].key < bk {
                ti += 1;
            }
            let neighbour = match touches.get(ti) {
                Some(x) if x.key == bk => x.neighbour,
                _ => mask::EMPTY,
            };
            while pi < placed.len() && placed[pi].key < bk {
                pi += 1;
            }
            let p0 = pi;
            while pi < placed.len() && placed[pi].key == bk {
                pi += 1;
            }
            while disturbed.next_if(|(d, _)| **d < bi).is_some() {}
            let dist = match disturbed.peek() {
                Some((d, m)) if **d == bi => **m,
                _ => mask::EMPTY,
            };
            let b = bi as usize;
            let mut flags = 0;
            if is_awake {
                flags |= AWAKE;
                if !never_sleep && a.quiet[b] >= sleep_after {
                    flags |= PROBE;
                }
            }
            out.push(Work {
                brick: brick_of(&bk),
                key: bk,
                flags,
                tickable: a.tickable[b],
                disturbed: dist,
                neighbour_changed: neighbour,
                due: (d0 as u32, di as u32),
                placed: (p0 as u32, pi as u32),
            });
        }
        out
    };
    if st.active.len() >= POOL_CHUNKS {
        sc.work
            .par_extend(st.active.par_iter().flat_map_iter(chunk_work));
    } else {
        sc.work.extend(st.active.iter().flat_map(chunk_work));
    }
}

/// Fewest active chunks whose work is built on the pool.
const POOL_CHUNKS: usize = 32;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use lithium_core::journal::BrickChange;

    use super::*;

    /// The touches of `journal` the plain way: every entry's own touch and
    /// every spill, merged in a map.
    fn reference(journal: &[BrickChange]) -> Vec<(BrickKey, Mask, Mask, bool)> {
        let mut m: BTreeMap<BrickKey, (Mask, Mask, bool)> = BTreeMap::new();
        let mut add = |gb: IVec3, d: Mask, n: Mask, c: bool| {
            let t = m
                .entry(brick_key(gb))
                .or_insert((mask::EMPTY, mask::EMPTY, false));
            t.0 = mask::or(&t.0, &d);
            t.1 = mask::or(&t.1, &n);
            t.2 |= c;
        };
        for e in journal {
            add(
                e.brick,
                mask::dilate(&e.changed),
                mask::dilate6(&e.changed),
                true,
            );
            for d in neighbours() {
                let spill = mask::dilate_spill(&e.changed, d);
                if mask::any(&spill) {
                    add(
                        e.brick + d,
                        spill,
                        mask::dilate6_spill(&e.changed, d),
                        false,
                    );
                }
            }
        }
        m.into_iter().map(|(k, (d, n, c))| (k, d, n, c)).collect()
    }

    #[test]
    fn touches_match_every_spill_merged_in_a_map() {
        let mut x = 0x1234_5679u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        let mut sc = Scratch::default();
        for round in 0..60 {
            sc.journal.clear();
            // Dense boxes (the grid), scattered bricks (the map), full,
            // partial and single-voxel masks, repeats.
            let spread = [2, 3, 40, 2000][round % 4];
            let n = 1 + next() % 300;
            for _ in 0..n {
                let mut r = |s: i32| (next() % (2 * s as u32 + 1)) as i32 - s;
                let brick = IVec3::new(r(spread), r(spread.min(4)), r(spread));
                let changed = match next() % 4 {
                    0 => mask::FULL,
                    1 => {
                        let mut m = mask::EMPTY;
                        mask::set(&mut m, (next() % 512) as usize);
                        m
                    }
                    2 => [0x00FF_00FF_00FF_00FF; 8],
                    _ => std::array::from_fn(|_| (next() as u64) << 32 | next() as u64),
                };
                sc.journal.push(BrickChange {
                    brick,
                    changed,
                    water_before: [0; 8],
                    step: 0,
                    source: ChangeSource::Water,
                });
            }
            let journal = std::mem::take(&mut sc.journal);
            collect_touches(&mut sc, &journal, false);
            sc.journal = journal;
            let got: Vec<_> = sc
                .touches
                .iter()
                .map(|t| (t.key, t.disturbed, t.neighbour, t.changed))
                .collect();
            assert_eq!(got, reference(&sc.journal), "round {round}");
        }
    }
}
