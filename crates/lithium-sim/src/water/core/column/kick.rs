//! Impulses on the columns (water-math §25; see `fall/impulse.rs`): the
//! struck spans give water to the ring of spans around them and the faces
//! there take an outward flux, on the solver's arrays before the tick's
//! steps.

use glam::IVec3;

use super::Columns;
use super::fall::node_at;
use super::geom::{self, CELL};
use super::layout::Kind;
use crate::water::core::fall::impulse::{Impulse, Splash};

const Q: i128 = 1 << 16;

impl Columns {
    /// Apply impulse `i` (see the module docs): the spans holding the
    /// impact's layer in the cells within its radius give `i.fill` (at
    /// most what they hold, in proportion to it) to those in the ring out
    /// to twice the radius (in equal parts), and every face of the ring
    /// takes the outward speed over its wet area (`sps` water steps a
    /// second).
    pub(super) fn kick(&mut self, i: &Impulse, sps: u32) {
        let r = i.radius.max(1);
        let reach = 2 * r + CELL;
        let (mut inner, mut ring) = (Vec::new(), Vec::new());
        let step = CELL as usize;
        let lo = |c: i32| (c - reach).div_euclid(CELL) * CELL;
        for cz in (lo(i.at.z)..=i.at.z + reach).step_by(step) {
            for cx in (lo(i.at.x)..=i.at.x + reach).step_by(step) {
                let mid = IVec3::new(cx + CELL / 2, i.at.y, cz + CELL / 2);
                let d2 = (mid.x - i.at.x).pow(2) + (mid.z - i.at.z).pow(2);
                if d2 > 4 * r * r {
                    continue;
                }
                // The span holding the impact's layer there, or the one
                // its water stands in under it.
                let node =
                    (0..CELL).find_map(|dy| node_at(&self.tiles, &self.flat, mid - IVec3::Y * dy));
                let Some(node) = node else {
                    continue;
                };
                if d2 <= r * r {
                    inner.push(node);
                } else {
                    ring.push(node);
                }
            }
        }
        inner.sort_unstable();
        inner.dedup();
        ring.sort_unstable();
        ring.dedup();
        ring.retain(|n| inner.binary_search(n).is_err());
        let w = &mut self.work;
        let have: i64 = inner.iter().map(|&n| w.vol[n].max(0)).sum();
        let take = i.fill.min(have);
        if take <= 0 || ring.is_empty() {
            return;
        }
        // Out of the middle, in proportion to what each span holds.
        let mut given = 0;
        for &n in &inner {
            let g = (take as i128 * w.vol[n].max(0) as i128 / have as i128) as i64;
            w.vol[n] -= g;
            given += g;
        }
        for &n in &inner {
            if given == take {
                break;
            }
            let g = (take - given).min(w.vol[n].max(0));
            w.vol[n] -= g;
            given += g;
        }
        // Into the ring, in equal parts.
        let each = given / ring.len() as i64;
        let rest = (given % ring.len() as i64) as usize;
        for (j, &n) in ring.iter().enumerate() {
            w.vol[n] += each + (j < rest) as i64;
        }
        self.splashes.push(Splash {
            at: i.at,
            fill: given,
            speed_mm_s: i.speed_mm_s,
        });
        // Outward flux on the faces between struck and ring spans.
        let k = w.substeps.max(1) as i128;
        let speed = i.speed_mm_s as i128 * 16 * Q / (1000 * sps.max(1) as i128);
        let f = &self.flat;
        let near = |n: usize| inner.binary_search(&n).is_ok() || ring.binary_search(&n).is_ok();
        for (l, fl) in f.links.iter().enumerate() {
            let z_axis = match fl.kind {
                _ if fl.neck => continue,
                Kind::X => false,
                Kind::Z => true,
                _ => continue,
            };
            let (a, b) = (fl.a as usize, fl.b as usize);
            if !near(a) || !near(b) {
                continue;
            }
            let (x0, z0) = f.origin(b);
            // The face's plane against the impact voxel's middle (twice,
            // so it is never level with it).
            let off = if z_axis {
                2 * z0 - 2 * i.at.z - 1
            } else {
                2 * x0 - 2 * i.at.x - 1
            };
            let level = f.geo[a].level_of(w.vol[a]).max(f.geo[b].level_of(w.vol[b]));
            let (area, _) = geom::area(fl.y_lo, &fl.faces, level);
            let q = (speed * area as i128 / (Q * k)) as i64;
            w.flux[l] = q * off.signum() as i64;
        }
    }
}
