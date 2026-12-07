//! A band of noise at a level: the fallback voice and the stand-in for a
//! category whose own voice is not built yet.

use std::sync::Arc;

use super::dsp::{Colour, Filter, Mode, NoiseSource};
use crate::voice::{Smooth, StereoFrame, Voice, VoiceControls};

/// Pink noise through a band-pass at a fixed centre.
pub struct NoiseBed {
    controls: Arc<VoiceControls>,
    noise: NoiseSource,
    band: Filter,
    level: Smooth,
}

impl NoiseBed {
    /// A bed at `centre` Hz with `q`.
    pub fn new(controls: Arc<VoiceControls>, seed: u32, centre: f32, q: f32) -> Self {
        Self {
            controls,
            noise: NoiseSource::new(Colour::Pink, seed as u64),
            band: Filter::new(Mode::Band, centre, q),
            level: Smooth::new(0.0, 0.1, 48_000.0),
        }
    }
}

impl Voice for NoiseBed {
    fn set_sample_rate(&mut self, rate: f32) {
        self.band.set_sample_rate(rate);
        self.noise.set_sample_rate(rate);
        self.level.set_time(0.1, rate);
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let target = self.controls.level();
        if target <= 0.0 && self.level.value < 1e-5 {
            return;
        }
        for o in out.iter_mut() {
            let l = self.level.next(target);
            let x = self.band.tick(self.noise.sample()) * l;
            *o += StereoFrame::new(x, x);
        }
    }
}
