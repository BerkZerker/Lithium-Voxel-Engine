//! The wake's column side (body -> column, water-math §24): after a tick,
//! the places where column water stands on or beside a body's water past
//! the wake head (inflow piling up against a flat level the body cannot
//! show), for the core to turn the body's water there back into columns at
//! the next tick.

use std::collections::BTreeSet;

use glam::IVec3;

use super::Columns;
use super::geom::NONE;
use super::job::BodyView;
use super::layout::Kind;
use super::tile::{TKey, cell_of, tile_of};
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

const F: i64 = FILL as i64;

impl Columns {
    /// The voxels of global level 0 brick `gb` in a span holding water
    /// (word `z`, bit `x + 8 y`; the whole span, the air over its water
    /// too): the columns' room, which no body may take into its region
    /// (its outlets run into it).
    pub(crate) fn held_in(&self, gb: IVec3) -> [u64; 8] {
        let mut out = [0u64; 8];
        let o = gb * 8;
        let Some(t) = self.tiles.get(&tile_of(o)) else {
            return out;
        };
        for (dx, dz) in [(0, 0), (4, 0), (0, 4), (4, 4)] {
            let Some(spans) = t.cells.get(cell_of(o + IVec3::new(dx, 0, dz)) as usize) else {
                continue;
            };
            for s in spans.iter().filter(|s| s.volume > 0) {
                for ly in 0..8 {
                    let y = o.y + ly;
                    if y < s.floor {
                        continue;
                    }
                    let Some(&m) = s.masks.get((y - s.floor) as usize) else {
                        break;
                    };
                    for sz in 0..4 {
                        let row = ((m >> (4 * sz)) & 0xF) as u64;
                        out[(dz + sz) as usize] |= row << (8 * ly + dx);
                    }
                }
            }
        }
        out
    }

    /// After a tick of `steps` water steps: (body, tile) where a span
    /// resting on a body gave it more than the wake head per sub-column
    /// a step, or a span beside a body's water stands over its level by
    /// more than the wake head or under it by more than the wake drop;
    /// seas never wake. In key order.
    pub(super) fn wake_points(
        &self,
        view: &BodyView,
        p: &FluidParams,
        steps: u32,
    ) -> Vec<(u32, TKey)> {
        let mut out: BTreeSet<(u32, TKey)> = BTreeSet::new();
        if p.wake_head <= 0 {
            return Vec::new();
        }
        let f = &self.flat;
        let w = &self.work;
        let n = f.spans();
        let head = p.wake_head as i64;
        let drop = p.wake_drop as i64;
        let finite = |node: u32| view.finite_node(node as usize - n);
        for i in 0..n {
            let b = f.on_body[i];
            if b == NONE || w.joined[i] <= 0 {
                continue;
            }
            let subs = f.geo[i].count_at(f.geo[i].floor).max(1) as i64;
            if w.joined[i] > head * subs * steps.max(1) as i64
                && let Some(id) = finite(b)
            {
                out.insert((id, f.home[i]));
            }
        }
        for l in f.links.iter().filter(|l| l.kind == Kind::Side) {
            let s = l.b as usize;
            let d = w.level[s] - w.level[l.a as usize];
            // The drop counts for a trough beside the body on its floor,
            // water deeper over the face's sill than twice the drop: not
            // for water leaving over a sill (a draining body does not wake;
            // critical flow stands at twice its drop) or a sheet spreading
            // from it.
            let low =
                drop > 0 && -d > drop && !l.over_sill && w.level[s] - l.sill as i64 * F > -2 * d;
            // Water at rest beside a body does not run into it.
            if w.vol[s] > 0
                && !w.rest[s]
                && (d > head || low)
                && let Some(id) = finite(l.a)
            {
                out.insert((id, f.home[s]));
            }
        }
        out.into_iter().collect()
    }
}
