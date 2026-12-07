//! Lower-bound steps of a [`LevelDistances`] field. A window step or a
//! slot update that only empties cells keeps a field whose every distance
//! is at most the exact one, so each jump cube it gives is still empty,
//! only smaller; the dilations that make it exact run later
//! ([`LevelDistances::refine`]), so one frame does not pay for them on
//! every level that changed.

use glam::UVec3;

use super::{LevelDistances, Scratch, field_from_rows, level_occupancy_rows};
use crate::level::Level;

impl LevelDistances {
    /// Whether `dist` is the exact field; otherwise a lower bound of it.
    pub fn is_exact(&self) -> bool {
        self.exact
    }

    /// Make the field exact (the dilations over the current occupancy);
    /// returns whether it was not.
    pub fn refine(&mut self, scratch: &mut Scratch) -> bool {
        if self.exact {
            return false;
        }
        self.build(scratch);
        true
    }

    /// Bring the field to `level`'s window after it moved (same size), as
    /// a lower bound: a cell both windows trace keeps its old distance,
    /// cut to its distance from the occupied cells of the band the old
    /// window did not trace, and every other cell gets 0. The occupied
    /// cells both windows trace were occupied before too, so no exact
    /// distance is below that. Falls back to the exact
    /// [`LevelDistances::update`] when the size changed or such a cell
    /// became occupied.
    pub fn shift(&mut self, level: &Level, scratch: &mut Scratch) {
        if self.dims != level.dims || self.dist.is_empty() || self.margin != level.trace_margin {
            self.update(level, scratch);
            return;
        }
        let s = (level.origin - self.origin).to_array();
        let n = level.dims.as_ivec3().to_array();
        let margin = [level.trace_margin as i32, 0, level.trace_margin as i32];
        let traced = |a: usize, v: i32| (margin[a]..n[a] - margin[a]).contains(&v);
        let (dx, dy) = (n[0] as usize, n[1] as usize);
        level_occupancy_rows(level, &mut scratch.rows);
        // Per axis, the band is the slab of cells traced now but not
        // before; a coordinate's gap is its distance from it, 0 where the
        // cell is not traced by both windows.
        for a in 0..3 {
            let gaps = &mut scratch.gaps[a];
            gaps.clear();
            gaps.extend((0..n[a]).map(|v| {
                let g = match s[a] {
                    _ if !(traced(a, v) && traced(a, v + s[a])) => 0,
                    0 => i32::MAX,
                    1.. => n[a] - margin[a] - s[a] - v,
                    _ => v - margin[a] + s[a] + 1,
                };
                g.min(i32::from(u8::MAX)) as u8
            }));
        }
        let held_x = scratch.gaps[0]
            .iter()
            .enumerate()
            .fold(0u128, |a, (x, &g)| a | (u128::from(g > 0) << x));
        let (x0, x1) = if held_x == 0 {
            (0, 0)
        } else {
            (
                held_x.trailing_zeros() as usize,
                128 - held_x.leading_zeros() as usize,
            )
        };
        // A band cell is at least its gap away along the axis and its
        // distance across it: the 2D field of the band's occupancy
        // projected along the axis.
        let mut band = std::mem::take(&mut scratch.band);
        for a in (0..3).filter(|&a| s[a] != 0) {
            let in_band = |v: i32| traced(a, v) && !traced(a, v + s[a]);
            let rows = &scratch.rows;
            band.clear();
            let plane = match a {
                0 => {
                    let mask = (0..n[0])
                        .filter(|&x| in_band(x))
                        .fold(0u128, |m, x| m | 1 << x);
                    band.extend(rows.chunks(dy).map(|z| {
                        z.iter()
                            .enumerate()
                            .fold(0u128, |b, (y, &r)| b | (u128::from(r & mask != 0) << y))
                    }));
                    [n[1], n[2]]
                }
                1 => {
                    band.extend(rows.chunks(dy).map(|z| {
                        (0..n[1])
                            .filter(|&y| in_band(y))
                            .fold(0, |b, y| b | z[y as usize])
                    }));
                    [n[0], n[2]]
                }
                _ => {
                    band.extend((0..dy).map(|y| {
                        (0..n[2])
                            .filter(|&z| in_band(z))
                            .fold(0, |b, z| b | rows[y + z as usize * dy])
                    }));
                    [n[0], n[1]]
                }
            };
            let dims = UVec3::new(plane[0] as u32, plane[1] as u32, 1);
            let mut out = std::mem::take(&mut scratch.band_dist[a]);
            field_from_rows(dims, &band, scratch, &mut out);
            scratch.band_dist[a] = out;
        }
        scratch.band = band;
        let full: u128 = if dx == 128 { !0 } else { (1u128 << dx) - 1 };
        let mut out = std::mem::take(&mut scratch.dist);
        out.clear();
        out.resize(self.dist.len(), 0);
        let [gx, gy, gz] = &scratch.gaps;
        let [bx, by, bz] = &scratch.band_dist;
        let mut added = false;
        'rows: for z in 0..n[2] as usize {
            for y in 0..dy {
                if gz[z] == 0 || gy[y] == 0 || held_x == 0 {
                    continue;
                }
                let oy = (y as i32 + s[1]) as usize;
                let oz = (z as i32 + s[2]) as usize;
                let (i, oi) = (y + z * dy, oy + oz * dy);
                let old = if s[0] >= 0 {
                    self.rows[oi] >> s[0]
                } else {
                    (self.rows[oi] << -s[0]) & full
                };
                if scratch.rows[i] & held_x & !old != 0 {
                    added = true;
                    break 'rows;
                }
                // The held cells of a row are one run, cut a slice at a
                // time.
                let o0 = (oi * dx) as i32 + s[0];
                let at = |x: usize| (o0 + x as i32) as usize;
                let row = &mut out[i * dx + x0..i * dx + x1];
                row.copy_from_slice(&self.dist[at(x0)..at(x1)]);
                // Each band's cut: the larger of the gap and the distance
                // across, one of them constant along the row.
                let cut = |row: &mut [u8], v: &[u8], c: u8| {
                    for (o, &v) in row.iter_mut().zip(v) {
                        *o = (*o).min(v.max(c));
                    }
                };
                if s[0] != 0 {
                    cut(row, &gx[x0..x1], bx[i]);
                }
                if s[1] != 0 {
                    cut(row, &by[z * dx + x0..z * dx + x1], gy[y]);
                }
                if s[2] != 0 {
                    cut(row, &bz[y * dx + x0..y * dx + x1], gz[z]);
                }
            }
        }
        self.origin = level.origin;
        std::mem::swap(&mut self.rows, &mut scratch.rows);
        if added {
            scratch.dist = out;
            self.build(scratch);
        } else {
            std::mem::swap(&mut self.dist, &mut out);
            scratch.dist = out;
            self.exact = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::{IVec3, UVec3};

    use super::super::{LevelDistances, Scratch};
    use crate::level::Level;
    use crate::refs::ChunkRef;
    use crate::testutil::Rng;

    /// Every distance of `f` at most the exact field's, and exact after
    /// `refine`.
    fn check(f: &mut LevelDistances, l: &Level, scratch: &mut Scratch, what: &str) {
        let mut exact = LevelDistances::default();
        exact.rebuild(l);
        assert_eq!(f.origin, exact.origin, "{what}");
        assert_eq!(f.rows, exact.rows, "{what}");
        for (i, (a, b)) in f.dist.iter().zip(&exact.dist).enumerate() {
            assert!(a <= b, "{what}: cell {i} has {a}, exact {b}");
        }
        f.refine(scratch);
        assert_eq!(*f, exact, "{what}");
    }

    fn random_table(l: &mut Level, rng: &mut Rng, occupied: u32) {
        for r in l.table.iter_mut() {
            *r = if rng.below(occupied) == 0 {
                ChunkRef::UNLOADED
            } else {
                ChunkRef::EMPTY
            };
        }
    }

    #[test]
    fn shifted_fields_bound_the_exact_ones() {
        let mut rng = Rng(0x5B1F7);
        let mut scratch = Scratch::default();
        let mut bounded = 0;
        for case in 0..400 {
            let dims = UVec3::new(3 + rng.below(30), 1 + rng.below(9), 3 + rng.below(12));
            let mut l = Level::new(0, dims, 60.0, IVec3::ZERO);
            l.trace_margin = rng.below(2);
            random_table(&mut l, &mut rng, [3, 40, 400][case % 3]);
            let mut f = LevelDistances::default();
            f.update(&l, &mut scratch);
            for step in 0..6 {
                let mut r = || rng.below(7) as i32 - 3;
                let s = IVec3::new(r(), r(), r());
                // The moved window: slots it did not hold are unloaded, or
                // (to test a kept cell filling) any slot may change.
                let held: Vec<IVec3> = l.window_coords().collect();
                l.origin += s;
                let now: Vec<IVec3> = l.window_coords().collect();
                for c in now {
                    if !held.contains(&c) {
                        let slot = l.slot_of(c);
                        l.table[slot] = ChunkRef::UNLOADED;
                    }
                }
                if rng.below(4) == 0 {
                    let slot = rng.below(l.table.len() as u32) as usize;
                    l.table[slot] = [ChunkRef::EMPTY, ChunkRef::UNLOADED][rng.below(2) as usize];
                }
                f.shift(&l, &mut scratch);
                bounded += !f.is_exact() as u32;
                let what = format!("case {case} step {step} dims {dims} shift {s}");
                if rng.below(2) == 0 {
                    check(&mut f, &l, &mut scratch, &what);
                } else {
                    // A bound shifted again stays a bound.
                    let mut exact = LevelDistances::default();
                    exact.rebuild(&l);
                    assert!(
                        f.dist.iter().zip(&exact.dist).all(|(a, b)| a <= b),
                        "{what}"
                    );
                }
            }
        }
        assert!(bounded > 1000, "few bounded shifts: {bounded}");
    }

    #[test]
    fn emptied_slots_keep_a_bound() {
        let mut rng = Rng(0xE3B7);
        let mut scratch = Scratch::default();
        for case in 0..100 {
            let dims = UVec3::new(1 + rng.below(33), 1 + rng.below(9), 1 + rng.below(12));
            let mut l = Level::new(0, dims, 60.0, IVec3::new(-7, 3, 11));
            random_table(&mut l, &mut rng, 2);
            let mut f = LevelDistances::default();
            f.update(&l, &mut scratch);
            for step in 0..6 {
                let mut dirty = vec![0u64; l.table.len().div_ceil(64)];
                for _ in 0..1 + rng.below(6) {
                    let slot = rng.below(l.table.len() as u32) as usize;
                    l.table[slot] = ChunkRef::EMPTY;
                    dirty[slot / 64] |= 1 << (slot % 64);
                }
                let before = f.dist.clone();
                assert!(!f.update_slots(&l, &dirty, &mut scratch));
                assert_eq!(f.dist, before);
                let what = format!("case {case} step {step} dims {dims}");
                if step % 2 == 1 {
                    check(&mut f, &l, &mut scratch, &what);
                }
            }
        }
    }
}
