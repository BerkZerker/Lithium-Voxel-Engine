//! `--edits-at T:EDITS`: edits applied as commands once the simulation
//! clock reaches `T` seconds, in the middle of `--simulate` or of a
//! `--live-sim` run, so a scripted run can place water while other water
//! moves. Each edit's level 0 bricks are watched and the run prints how
//! many simulation ticks passed before water moved there.

use anyhow::Result;
use glam::IVec3;
use lithium_core::World;
use lithium_core::flow::FlowSampler;
use lithium_core::session::Session;
use lithium_sim::Simulation;

use crate::edits_cli::{EditList, apply_edits, parse_edits};

/// One `--edits-at` argument: when (simulation seconds) and what.
#[derive(Debug, Clone, PartialEq)]
pub struct TimedEdits {
    /// Simulation clock seconds at which the edits apply.
    pub at_s: f32,
    /// The edits, as `--edits` takes them.
    pub list: EditList,
}

/// Parse "T:EDITS" (`T` in seconds, `EDITS` as `--edits` takes them).
pub(crate) fn parse_timed_edits(s: &str) -> Result<TimedEdits, String> {
    let (t, rest) = s
        .split_once(':')
        .ok_or_else(|| format!("{s:?}: expected T:EDITS (seconds, then an --edits list)"))?;
    let at_s = crate::cli::parse_finite(t.trim()).map_err(|e| format!("{s:?}: {e}"))?;
    if at_s < 0.0 {
        return Err(format!("{s:?}: the time must not be negative"));
    }
    Ok(TimedEdits {
        at_s,
        list: parse_edits(rest)?,
    })
}

/// Ticks a watch waits for moving water before it reports that none came.
const WATCH_TICKS: u64 = 200;

/// The level 0 bricks of an applied edit, watched until water moves there.
struct Watch {
    at_s: f32,
    /// Simulation tick when the edit applied.
    tick: u64,
    lo: IVec3,
    hi: IVec3,
}

/// The pending `--edits-at` lists and the watches of applied ones.
#[derive(Default)]
pub(crate) struct TimedRunner {
    pending: Vec<TimedEdits>,
    watches: Vec<Watch>,
    /// Milliseconds the last update spent watching (the bench's own
    /// probe, not play: the play-feel bench takes it off the frame).
    pub(crate) watch_ms: f32,
}

impl TimedRunner {
    pub(crate) fn new(list: &[TimedEdits]) -> Self {
        let mut pending = list.to_vec();
        pending.sort_by(|a, b| a.at_s.total_cmp(&b.at_s));
        Self {
            pending,
            watches: Vec::new(),
            watch_ms: 0.0,
        }
    }

    /// Edits that never came due (the run ended first).
    pub(crate) fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Whether anything is pending or watched.
    pub(crate) fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.watches.is_empty()
    }

    /// Apply the edits due at the world's clock and report the watches
    /// whose water moved (call before each simulation step or frame).
    pub(crate) fn update(&mut self, world: &mut World, session: &Session) -> Result<()> {
        let tick = session
            .ticks_as::<Simulation>()
            .map_or(0, |s| s.stats().tick);
        while self
            .pending
            .first()
            .is_some_and(|e| world.clock.seconds() >= e.at_s as f64)
        {
            let e = self.pending.remove(0);
            apply_edits(world, &e.list)?;
            for item in &e.list.0 {
                let (crate::edits_cli::ListEdit::Brush(edit, _)
                | crate::edits_cli::ListEdit::Pour(edit, _)) = item
                else {
                    continue;
                };
                if let Some((lo, hi)) = world.edit_brick_span(edit) {
                    // Global level 0 brick span of the edit.
                    self.watches.push(Watch {
                        at_s: e.at_s,
                        tick,
                        lo,
                        hi,
                    });
                }
            }
        }
        self.watch_ms = 0.0;
        let Some(sim) = session.ticks_as::<Simulation>() else {
            return Ok(());
        };
        let start = std::time::Instant::now();
        let c = sim.water().core();
        let flow = c.flow();
        // A brick's water moves: a voxel of it in a column or a stream
        // (voxel by voxel only where the snapshot may hold some: a 1, 600
        // m^3 dig's watch cost 32 ms a frame).
        let moving_in = |gb: IVec3| {
            let lo = gb * 8;
            flow.may_hold_moving_liquid(world, lo, lo + IVec3::splat(7))
                && (0..512).any(|i| c.is_moving(lo + IVec3::new(i & 7, (i >> 3) & 7, i >> 6)))
        };
        self.watches.retain(|w| {
            let ticks = tick.saturating_sub(w.tick);
            let moving = (w.lo.z..=w.hi.z).any(|z| {
                (w.lo.y..=w.hi.y).any(|y| (w.lo.x..=w.hi.x).any(|x| moving_in(IVec3::new(x, y, z))))
            });
            if moving && ticks > 0 {
                let s = c.stats();
                println!(
                    "edits at {} s: water moves there {ticks} tick(s) after the edit ({} awake tiles, {} streams, {} bodies)",
                    w.at_s, s.awake_tiles, s.streams, s.bodies
                );
                return false;
            }
            if ticks > WATCH_TICKS {
                println!(
                    "edits at {} s: no water moved there within {WATCH_TICKS} ticks",
                    w.at_s
                );
                return false;
            }
            true
        });
        self.watch_ms = start.elapsed().as_secs_f32() * 1000.0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timed_edit_lists() {
        let t = parse_timed_edits("2:box:0,0,0,1,1,1,water").unwrap();
        assert_eq!(t.at_s, 2.0);
        assert_eq!(t.list.0.len(), 1);
        let t = parse_timed_edits("0.5:remove:1,2,3,1;place:0,0,0,1,stone").unwrap();
        assert_eq!(t.list.0.len(), 2);
        assert!(parse_timed_edits("box:0,0,0,1,1,1,water").is_err());
        assert!(parse_timed_edits("-1:remove:1,2,3,1").is_err());
        assert!(parse_timed_edits("2:").is_err());
    }
}
