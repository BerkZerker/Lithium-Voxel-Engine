//! The heat field's step (heat-math §2-§3): the due cells' new
//! temperatures from the map as it was, and the neighbours they warm
//! enough entering.

use lithium_core::World;
use rayon::prelude::*;

use super::{FACES, HeatCell, HeatField, pack, round_div, unpack};
use crate::state::{SimState, loaded};

/// A stepped cell's (key, new temperature, ambient) and its shares
/// (key, share, ambient) to the neighbours without a cell.
pub(super) type Stepped = ((u64, i32, i32), [Option<(u64, i32, i32)>; 6]);

impl HeatField {
    /// Step the due cells (heat-math §2-§3).
    pub(super) fn step(&mut self, world: &World, state: &SimState, t: u64) {
        let t32 = t as u32;
        let k = self.k;
        let mut due = std::mem::take(&mut self.due);
        due.clear();
        due.extend(
            self.cells
                .iter()
                .filter(|(_, c)| t32.wrapping_sub(c.last) >= k.every)
                .map(|(k, c)| (*k, *c)),
        );
        // Cells are in key order: a chunk's in runs.
        let mut last = None;
        due.retain(|(key, _)| {
            let c = unpack(*key) >> 3;
            match last {
                Some((at, steps)) if at == c => steps,
                _ => {
                    let steps = self.steps(world, state, c);
                    last = Some((c, steps));
                    steps
                }
            }
        });
        if due.len() > k.per_tick {
            self.stats.deferred = (due.len() - k.per_tick) as u32;
            due.truncate(k.per_tick);
        }
        // Jacobi: every new value from the map as it was, so the cells step
        // in parallel (a fire's 2, 048 a tick, six neighbour lookups each);
        // their shares to neighbours without a cell come in the cells' and
        // faces' order.
        let mut stepped = std::mem::take(&mut self.stepped);
        let mut spawns = std::mem::take(&mut self.spawns);
        stepped.clear();
        spawns.clear();
        {
            let field = &*self;
            due.par_iter()
                .map(|&(key, c)| {
                    let b = unpack(key);
                    let a = field.k.ambient;
                    let mut sum = 0i64;
                    let mut shares = [None; 6];
                    for (d, share_to) in FACES.iter().zip(&mut shares) {
                        let n = b + *d;
                        let (u, cell) = field.temperature(n);
                        sum += (u - c.t) as i64;
                        if !cell && c.t > u {
                            let share = round_div(k.kd * (c.t - u) as i64);
                            if share > 0
                                && let Some(nk) = pack(n)
                            {
                                *share_to = Some((nk, share as i32, u));
                            }
                        }
                    }
                    let drive = if c.weight > 0 && c.src != 0 {
                        k.ks * c.weight as i64 * (field.table.drive[c.src as usize] - c.t) as i64
                            / 1000
                    } else {
                        0
                    };
                    let delta = round_div(k.kd * sum + k.ka * (a - c.t) as i64 + drive);
                    ((key, (c.t as i64 + delta) as i32, a), shares)
                })
                .collect_into_vec(&mut stepped);
        }
        spawns.extend(
            stepped
                .iter()
                .flat_map(|(_, s)| s.iter().flatten().copied()),
        );
        // Write in key order.
        for &((key, nt, a), _) in &stepped {
            let Some(weight) = self.cells.update(key, |c| {
                c.t = nt;
                c.last = t32;
                c.weight
            }) else {
                continue;
            };
            self.stats.stepped += 1;
            if weight == 0 && (nt - a).abs() < k.sleep {
                self.cells.remove(key);
                self.stats.slept += 1;
            }
        }
        // Neighbours warmed enough enter, in key order.
        spawns.sort_unstable_by_key(|s| s.0);
        let mut i = 0;
        while i < spawns.len() {
            let key = spawns[i].0;
            let (mut share, a) = (0i32, spawns[i].2);
            while i < spawns.len() && spawns[i].0 == key {
                share += spawns[i].1;
                i += 1;
            }
            if share < k.spawn || self.cells.contains_key(&key) {
                continue;
            }
            let b = unpack(key);
            let c = b >> 3;
            if !loaded(world, c) || !self.steps(world, state, c) {
                continue;
            }
            if self.cells.len() >= k.max {
                self.stats.refused += 1;
                continue;
            }
            let (_, _, wake, _) = self.count(world, b);
            self.cells.insert(
                key,
                HeatCell {
                    t: a + share,
                    last: t32,
                    wake,
                    weight: 0,
                    src: 0,
                    flags: 0,
                },
            );
            self.stats.entered += 1;
        }
        self.due = due;
        self.stepped = stepped;
        self.spawns = spawns;
    }
}
