//! Step-time statistics and resting quality.

use glam::DVec3;

use glam::{Quat, Vec3};

use crate::scene;

/// One brick's state as the bench reads it after a step.
#[derive(Debug, Clone, Copy, Default)]
pub struct BodyState {
    /// Centre (metres).
    pub position: DVec3,
    /// Rotation.
    pub rotation: Quat,
    /// Linear velocity (m/s).
    pub velocity: Vec3,
    /// Angular velocity (rad/s).
    pub angular_velocity: Vec3,
    /// Awake (simulated) rather than asleep.
    pub awake: bool,
}

/// Steps of the falling phase (the first 5 s).
pub const FALL_STEPS: usize = 600;
/// Step (10 s) from which resting quality is observed.
pub const REST_FROM: u32 = 1200;
/// A brick moves if a point on it moves faster than this (m/s).
const MOVING: f32 = 1e-3;
/// A brick's half diagonal (m): angular speed times this bounds the speed
/// of its corners.
const HALF_DIAGONAL: f32 = 0.306;
/// A brick counts as resting over the observation window if it ends
/// within this distance (m) of where it was at 10 s.
const RESTING_DRIFT: f64 = 0.01;

/// One run's measurements.
pub struct Run {
    step_s: Vec<f64>,
    /// At 10 s: positions, and how many bricks move, sleep, fell through.
    at_rest_from: Vec<DVec3>,
    moving: usize,
    asleep: usize,
    fell: usize,
    /// Per brick over the window: sum of positions, of squared positions,
    /// of squared speeds, and the sample count.
    sum_p: Vec<DVec3>,
    sum_p2: Vec<f64>,
    sum_v2: Vec<f64>,
    samples: u32,
}

fn moving(s: &BodyState) -> bool {
    s.velocity.length() > MOVING || s.angular_velocity.length() * HALF_DIAGONAL > MOVING
}

impl Run {
    /// Room for `steps` steps.
    pub fn new(steps: u32) -> Self {
        Self {
            step_s: Vec::with_capacity(steps as usize),
            at_rest_from: Vec::new(),
            moving: 0,
            asleep: 0,
            fell: 0,
            sum_p: Vec::new(),
            sum_p2: Vec::new(),
            sum_v2: Vec::new(),
            samples: 0,
        }
    }

    /// One step's wall time (seconds).
    pub fn record(&mut self, step: f64) {
        self.step_s.push(step);
    }

    /// Every step's wall time (seconds), in order.
    pub fn steps(&self) -> &[f64] {
        &self.step_s
    }

    /// States after step `step` (counting from 1), from [`REST_FROM`] on.
    pub fn observe(&mut self, step: u32, states: &[BodyState]) {
        if step == REST_FROM {
            self.at_rest_from = states.iter().map(|s| s.position).collect();
            self.moving = states.iter().filter(|s| moving(s)).count();
            self.asleep = states.iter().filter(|s| !s.awake).count();
            self.fell = states
                .iter()
                .filter(|s| scene::fell_through(s.position))
                .count();
            self.sum_p = vec![DVec3::ZERO; states.len()];
            self.sum_p2 = vec![0.0; states.len()];
            self.sum_v2 = vec![0.0; states.len()];
            return;
        }
        for (i, s) in states.iter().enumerate() {
            self.sum_p[i] += s.position;
            self.sum_p2[i] += s.position.length_squared();
            self.sum_v2[i] += s.velocity.length_squared() as f64;
        }
        self.samples += 1;
    }

    fn phase(&self, range: std::ops::Range<usize>) -> String {
        let range = range.start.min(self.step_s.len())..range.end.min(self.step_s.len());
        let mut t: Vec<f64> = self.step_s[range].to_vec();
        if t.is_empty() {
            return "null".into();
        }
        let sum: f64 = t.iter().sum();
        t.sort_by(f64::total_cmp);
        let p50 = t[t.len() / 2];
        let p99 = t[((t.len() as f64 * 0.99).ceil() as usize).min(t.len()) - 1];
        // A spike: a step over four times the phase's median.
        let spikes = t.iter().filter(|&&x| x > 4.0 * p50).count();
        format!(
            "{{\"mean_ms\":{:.4},\"p50_ms\":{:.4},\"p99_ms\":{:.4},\"max_ms\":{:.4},\"spikes\":{spikes}}}",
            sum / t.len() as f64 * 1e3,
            p50 * 1e3,
            p99 * 1e3,
            t[t.len() - 1] * 1e3,
        )
    }

    /// The run as JSON fields (no braces), with the final states.
    pub fn json(&self, last: &[BodyState], start: &[scene::BrickInit]) -> String {
        let n = self.samples.max(1) as f64;
        let (mut resting, mut pos2, mut v2) = (0usize, 0.0, 0.0);
        if !self.at_rest_from.is_empty() {
            for (i, s) in last.iter().enumerate() {
                let drift = s.position.distance(self.at_rest_from[i]);
                if drift >= RESTING_DRIFT || scene::fell_through(s.position) {
                    continue;
                }
                resting += 1;
                let mean = self.sum_p[i] / n;
                pos2 += (self.sum_p2[i] / n - mean.length_squared()).max(0.0);
                v2 += self.sum_v2[i] / n;
            }
        }
        let r = resting.max(1) as f64;
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for s in last {
            let words = [
                s.position.x.to_bits(),
                s.position.y.to_bits(),
                s.position.z.to_bits(),
                s.rotation.x.to_bits() as u64,
                s.rotation.y.to_bits() as u64,
                s.rotation.z.to_bits() as u64,
                s.rotation.w.to_bits() as u64,
            ];
            for w in words {
                h = (h ^ w).wrapping_mul(0x0100_0000_01b3);
            }
        }
        let total: f64 = self.step_s.iter().sum();
        let travel: Vec<f64> = last
            .iter()
            .zip(start)
            .map(|(s, b)| (s.position - b.position).with_y(0.0).length())
            .collect();
        let mean_travel = travel.iter().sum::<f64>() / travel.len().max(1) as f64;
        let max_travel = travel.iter().copied().fold(0.0, f64::max);
        format!(
            "\"steps\":{},\"total_s\":{:.3},\"fall\":{},\"settle\":{},\"at10s_moving\":{},\"at10s_asleep\":{},\"at10s_fell_through\":{},\"resting\":{},\"rest_rms_pos_mm\":{:.4},\"rest_rms_speed_mm_s\":{:.4},\"final_awake\":{},\"mean_travel_m\":{:.3},\"max_travel_m\":{:.3},\"final_hash\":\"{:016x}\"",
            self.step_s.len(),
            total,
            self.phase(0..FALL_STEPS),
            self.phase(FALL_STEPS..self.step_s.len()),
            self.moving,
            self.asleep,
            self.fell,
            resting,
            (pos2 / r).sqrt() * 1e3,
            (v2 / r).sqrt() * 1e3,
            last.iter().filter(|s| s.awake).count(),
            mean_travel,
            max_travel,
            h
        )
    }
}
