//! The A/B panel's cost readout: after a change, wait [`SETTLE_FRAMES`]
//! (history resets, pipeline rebuilds, the GPU timestamp readback lag),
//! then take the median GPU and CPU time of the next [`WINDOW`] frames as
//! the new value's cost. The value it replaced gets the median of the
//! [`WINDOW`] frames before the change when nothing else changed in them.

use super::AbValue;
use crate::profile::FrameHistory;

/// Frames skipped after a change before measuring.
pub(crate) const SETTLE_FRAMES: u32 = 30;
/// Frames a measurement takes the median of.
pub(crate) const WINDOW: usize = 60;
/// Values remembered per field.
const SLOTS: usize = 4;

/// One value's measured cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AbSample {
    /// The value measured.
    pub value: AbValue,
    /// Median GPU frame time (ms; 0 without GPU timestamps).
    pub gpu_ms: f32,
    /// Median CPU frame time (ms).
    pub cpu_ms: f32,
}

/// A measurement under way.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Measuring {
    field: usize,
    value: AbValue,
}

/// Per-field samples and the measurement under way.
#[derive(Debug, Default)]
pub(crate) struct Meter {
    samples: Vec<[Option<AbSample>; SLOTS]>,
    measuring: Option<Measuring>,
    frames_since_change: u32,
}

impl Meter {
    /// Room for `fields` fields (grows only when the registry did).
    pub(crate) fn ensure(&mut self, fields: usize) {
        if self.samples.len() < fields {
            self.samples.resize(fields, [None; SLOTS]);
        }
    }

    /// `field` changed from `old` to `new` this frame.
    pub(crate) fn changed(
        &mut self,
        field: usize,
        old: Option<AbValue>,
        new: AbValue,
        history: &FrameHistory,
    ) {
        self.ensure(field + 1);
        if let Some(old) = old
            && self.frames_since_change >= SETTLE_FRAMES + WINDOW as u32
        {
            self.record(field, old, history);
        }
        self.measuring = Some(Measuring { field, value: new });
        self.frames_since_change = 0;
    }

    /// A frame was recorded into `history`.
    pub(crate) fn on_frame(&mut self, history: &FrameHistory) {
        self.frames_since_change = self.frames_since_change.saturating_add(1);
        if self.frames_since_change >= SETTLE_FRAMES + WINDOW as u32
            && let Some(m) = self.measuring.take()
        {
            self.record(m.field, m.value, history);
        }
    }

    /// `(field, frames left)` of the measurement under way.
    pub(crate) fn progress(&self) -> Option<(usize, u32)> {
        self.measuring.map(|m| {
            (
                m.field,
                (SETTLE_FRAMES + WINDOW as u32).saturating_sub(self.frames_since_change),
            )
        })
    }

    /// `field`'s samples, oldest first.
    pub(crate) fn samples(&self, field: usize) -> impl Iterator<Item = &AbSample> {
        self.samples.get(field).into_iter().flatten().flatten()
    }

    /// The sample of `value` for `field`.
    pub(crate) fn sample(&self, field: usize, value: AbValue) -> Option<&AbSample> {
        self.samples(field).find(|s| s.value == value)
    }

    fn record(&mut self, field: usize, value: AbValue, history: &FrameHistory) {
        let Some((gpu_ms, cpu_ms)) = history.p50_last(WINDOW) else {
            return;
        };
        self.ensure(field + 1);
        let slots = &mut self.samples[field];
        // Drop this value's old sample, keep the rest in order, append.
        let mut kept = [None; SLOTS];
        let mut n = 0;
        for s in slots.iter().flatten().filter(|s| s.value != value) {
            kept[n] = Some(*s);
            n += 1;
        }
        if n == SLOTS {
            kept.rotate_left(1);
            n -= 1;
        }
        kept[n] = Some(AbSample {
            value,
            gpu_ms,
            cpu_ms,
        });
        *slots = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{CpuStages, FrameRecord};

    fn frames(h: &mut FrameHistory, m: &mut Meter, n: u32, gpu: f32) {
        for _ in 0..n {
            let r = FrameRecord {
                interval: 16.0,
                cpu: 1.0,
                gpu,
            };
            h.push(r, &CpuStages::default(), 0.0);
            m.on_frame(h);
        }
    }

    #[test]
    fn measures_both_sides_of_a_flip() {
        let mut h = FrameHistory::default();
        let mut m = Meter::default();
        m.ensure(2);
        let settled = SETTLE_FRAMES + WINDOW as u32;
        frames(&mut h, &mut m, settled, 4.0);
        m.changed(1, Some(AbValue::Bool(true)), AbValue::Bool(false), &h);
        assert_eq!(
            m.sample(1, AbValue::Bool(true)).map(|s| s.gpu_ms),
            Some(4.0)
        );
        // The settle frames still carry the old cost; they are skipped.
        frames(&mut h, &mut m, SETTLE_FRAMES, 4.0);
        assert_eq!(m.progress(), Some((1, WINDOW as u32)));
        frames(&mut h, &mut m, WINDOW as u32, 2.5);
        assert_eq!(m.progress(), None);
        assert_eq!(
            m.sample(1, AbValue::Bool(false)).map(|s| s.gpu_ms),
            Some(2.5)
        );
        // A change before the window settles records no stale old value.
        m.changed(1, Some(AbValue::Bool(false)), AbValue::Bool(true), &h);
        m.changed(1, Some(AbValue::Bool(true)), AbValue::Bool(false), &h);
        assert_eq!(
            m.sample(1, AbValue::Bool(true)).map(|s| s.gpu_ms),
            Some(4.0)
        );
        assert_eq!(m.samples(0).count(), 0);
    }

    #[test]
    fn keeps_the_last_values_per_field() {
        let mut h = FrameHistory::default();
        let mut m = Meter::default();
        let settled = SETTLE_FRAMES + WINDOW as u32;
        for i in 0..6 {
            m.changed(0, None, AbValue::Index(i), &h);
            frames(&mut h, &mut m, settled, i as f32);
        }
        let v: Vec<AbValue> = m.samples(0).map(|s| s.value).collect();
        assert_eq!(
            v,
            [2, 3, 4, 5].map(AbValue::Index).to_vec(),
            "the oldest drop out"
        );
    }
}
