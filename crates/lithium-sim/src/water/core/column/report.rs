//! A report of the columns' water that keeps them awake (the scene
//! harness and the water trace): the wet spans not yet quiet for the
//! snap, where they are, how far their level moved from the quiet
//! clock's anchor and their fastest face.

use super::Columns;
use crate::water::FILL;
use crate::water::core::fluid::FluidParams;

impl Columns {
    /// Up to `n` wet spans of the solver's last form that are not quiet
    /// for the snap, slowest-to-settle first (the furthest from their
    /// anchor), a line each: cell origin, floor, depth, level change from
    /// the anchor and the fastest face (fill units and mm/s), the quiet
    /// steps; and the count of them.
    pub(crate) fn loud(&self, p: &FluidParams, n: usize) -> (usize, Vec<String>) {
        let need = p.quiet_steps();
        let (f, w) = (&self.flat, &self.work);
        if self.stale || w.vol.len() < f.spans() {
            return (0, Vec::new());
        }
        let k = w.substeps.max(1) as i64;
        let s = p.steps_per_second.max(1) as i64;
        let mut out: Vec<(i64, String)> = Vec::new();
        for i in 0..f.spans() {
            if w.vol[i] <= 0 || w.quiet[i] >= need {
                continue;
            }
            let speed = f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                .iter()
                .map(|&e| {
                    let j = (e >> 1) as usize;
                    let a = w.area[j].0;
                    if a > 0 {
                        w.flux[j].abs() * k * s * 1000 / (16 * a)
                    } else {
                        0
                    }
                })
                .max()
                .unwrap_or(0);
            let g = &f.geo[i];
            let (x, z) = f.origin(i);
            let d = w.level[i] - w.prev[i];
            // Its faces carrying water: kind, the other side (a span's
            // origin and floor, or a body), the fill a step out of it.
            let n = f.spans();
            let faces: Vec<String> = f.adj[f.adj_start[i] as usize..f.adj_start[i + 1] as usize]
                .iter()
                .filter_map(|&e| {
                    let j = (e >> 1) as usize;
                    let l = &f.links[j];
                    let (q, o) = if e & 1 == 1 {
                        (-w.flux[j], l.a as usize)
                    } else {
                        (w.flux[j], l.b as usize)
                    };
                    (q != 0).then(|| {
                        let other = if o < n {
                            let (ox, oz) = f.origin(o);
                            format!("({ox},{},{oz})", f.geo[o].floor)
                        } else {
                            format!("body {}", f.bodies.get(o - n).copied().unwrap_or(u32::MAX))
                        };
                        format!("{:?} {other} {}", l.kind, q * k)
                    })
                })
                .collect();
            out.push((
                d.abs(),
                format!(
                    "({x},{},{z}) depth {} d {d} fast {speed} mm/s quiet {}{}{}; {}",
                    g.floor,
                    w.level[i] - g.floor as i64 * FILL as i64,
                    w.quiet[i],
                    if f.on_body[i] != super::geom::NONE {
                        " on body"
                    } else {
                        ""
                    },
                    if w.thin[i] { " thin" } else { "" },
                    faces.join(", ")
                ),
            ));
        }
        let count = out.len();
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        (count, out.into_iter().take(n).map(|x| x.1).collect())
    }
}
