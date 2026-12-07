//! First-run calibration: once the view has streamed in, the wall-clock
//! mean of [`CALIBRATION_FRAMES`] interactive frames is compared with the
//! preset's frame budget; over it, the preset steps down to the next
//! cheaper one and the measurement repeats, at most [`MAX_STEP_DOWNS`]
//! times. Then the result is saved and calibration never runs again on this
//! GPU. A stall ([`STALL_MS`]) or a pipeline build
//! ([`Calibrator::interrupt`]) restarts the round, so compile time never
//! steps a machine down.

/// Frames per measurement.
pub const CALIBRATION_FRAMES: usize = 120;

/// Frames skipped after the view has streamed in and after every step
/// down (pipelines, history and clocks settle).
pub const CALIBRATION_WARMUP_FRAMES: usize = 30;

/// Most step-downs in one calibration.
pub const MAX_STEP_DOWNS: u32 = 2;

/// A frame longer than this is a stall (a pipeline build, Metal's compiler
/// retrying a kernel, a hitch), not the preset's cost: it restarts the
/// round's warm-up instead of being measured.
pub const STALL_MS: f32 = 250.0;

/// A mean this much over the budget steps down (noise margin).
pub const BUDGET_TOLERANCE: f32 = 1.15;

/// What a frame did to the calibration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Calibration {
    /// Still measuring (or waiting for the view to stream in).
    Measuring,
    /// The mean frame time was over budget: switch to the next cheaper
    /// preset and call [`Calibrator::restart`] with its budget.
    StepDown {
        /// The measured mean frame interval, ms.
        mean_ms: f32,
    },
    /// Finished: within budget, or out of step-downs, or no cheaper
    /// preset left. Save the settings.
    Done {
        /// The last measured mean frame interval, ms.
        mean_ms: f32,
        /// How many times the preset stepped down.
        step_downs: u32,
    },
}

/// The calibration state of one session.
#[derive(Debug, Clone)]
pub struct Calibrator {
    budget_ms: f32,
    warmup: usize,
    samples: Vec<f32>,
    step_downs: u32,
    finished: bool,
}

impl Calibrator {
    /// Start measuring against `budget_ms`.
    pub fn new(budget_ms: f32) -> Self {
        Self {
            budget_ms,
            warmup: CALIBRATION_WARMUP_FRAMES,
            samples: Vec::with_capacity(CALIBRATION_FRAMES),
            step_downs: 0,
            finished: false,
        }
    }

    /// After a step down: measure again against the new preset's budget.
    pub fn restart(&mut self, budget_ms: f32) {
        self.budget_ms = budget_ms;
        self.warmup = CALIBRATION_WARMUP_FRAMES;
        self.samples.clear();
    }

    /// Drop this round's samples and warm up again: the renderer built
    /// pipelines (or something else stalled), so the frames so far say
    /// nothing about the preset.
    pub fn interrupt(&mut self) {
        if !self.finished {
            self.warmup = CALIBRATION_WARMUP_FRAMES;
            self.samples.clear();
        }
    }

    /// The budget being measured against.
    pub fn budget_ms(&self) -> f32 {
        self.budget_ms
    }

    /// Frames measured so far in this round.
    pub fn progress(&self) -> usize {
        self.samples.len()
    }

    /// Record one frame of `interval_ms`; `ready` is false while the view
    /// is still streaming in (those frames are not measured), and
    /// `can_step_down` says whether a cheaper preset exists.
    pub fn frame(&mut self, interval_ms: f32, ready: bool, can_step_down: bool) -> Calibration {
        if self.finished || !ready {
            return Calibration::Measuring;
        }
        if interval_ms > STALL_MS {
            self.interrupt();
            return Calibration::Measuring;
        }
        if self.warmup > 0 {
            self.warmup -= 1;
            return Calibration::Measuring;
        }
        self.samples.push(interval_ms);
        if self.samples.len() < CALIBRATION_FRAMES {
            return Calibration::Measuring;
        }
        let mean_ms = self.samples.iter().sum::<f32>() / self.samples.len() as f32;
        if mean_ms > self.budget_ms * BUDGET_TOLERANCE
            && can_step_down
            && self.step_downs < MAX_STEP_DOWNS
        {
            self.step_downs += 1;
            return Calibration::StepDown { mean_ms };
        }
        self.finished = true;
        Calibration::Done {
            mean_ms,
            step_downs: self.step_downs,
        }
    }
}
