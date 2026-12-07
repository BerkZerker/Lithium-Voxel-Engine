//! Main-thread and worker timings of the engine (`--audio-report`, the
//! bench summary).

/// A fixed ring of millisecond samples with percentiles (preallocated: no
/// allocation per sample).
#[derive(Debug, Clone)]
pub struct Samples {
    ring: Vec<f32>,
    next: usize,
    filled: usize,
    scratch: Vec<f32>,
}

/// Samples kept.
const RING: usize = 4096;

impl Default for Samples {
    fn default() -> Self {
        Self {
            ring: vec![0.0; RING],
            next: 0,
            filled: 0,
            scratch: Vec::with_capacity(RING),
        }
    }
}

/// Percentiles of a [`Samples`] ring.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Summary {
    /// Samples summarised.
    pub n: usize,
    /// Mean.
    pub mean: f32,
    /// Median.
    pub p50: f32,
    /// 99th percentile.
    pub p99: f32,
    /// Largest.
    pub max: f32,
}

impl Samples {
    /// Add one sample.
    pub fn push(&mut self, v: f32) {
        self.ring[self.next] = v;
        self.next = (self.next + 1) % RING;
        self.filled = (self.filled + 1).min(RING);
    }

    /// Mean, median, p99 and max of the kept samples (sorts a scratch
    /// copy; call for reports, not per frame).
    pub fn summary(&mut self) -> Summary {
        if self.filled == 0 {
            return Summary::default();
        }
        self.scratch.clear();
        self.scratch.extend_from_slice(&self.ring[..self.filled]);
        self.scratch.sort_by(f32::total_cmp);
        let n = self.scratch.len();
        let at = |q: f32| self.scratch[((n - 1) as f32 * q).round() as usize];
        Summary {
            n,
            mean: self.scratch.iter().sum::<f32>() / n as f32,
            p50: at(0.5),
            p99: at(0.99),
            max: self.scratch[n - 1],
        }
    }
}

/// The engine's timings.
#[derive(Debug, Clone, Default)]
pub struct Timings {
    /// Main-thread ms per update (everything).
    pub main: Samples,
    /// Of which the sound map (streaming scan and journal patches).
    pub map: Samples,
    /// Of which the aggregation.
    pub aggregate: Samples,
    /// Of which the parameter push to the backend.
    pub push: Samples,
    /// Acoustic ray time per acoustics update (wall ms on the ray pool).
    pub rays: Samples,
    /// Rays traced per acoustics update.
    pub ray_count: Samples,
    /// CPU ms per ray (summed over the pool's threads).
    pub per_ray_us: Samples,
}
