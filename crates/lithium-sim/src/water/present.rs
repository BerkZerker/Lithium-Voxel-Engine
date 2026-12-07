//! Moving water for the renderer (water.md "Drawing columns and streams";
//! presentation only, nothing here is hashed, saved or read by the
//! simulation): the core's columns' and fall streams' water from its flow
//! snapshot ([`super::core::present`]) laid out as [`MovingWater`]. The
//! spray is the GPU's (`core/events.rs`).

use std::time::Instant;

use glam::IVec3;
use lithium_core::water::{
    FallPage, HeightPage, MOVING_MAX_CHUNKS, MOVING_MAX_FALLS, MOVING_MAX_HEIGHTS,
    MOVING_MAX_TABLES, MovingWater,
};

use super::WaterSim;
use super::core::present::{CorePresent, MovingWaterLook};
use crate::state::{BrickKey, brick_of};

/// Scratch of the presentation, kept between frames.
#[derive(Default)]
pub(crate) struct Present {
    /// The core's pages.
    v2: CorePresent,
    /// The presentation generation the pages are of (`None`: to build
    /// on the next frame).
    pub(crate) built: Option<u64>,
    /// Whether a frame has drawn the moving water: from then on every tick
    /// builds the pages of its snapshot, off the frame.
    wanted: bool,
    /// Wall milliseconds of the last call.
    pub(crate) ms: f32,
    /// The level 0 window's chunks (inclusive) at the last tick: what
    /// the drawing keeps when the moving water spans too many chunks.
    pub(crate) window: Option<(IVec3, IVec3)>,
    /// Presentations that left pages outside the window out (a count since
    /// the start, for the bench).
    pub(crate) clipped: u64,
    /// The most height pages, fall pages and fall pages of one brick a
    /// snapshot has asked for since the start (bench: what the fixed
    /// limits must hold).
    pub(crate) peak: [usize; 3],
    /// The tick's layout of its pages, for the frame to swap in (laying out
    /// 35, 000 pages was 4.6-6.2 ms of the frame a tick landed on), and the
    /// generation and pages left out it is of.
    laid: MovingWater,
    laid_gen: Option<u64>,
    laid_left: usize,
    /// The water's state generation the surface was last built in: after
    /// a reset or a restore the surface has no heights to blend from.
    state: u64,
    /// The presentation generation the surface was last built from (a
    /// new look builds it again: [`CorePresent::again`]).
    surface: Option<u64>,
}

impl Present {
    /// The drops of the spans of snapshot `generation` when the pages are
    /// of it, drawn with `look` (the presentation events').
    pub(crate) fn steep(&self, generation: u64, look: MovingWaterLook) -> Option<&[bool]> {
        (self.built == Some(generation) && self.v2.look == look).then(|| self.v2.steep())
    }

    /// Ready the surface for a build of snapshot `generation` in water
    /// state `state`: after a reset or a restore it has nothing to blend
    /// from; built again, it blends from what it blended from before.
    fn ready(&mut self, generation: u64, state: u64) {
        if self.state != state {
            self.state = state;
            self.v2.reset();
        } else if self.surface == Some(generation) {
            self.v2.again();
        }
        self.surface = Some(generation);
    }

    /// Note what the pages just built ask of the fixed limits.
    fn note_peak(&mut self) {
        let now = [
            self.v2.heights().len(),
            self.v2.falls().len(),
            self.v2.fall_chain(),
        ];
        for (p, n) in self.peak.iter_mut().zip(now) {
            *p = (*p).max(n);
        }
    }
}

impl WaterSim {
    /// Build this frame's moving water into `out` (cleared first): lay
    /// out the pages the tick built, or build them first when it built
    /// none of this snapshot (the first frame, a reset, a new look).
    pub(crate) fn present(&mut self, out: &mut MovingWater) {
        let start = Instant::now();
        out.clear();
        let generation = self.present_gen();
        let work = &mut self.work.present;
        work.wanted = true;
        let left = if work.laid_gen.take() == Some(generation) && work.built == Some(generation) {
            // The tick laid this snapshot out: take it whole, keeping the
            // generation `clear` moved on (the old buffer is the next
            // tick's to fill).
            let g = out.generation;
            std::mem::swap(out, &mut work.laid);
            out.generation = g;
            work.laid_left
        } else {
            if work.built != Some(generation) {
                work.ready(generation, self.state_gen);
                let foam = work.v2.look.foam_speed2(self.foam2);
                self.core.present_pages(foam, &mut work.v2, false);
                work.built = Some(generation);
            }
            work.note_peak();
            let left = fill_grid_within(out, work.v2.heights(), work.v2.falls(), work.window);
            out.fall_gravity = work.v2.fall_gravity();
            left
        };
        if left > 0 {
            work.clipped += 1;
        }
        work.ms = start.elapsed().as_secs_f32() * 1000.0;
        let (spans, falls) = self.core.flow().counts();
        log::debug!(
            "water: {spans} wet spans, {falls} stream voxels drawn in {} pages, {:.2} ms; last tick {:?}",
            work.v2.page_count(),
            work.ms,
            self.core.stats()
        );
    }

    /// Build the pages of the tick's snapshot on `pool` when a frame draws
    /// them (the frame then only lays them out; the presentation is the
    /// tick's heavy work, off the frame in play).
    pub(crate) fn present_in_tick(&mut self, pool: &rayon::ThreadPool) {
        let generation = self.present_gen();
        let work = &mut self.work.present;
        if !work.wanted || work.built == Some(generation) {
            return;
        }
        let start = Instant::now();
        work.ready(generation, self.state_gen);
        let foam = work.v2.look.foam_speed2(self.foam2);
        let core = &self.core;
        pool.install(|| core.present_pages(foam, &mut work.v2, true));
        work.built = Some(generation);
        work.note_peak();
        work.laid.clear();
        work.laid_left = fill_grid_within(
            &mut work.laid,
            work.v2.heights(),
            work.v2.falls(),
            work.window,
        );
        work.laid.fall_gravity = work.v2.fall_gravity();
        work.laid_gen = Some(generation);
        log::debug!(
            "water: the tick's pages, {} in {:.2} ms",
            work.v2.page_count(),
            start.elapsed().as_secs_f32() * 1000.0
        );
    }

    /// Draw the core's moving water with `look` (foam speed, foam drop;
    /// presentation only): the pages and the presentation events read it,
    /// the simulation never does.
    pub fn set_draw_look(&mut self, look: MovingWaterLook) {
        if self.work.present.v2.look != look {
            self.work.present.v2.look = look;
            self.work.spray.look = look;
            self.work.present.built = None;
            self.presented_gen = None;
        }
    }

    /// The liquid's foam threshold, m/s (0: it never foams).
    pub fn foam_speed_m_s(&self) -> f32 {
        self.foam2.sqrt()
    }

    /// Wall milliseconds of the last frame's presentation (bench).
    pub fn present_ms(&self) -> f32 {
        self.work.present.ms
    }

    /// Presentations so far that left moving water outside the level 0
    /// window out (bench; nonzero means some leaked past parking).
    pub fn present_clipped(&self) -> u64 {
        self.work.present.clipped
    }

    /// The most height pages, fall pages and fall pages of one brick a
    /// snapshot has asked for since the start (bench: against
    /// `MOVING_MAX_HEIGHTS`, `MOVING_MAX_FALLS` and the renderer's
    /// `FALL_CHAIN`).
    pub fn present_peak(&self) -> [usize; 3] {
        self.work.present.peak
    }

    /// What the presentation is built from: one more whenever the core
    /// published a flow snapshot or the water was reset. Both counts only
    /// grow, so their sum changes whenever either does.
    pub(crate) fn present_gen(&self) -> u64 {
        self.state_gen.wrapping_add(self.core.present_gen())
    }
}

/// One brick of the layout: its key, its height pages and its fall pages
/// (each in chain order).
type Brick<'a> = (
    BrickKey,
    &'a [(BrickKey, HeightPage)],
    &'a [(BrickKey, FallPage)],
);

/// The pages of `pages` (brick key order) from index `i` that are brick
/// `k`'s.
fn run<T>(pages: &[(BrickKey, T)], i: usize, k: BrickKey) -> &[(BrickKey, T)] {
    let rest = &pages[i..];
    &rest[..rest.iter().take_while(|e| e.0 == k).count()]
}

/// Call `f` with every brick of `heights` and `falls` (each brick key
/// order, a brick's pages consecutive), in key order.
fn bricks<'a>(
    heights: &'a [(BrickKey, HeightPage)],
    falls: &'a [(BrickKey, FallPage)],
    mut f: impl FnMut(Brick<'a>),
) {
    let (mut i, mut j) = (0, 0);
    loop {
        let k = match (heights.get(i).map(|e| e.0), falls.get(j).map(|e| e.0)) {
            (None, None) => break,
            (Some(h), Some(f)) => h.min(f),
            (Some(k), None) | (None, Some(k)) => k,
        };
        let (run, fall) = (run(heights, i, k), run(falls, j, k));
        f((k, run, fall));
        i += run.len();
        j += fall.len();
    }
}

/// Lay the height pages `heights` and the fall pages `falls` (each brick
/// key order, a brick's pages consecutive in chain order) out as `out`'s
/// grid of chunks, their tables and the linked pages (tests).
#[cfg(test)]
pub(crate) fn fill_grid(
    out: &mut MovingWater,
    heights: &[(BrickKey, HeightPage)],
    falls: &[(BrickKey, FallPage)],
) -> usize {
    fill_grid_within(out, heights, falls, None)
}

/// [`fill_grid`], but when the moving water is over one of
/// [`MovingWater`]'s sizes only the pages in chunks `clip` holds
/// (inclusive; the level 0 window) are laid out (moving water far behind
/// the player hid all of it), and of those what fits, in key order (a
/// brick's chain of fall pages cut short where the fall pages run out).
/// Returns the pages left out; every clip is logged, as it means moving
/// water lies outside the window, which parking should have taken, or the
/// window holds more than the sizes were measured for.
pub(crate) fn fill_grid_within(
    out: &mut MovingWater,
    heights: &[(BrickKey, HeightPage)],
    falls: &[(BrickKey, FallPage)],
    clip: Option<(IVec3, IVec3)>,
) -> usize {
    // The chunk box, the chunks with a table and the pages.
    let measure = |keep: &dyn Fn(&BrickKey) -> bool| {
        let (mut lo, mut hi) = (IVec3::splat(i32::MAX), IVec3::splat(i32::MIN));
        let (mut tables, mut pages, mut streams) = (0usize, 0usize, 0usize);
        let mut chunk = None;
        bricks(heights, falls, |(k, run, fall)| {
            if !keep(&k) {
                return;
            }
            if chunk != Some(k.0) {
                chunk = Some(k.0);
                tables += 1;
                let c = crate::state::unkey(&k.0);
                lo = lo.min(c);
                hi = hi.max(c);
            }
            pages += run.len().max(1);
            streams += fall.len();
        });
        (lo, hi, tables, pages, streams)
    };
    let cells = |lo: IVec3, hi: IVec3| {
        let d = (hi - lo + IVec3::ONE).max(IVec3::ZERO).as_uvec3();
        d.x as usize * d.y as usize * d.z as usize
    };
    let (lo, hi, tables, pages, streams) = measure(&|_| true);
    if tables == 0 {
        return 0;
    }
    let fits = cells(lo, hi) <= MOVING_MAX_CHUNKS
        && tables <= MOVING_MAX_TABLES
        && pages <= MOVING_MAX_HEIGHTS
        && streams <= MOVING_MAX_FALLS;
    if fits {
        return lay_out(out, heights, falls, (lo, hi), &|_| true);
    }
    let Some((a, b)) = clip else {
        log::debug!(
            "water: moving water in chunks {lo} to {hi} ({tables} chunks, {pages} pages, {streams} fall pages) is over the limits and no window is known; not drawn"
        );
        return pages + streams;
    };
    let inside = |k: &BrickKey| {
        let c = crate::state::unkey(&k.0);
        c.cmpge(a).all() && c.cmple(b).all()
    };
    let (wlo, whi, ..) = measure(&inside);
    let left = match wlo.x <= whi.x && cells(wlo, whi) <= MOVING_MAX_CHUNKS {
        true => lay_out(out, heights, falls, (wlo, whi), &inside),
        false => pages + streams,
    };
    log::debug!(
        "water: moving water in chunks {lo} to {hi} ({tables} chunks, {pages} pages, {streams} fall pages) is over the limits; {left} pages outside the window {a} to {b} or past the limits left out"
    );
    left
}

/// [`fill_grid`]'s layout of the bricks `keep` holds, whose chunks lie in
/// `[lo, hi]` (at most [`MOVING_MAX_CHUNKS`]); returns the pages left out.
fn lay_out(
    out: &mut MovingWater,
    heights: &[(BrickKey, HeightPage)],
    falls: &[(BrickKey, FallPage)],
    (lo, hi): (IVec3, IVec3),
    keep: &dyn Fn(&BrickKey) -> bool,
) -> usize {
    let dims = (hi - lo + IVec3::ONE).as_uvec3();
    let cells = dims.x as usize * dims.y as usize * dims.z as usize;
    out.origin = lo;
    out.dims = dims;
    out.grid.resize(cells, 0);
    let mut chunk = None;
    let (mut table, mut tables) = (0, 0);
    let mut bounds: Option<(IVec3, IVec3)> = None;
    let mut left = 0;
    bricks(heights, falls, |(k, run, fall)| {
        let n = run.len().max(1);
        // The fall pages that fit: a chain cut short past the limit.
        let kept = fall.len().min(MOVING_MAX_FALLS - out.fall_count());
        let room = out.height_count() + n <= MOVING_MAX_HEIGHTS
            && (chunk == Some(k.0) || tables < MOVING_MAX_TABLES)
            && (kept > 0 || !run.is_empty());
        if !keep(&k) || !room {
            left += n + fall.len();
            return;
        }
        left += fall.len() - kept;
        if chunk != Some(k.0) {
            chunk = Some(k.0);
            tables += 1;
            let c = crate::state::unkey(&k.0) - lo;
            table = out.grid.len();
            out.grid
                .resize(table + lithium_core::consts::BRICK_VOXELS, 0);
            out.grid[(c.x as u32 + dims.x * (c.y as u32 + dims.y * c.z as u32)) as usize] =
                ((table - cells) / lithium_core::consts::BRICK_VOXELS) as u32 + 1;
        }
        // The brick's fall pages, each naming the next.
        let first_fall = out.fall_count() as u32 + 1;
        for (j, (_, f)) in fall[..kept].iter().enumerate() {
            let mut page = *f;
            page.set_next(match j + 1 < kept {
                true => first_fall + j as u32 + 1,
                false => 0,
            });
            out.falls.extend_from_slice(&page.0);
        }
        // Its height pages, each naming the next; the first names the
        // first fall page (a brick with only falls has an empty one).
        let first = out.height_count() as u32 + 1;
        out.grid[table + k.1 as usize] = first;
        for j in 0..n {
            let mut page = run.get(j).map_or_else(HeightPage::default, |e| e.1);
            if j + 1 < n {
                page.set_next(first + j as u32 + 1);
            }
            if j == 0 && kept > 0 {
                page.set_fall(first_fall);
            }
            out.heights.extend_from_slice(&page.0);
        }
        let o = brick_of(&k) * 8;
        bounds = Some(bounds.map_or((o, o + 8), |(l, h)| (l.min(o), h.max(o + 8))));
    });
    out.bounds = bounds;
    left
}
