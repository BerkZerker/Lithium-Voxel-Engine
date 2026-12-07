//! The core's moving water for the renderer (`docs/systems/water.md`).
//! Presentation only: it reads the flow snapshot the core publishes at the
//! end of every tick ([`super::CoreFlow`]) and never feeds back.
//!
//! - **Columns.** Every wet span draws a smooth surface: a height at each
//!   corner of its cell, now and a tick before, on the height pages of
//!   the bricks it shows in ([`super::heights`]).
//! - **Fall streams.** Each stream's arc while it carries water (the
//!   snapshot's record, [`super::flow::ArcFlow`]) cut into straight
//!   pieces on the fall pages of the bricks it passes
//!   ([`super::sheets`]).
//! - **Foam.** A span foams when its speed reaches the liquid's foam
//!   threshold, graded ([`span_foam`]): thin foam at the threshold, full
//!   white from twice it, and a film under a voxel deep foams in
//!   proportion to its depth so fast creeping sheets stay translucent
//!   rather than turning solid white. A span whose surface drops
//!   [`FOAM_DROP`] or more to a neighbouring span it shares a face with is
//!   white (rapids), a film likewise in proportion to its depth; a falling
//!   stream foams (a falling sheet reads white); a liquid without foam has
//!   none. The threshold and the drop are [`MovingWaterLook`]'s defaults
//!   (presentation-only settings tweakable live in the A/B panel).
//!
//! The water is drawn by the primary pass only, so it casts no shadow.

use lithium_core::water::{FallPage, HeightPage};
use rayon::prelude::*;

use self::adjacent::Adjacent;
use super::WaterCore;
use super::column::flow::SpanFlow;
use super::flow::ArcFlow;
use super::heights::Heights;
use super::sheets::Sheets;
use crate::state::BrickKey;
use crate::water::FILL;

const F: i64 = FILL as i64;
/// Foam of a foaming span or stream voxel at its whitest.
const FOAM: u8 = 255;
/// Foam of a span just at the liquid's foam threshold: under the
/// renderer's half (`translucent.wgsl`, foam under 0.5 is lit as a thin
/// veil over the water, not as an opaque white face).
const FOAM_LOW: f32 = 96.0;

/// The foam of span `s` (0..=255): none under the liquid's threshold speed
/// (squared, `foam_speed2`; 0: the liquid has no foam), from [`FOAM_LOW`]
/// at it to [`FOAM`] at twice it, [`FOAM`] at a `steep` drop; scaled down
/// for a film under a voxel deep by its depth (every film is drawn, and a
/// film on a slope is all drops: a wet hillside read as snow).
pub(crate) fn span_foam(s: &SpanFlow, foam_speed2: f32, steep: bool) -> u8 {
    if foam_speed2 <= 0.0 {
        return 0;
    }
    let v2 = s.vel[0] * s.vel[0] + s.vel[1] * s.vel[1];
    if !steep && v2 < foam_speed2 {
        return 0;
    }
    let over = match steep {
        true => 1.0,
        false => ((v2 / foam_speed2).sqrt() - 1.0).clamp(0.0, 1.0),
    };
    let depth = ((s.level - s.floor as i64 * F) as f32 / F as f32).clamp(0.0, 1.0);
    let foam = (FOAM_LOW + (FOAM as f32 - FOAM_LOW) * over) * depth;
    (foam as u8).max(1)
}
/// Drop of the surface from a span to a neighbouring span it shares a
/// face with at which both foam (fill units: two voxels over a cell's
/// four, a slope of a half).
pub(crate) const FOAM_DROP: i64 = 2 * F;

/// Scratch of the presentation, kept between frames.
#[derive(Debug, Default)]
pub(crate) struct CorePresent {
    /// The wet spans' neighbours: their drops and levels.
    adjacent: Adjacent,
    /// Per wet span: its foam ([`span_foam`]).
    foam: Vec<u8>,
    /// The spans' surface and its pages.
    surface: Heights,
    /// The falls' pieces and pages.
    falls: Sheets,
    /// The drawing's foam speed and drop (presentation only).
    pub(crate) look: MovingWaterLook,
}

impl WaterCore {
    /// The flow snapshot's generation: one more whenever it is published
    /// (the presentation draws again only then).
    pub(crate) fn present_gen(&self) -> u64 {
        self.flow.read(|g, _, _, _| g)
    }

    /// The pages of the columns' and the streams' water from the flow
    /// snapshot into `work` (see the module docs); `foam_speed2` is the
    /// liquid's foam threshold squared, (m/s)^2, 0 when it never foams.
    /// `par`: in groups of tiles on the current rayon pool (the tick's).
    pub(crate) fn present_pages(&self, foam_speed2: f32, work: &mut CorePresent, par: bool) {
        self.flow.read(|_, spans, _, arcs| {
            let groups = match par {
                true => (spans.len() / GROUP_SPANS)
                    .max(arcs.len() / GROUP_ARCS)
                    .clamp(1, 4 * rayon::current_num_threads()),
                false => 1,
            };
            build(spans, arcs, foam_speed2, work, groups);
        });
    }
}

/// Fewest wet spans a group pages in the tick.
const GROUP_SPANS: usize = 1024;
/// Fewest fall streams a group cuts in the tick.
const GROUP_ARCS: usize = 128;

/// The pages of `spans` (wet, key order) and the streams' `arcs` (key
/// order) into `work` (see the module docs), each in up to `groups` runs
/// (the spans' of whole tiles; more than one: in parallel on the current
/// rayon pool).
pub(crate) fn build(
    spans: &[SpanFlow],
    arcs: &[ArcFlow],
    foam_speed2: f32,
    work: &mut CorePresent,
    groups: usize,
) {
    let par = groups > 1;
    let foams = foam_speed2 > 0.0;
    let drop = foams.then(|| work.look.foam_drop());
    work.adjacent.build(spans, drop, par);
    let steep = &work.adjacent.steep;
    work.foam.clear();
    let foam = |(i, s): (usize, &SpanFlow)| span_foam(s, foam_speed2, steep[i]);
    if par {
        work.foam
            .par_extend(spans.par_iter().enumerate().with_min_len(256).map(foam));
    } else {
        work.foam.extend(spans.iter().enumerate().map(foam));
    }
    work.surface
        .build_in(spans, &work.adjacent, &work.foam, arcs, groups);

    let fall_foam = if foams { FOAM } else { 0 };
    work.falls.build(arcs, fall_foam, groups);
}

impl CorePresent {
    /// The spans' height pages, brick key order, a brick's consecutive
    /// in chain order (what
    /// [`crate::water::present::fill_grid_within`] lays out).
    pub(crate) fn heights(&self) -> &[(BrickKey, HeightPage)] {
        self.surface.pages()
    }

    /// The streams' fall pages, brick key order, a brick's consecutive
    /// in chain order (what
    /// [`crate::water::present::fill_grid_within`] lays out).
    pub(crate) fn falls(&self) -> &[(BrickKey, FallPage)] {
        self.falls.pages()
    }

    /// The gravity the fall pages' water flies under, voxels a second
    /// squared.
    pub(crate) fn fall_gravity(&self) -> f32 {
        self.falls.gravity()
    }

    /// The most fall pages one brick has.
    pub(crate) fn fall_chain(&self) -> usize {
        self.falls.longest()
    }

    /// Forget the last snapshot's surface (a reset or a restore: nothing
    /// to blend from).
    pub(crate) fn reset(&mut self) {
        self.surface.reset();
    }

    /// The next build is of the last build's snapshot again (a new look:
    /// [`Heights::again`]).
    pub(crate) fn again(&mut self) {
        self.surface.again();
    }

    /// Per wet span of the last pages' snapshot: whether it foams for
    /// its drop (the presentation events', `core/events.rs`).
    pub(crate) fn steep(&self) -> &[bool] {
        &self.adjacent.steep
    }

    /// Pages built.
    pub(crate) fn page_count(&self) -> usize {
        self.surface.pages().len() + self.falls.pages().len()
    }
}

/// Whether span `a` shares an open face with span `b` of the next cell
/// along +x (`z_axis` false) or +z, under the higher of their levels.
fn faces(a: &SpanFlow, b: &SpanFlow, z_axis: bool) -> bool {
    // The sub-columns on a's far side, shifted onto b's near side.
    let (far, near, shift) = if z_axis {
        (0xF000u16, 0x000Fu16, 12)
    } else {
        (0x8888, 0x1111, 3)
    };
    let top_a = a.floor + a.masks.len() as i32;
    let top_b = b.floor + b.masks.len() as i32;
    let wet = a.level.max(b.level).div_euclid(F) as i32 + 1;
    (a.floor.max(b.floor)..top_a.min(top_b).min(wet)).any(|y| {
        let ma = a.masks[(y - a.floor) as usize] & far;
        let mb = b.masks[(y - b.floor) as usize] & near;
        (ma >> shift) & mb != 0
    })
}

pub(crate) mod adjacent;
#[cfg(test)]
mod falls_tests;
mod look;
#[cfg(test)]
mod tests;

pub use look::MovingWaterLook;
