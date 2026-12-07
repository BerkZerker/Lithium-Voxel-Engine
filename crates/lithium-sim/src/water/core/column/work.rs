//! The columns' solver arrays (`Work`), reused between water steps, and
//! the per-span cache of each span's level and wet surface for its last
//! volume (`RawLevel`): the state `solve.rs` steps, `step_end.rs` and
//! the snap read.

use super::geom::SpanGeom;
use super::layout::Flat;
use crate::water::FILL;

const F: i64 = FILL as i64;

/// One span's geometry-only answer for its last volume. Geometry stays
/// fixed between calls to `Work::size`; support adjustments are applied
/// afresh even on a cache hit because the surrounding water can change.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct RawLevel {
    volume: Option<i64>,
    level: i64,
    surface: i64,
    /// The running volumes at the bottom and top of the layer `level`
    /// stands in (equal when it stands outside the span's layers): a volume
    /// strictly between them stands in that layer too, its level read with
    /// no look at the geometry (its table was the levels pass's cache
    /// miss).
    lo: i64,
    hi: i64,
}

impl RawLevel {
    pub(super) fn get(&mut self, g: &SpanGeom, volume: i64) -> (i64, i64) {
        if self.volume.is_some() && volume > self.lo && volume < self.hi {
            let count = ((self.hi - self.lo) / F).max(1);
            self.level = self.level.div_euclid(F) * F + (volume - self.lo) / count;
            self.volume = Some(volume);
        } else if self.volume != Some(volume) {
            // Most changes remain in the same voxel layer. Reuse that
            // layer's inverse; crossing it searches outward from it (from
            // the span's last synced level after a new form).
            let last = if self.volume.is_some() {
                self.level
            } else {
                g.level
            };
            let level = self
                .volume
                .and_then(|_| self.nearby_level(g, volume))
                .unwrap_or_else(|| {
                    let near = (last.div_euclid(F) - g.floor as i64).max(0) as usize;
                    g.level_near(volume, near)
                });
            (self.level, self.surface) = Self::at_level(g, level);
            self.volume = Some(volume);
            let i = level.div_euclid(F) - g.floor as i64;
            (self.lo, self.hi) = match usize::try_from(i) {
                Ok(i) if i < g.layers() => (g.cum[i], g.cum[i + 1]),
                _ => (0, 0),
            };
        }
        // Check every reuse against the original calculation in the
        // full column suite, including changed stacks and body support.
        #[cfg(test)]
        assert_eq!((self.level, self.surface), Self::calculate(g, volume));
        (self.level, self.surface)
    }

    #[cfg(test)]
    pub(super) fn calculate(g: &SpanGeom, volume: i64) -> (i64, i64) {
        Self::at_level(g, g.level_of(volume))
    }

    fn nearby_level(&self, g: &SpanGeom, volume: i64) -> Option<i64> {
        let i = usize::try_from(self.level.div_euclid(F) - g.floor as i64).ok()?;
        if i >= g.layers() {
            return None;
        }
        let (lo, hi) = (g.cum[i], g.cum[i + 1]);
        (volume > lo && volume <= hi).then(|| {
            let count = ((hi - lo) / F).max(1);
            (g.floor as i64 + i as i64) * F + (volume - lo) / count
        })
    }

    fn at_level(g: &SpanGeom, level: i64) -> (i64, i64) {
        let y = level.div_euclid(F) as i32;
        let c = g.count_at(y);
        (level, if c > 0 { c } else { g.count_at(y - 1) } as i64)
    }
}

/// The solver's arrays, reused between steps (no allocation per step
/// once sized).
#[derive(Debug, Default)]
pub(crate) struct Work {
    /// Per node: fill, level, wet surface (sub-columns, 0 unbounded).
    pub(crate) vol: Vec<i64>,
    pub(crate) level: Vec<i64>,
    pub(crate) surf: Vec<i64>,
    /// Geometry-only levels and surfaces, before stack and body support.
    /// Invalidated whenever the flat form is rebuilt or relinked.
    pub(super) raw_levels: Vec<RawLevel>,
    /// Per link: flux (the state), open area and width, new flux, the
    /// limited flux.
    pub(crate) flux: Vec<i64>,
    pub(crate) area: Vec<(i64, u32)>,
    /// Per link: the layer its area was last read in (`faces::area_hinted`).
    /// Invalidated whenever the flat form is rebuilt or relinked.
    pub(super) layer: Vec<super::faces::LayerHint>,
    pub(crate) newf: Vec<i64>,
    /// Per link: the flux below the fill unit (Q16, `Face::carry`), and
    /// the law's new one.
    pub(crate) carry: Vec<i64>,
    pub(crate) newc: Vec<i64>,
    pub(crate) scaled: Vec<i64>,
    /// Per span: flux and width of its faces on -x, +x, -z, +z.
    pub(crate) agg: Vec<[(i64, u32, i64); 4]>,
    /// Per node: outflow and inflow of the substep.
    pub(crate) io: Vec<(i64, i64)>,
    /// Substeps of the last water step.
    pub(crate) substeps: u32,
    /// The body nodes' fill at the start of the tick.
    pub(crate) start: Vec<i64>,
    /// Per span: its level when its still time began (the quiet clock's
    /// anchor), the water steps it has been still (`step_end::after_step`),
    /// and the fill it gave a body under it this tick.
    pub(crate) prev: Vec<i64>,
    pub(crate) quiet: Vec<u32>,
    pub(crate) joined: Vec<i64>,
    /// Per span: its fill when the water step began.
    pub(crate) before: Vec<i64>,
    /// Per span: fed by a body (see `SpanGeom::fed`), and the next
    /// step's flags.
    pub(crate) fed: Vec<bool>,
    pub(crate) fed_next: Vec<bool>,
    /// Per span: the seam gave it a body's water this step.
    pub(crate) seamed: Vec<bool>,
    /// Per span: a sheet that settles (`step_end::after_step`): no deeper
    /// than `settle_depth` and fed by nothing outside it this step; and
    /// whether a stream landed in it this step.
    pub(crate) thin: Vec<bool>,
    pub(crate) hit: Vec<bool>,
    /// Per span: at rest on gentle ground this step (`rest.rs`): its side
    /// faces pass no water out.
    pub(crate) rest: Vec<bool>,
    /// Per span: it soaks into porous ground this step (`soak.rs`: water
    /// lying on the ground, in no pool).
    pub(crate) soaks: Vec<bool>,
    /// The rule's scratch: per span the distance to lower ground, voxels,
    /// and the search's buckets by distance.
    pub(crate) rest_d: Vec<u16>,
    pub(crate) rest_q: Vec<Vec<u32>>,
    /// Per link: it joins two spans of one floor across a face open over
    /// it (the search's steps). Geometry alone: built once per flat form
    /// (`rest_flat_built`, cleared whenever the form is rebuilt or
    /// relinked).
    pub(crate) rest_flat: Vec<bool>,
    pub(crate) rest_flat_built: bool,
    /// Per link: whether this substep's transfer falls (the receiver gets
    /// it through a fall stream, not now), and the fill fallen over the
    /// water step, signed like the flux.
    pub(crate) falls: Vec<bool>,
    pub(crate) fallen: Vec<i64>,
    /// Per span: the fill its parent's water fell into it over the water
    /// step (a ledge into a cave: a vertical stream).
    pub(crate) dropped: Vec<i64>,
    /// Per link: its wave stiffness and gravity cut this water step
    /// (Q16, `wave_cap.rs`); per span: the share of its gravity it
    /// keeps.
    pub(crate) kap: Vec<i64>,
    pub(crate) cut: Vec<i64>,
    pub(crate) stiff: Vec<i64>,
}

impl Work {
    /// Size the arrays for `f` (the state arrays are filled by the
    /// caller).
    pub(crate) fn size(&mut self, f: &Flat) {
        let (n, l) = (f.nodes(), f.links.len());
        self.raw_levels.resize(f.spans(), RawLevel::default());
        self.raw_levels.fill(RawLevel::default());
        self.vol.resize(n, 0);
        self.level.resize(n, 0);
        self.surf.resize(n, 0);
        self.io.resize(n, (0, 0));
        self.agg.resize(f.spans(), [(0, 0, 0); 4]);
        self.prev.resize(f.spans(), 0);
        self.quiet.resize(f.spans(), 0);
        self.joined.resize(f.spans(), 0);
        self.before.resize(f.spans(), 0);
        self.fed.resize(f.spans(), false);
        self.fed_next.resize(f.spans(), false);
        self.seamed.resize(f.spans(), false);
        self.thin.resize(f.spans(), false);
        self.hit.resize(f.spans(), false);
        self.rest.resize(f.spans(), false);
        self.soaks.resize(f.spans(), false);
        self.dropped.resize(f.spans(), 0);
        self.stiff.resize(f.spans(), 0);
        self.kap.resize(l, 0);
        self.cut.resize(l, 0);
        self.flux.resize(l, 0);
        self.falls.resize(l, false);
        self.fallen.resize(l, 0);
        self.area.resize(l, (0, 0));
        self.layer.resize(l, Default::default());
        self.layer.fill(Default::default());
        self.rest_flat_built = false;
        self.newf.resize(l, 0);
        self.carry.resize(l, 0);
        self.newc.resize(l, 0);
        self.scaled.resize(l, 0);
    }
}

/// The level of body node `j` holding `vol` (a sea's is fixed).
pub(crate) type BodyLevel<'a> = &'a (dyn Fn(usize, i64) -> i64 + Sync);

/// Of `want` fill, what body node `j` holding `vol` takes from the
/// columns' water on it (`BodyView::room`).
pub(crate) type BodyRoom<'a> = &'a (dyn Fn(usize, i64, i64) -> i64 + Sync);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_level_hints_match_layer_boundaries_and_closed_or_open_tops() {
        for above in [0, 7] {
            let g = SpanGeom::coarse(-3, std::sync::Arc::from([0, 2 * F, 5 * F, 10 * F]), above);
            let mut cached = RawLevel::default();
            let volumes = [
                -1,
                0,
                1,
                F,
                2 * F - 1,
                2 * F,
                2 * F + 1,
                5 * F,
                5 * F + 1,
                10 * F - 1,
                10 * F,
                11 * F,
            ];
            for volume in volumes.into_iter().chain(volumes.into_iter().rev()) {
                assert_eq!(cached.get(&g, volume), RawLevel::calculate(&g, volume));
                assert_eq!(cached.get(&g, volume), RawLevel::calculate(&g, volume));
            }
        }
    }
}
