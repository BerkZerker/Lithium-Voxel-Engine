//! An ambience voice from a sample set: loops the set's files at the
//! level the category's layer sets, crossfading (equal power) from one
//! file into the next, or, with `pick = "layers"`, plays every file at
//! once and crossfades between them by one of the layer's parameters
//! (light wind to gale, trickle to torrent). Each emitter starts at a
//! seeded file and offset with a seeded pitch, so the four quadrant
//! emitters of a category never play in phase. Nothing is allocated while
//! rendering.

use std::sync::Arc;

use crate::sample_set::{LoadedSet, MAX_LAYERS, Pick};
use crate::samples::SampleBank;
use crate::voice::{Smooth, StereoFrame, Voice, VoiceControls, VoiceRng};

/// One read position in a file.
#[derive(Debug, Clone, Copy)]
struct Head {
    /// Bank index.
    sample: usize,
    /// Position in source frames.
    pos: f32,
}

/// A looping lane: a current head and, while crossfading, the next.
#[derive(Debug, Clone)]
struct Lane {
    /// Bank indices this lane cycles through (one file for a layer).
    files: Vec<usize>,
    cur: Head,
    next: Option<Head>,
    /// Crossfade progress 0..1.
    fade: f32,
    /// Index into `files` of the current head.
    at: usize,
    weight: Smooth,
}

/// A looping sample voice (see the module docs).
pub struct SampleLoop {
    controls: Arc<VoiceControls>,
    bank: Arc<SampleBank>,
    lanes: Vec<Lane>,
    pick: Pick,
    gain: f32,
    pitch: f32,
    crossfade_s: f32,
    layer_param: usize,
    layer_range: [f32; 2],
    level: Smooth,
    rng: VoiceRng,
    rate: f32,
}

impl SampleLoop {
    /// A voice looping `set` (files in `bank`), seeded by `seed`.
    pub fn new(
        controls: Arc<VoiceControls>,
        seed: u32,
        bank: Arc<SampleBank>,
        set: &LoadedSet,
    ) -> Self {
        let mut rng = VoiceRng::new(seed);
        let start = |sample: usize, rng: &mut VoiceRng| Head {
            sample,
            pos: rng.unit() * bank.get(sample).map_or(0, |s| s.frames.len()) as f32 * 0.9,
        };
        let lanes: Vec<Lane> = if set.set.pick == Pick::Layers {
            set.ids
                .iter()
                .take(MAX_LAYERS)
                .map(|&i| Lane {
                    files: vec![i],
                    cur: start(i, &mut rng),
                    next: None,
                    fade: 0.0,
                    at: 0,
                    weight: Smooth::new(0.0, 0.3, 48_000.0),
                })
                .collect()
        } else {
            let at = ((rng.unit() * set.ids.len() as f32) as usize).min(set.ids.len() - 1);
            vec![Lane {
                files: set.ids.clone(),
                cur: start(set.ids[at], &mut rng),
                next: None,
                fade: 0.0,
                at,
                weight: Smooth::new(1.0, 0.3, 48_000.0),
            }]
        };
        let pitch = 1.0 + set.set.pitch_jitter * rng.signed();
        Self {
            controls,
            bank,
            lanes,
            pick: set.set.pick,
            gain: 10f32.powf(set.set.gain_db / 20.0),
            pitch,
            crossfade_s: set.set.crossfade_s,
            layer_param: set.set.layer_param.unwrap_or(0),
            layer_range: set.set.layer_range,
            level: Smooth::new(0.0, 0.15, 48_000.0),
            rng,
            rate: 48_000.0,
        }
    }

    /// Layer `k`'s weight for parameter value `v`: triangles over the
    /// files' positions in `layer_range`, equal power.
    fn layer_target(&self, k: usize, v: f32) -> f32 {
        let n = self.lanes.len();
        if n <= 1 {
            return 1.0;
        }
        let [lo, hi] = self.layer_range;
        let x = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * (n - 1) as f32;
        (1.0 - (x - k as f32).abs()).max(0.0).sqrt()
    }
}

/// The file of a lane after `at`: shuffle never picks the same file
/// twice in a row (with two or more).
fn next_index(pick: Pick, at: usize, n: usize, rng: &mut VoiceRng) -> usize {
    match pick {
        _ if n <= 1 => 0,
        Pick::RoundRobin | Pick::Strength | Pick::Layers => (at + 1) % n,
        Pick::Random => ((rng.unit() * n as f32) as usize).min(n - 1),
        Pick::Shuffle => {
            let j = ((rng.unit() * (n - 1) as f32) as usize).min(n - 2);
            if j >= at { j + 1 } else { j }
        }
    }
}

impl Voice for SampleLoop {
    fn set_sample_rate(&mut self, rate: f32) {
        self.rate = rate;
        self.level.set_time(0.15, rate);
        for l in &mut self.lanes {
            l.weight.set_time(0.3, rate);
        }
    }

    fn render(&mut self, out: &mut [StereoFrame]) {
        let target = self.controls.level();
        if target <= 0.0 && self.level.value < 1e-5 {
            return;
        }
        let param = self.controls.param(self.layer_param);
        let layered = self.pick == Pick::Layers;
        let targets: [f32; MAX_LAYERS] = std::array::from_fn(|k| {
            if layered {
                self.layer_target(k, param)
            } else {
                1.0
            }
        });
        let bank = &*self.bank;
        for o in out.iter_mut() {
            let lvl = self.level.next(target) * self.gain;
            let mut y = 0.0;
            for (k, lane) in self.lanes.iter_mut().enumerate() {
                let w = lane.weight.next(targets[k]);
                let Some(cur) = bank.get(lane.cur.sample) else {
                    continue;
                };
                let step = cur.rate as f32 / self.rate * self.pitch;
                let len = cur.frames.len() as f32;
                // Crossfade length in source frames, at most a third of
                // the file.
                let xf = (self.crossfade_s * cur.rate as f32).min(len / 3.0).max(1.0);
                if lane.next.is_none() && lane.cur.pos >= len - xf {
                    lane.at = next_index(self.pick, lane.at, lane.files.len(), &mut self.rng);
                    lane.next = Some(Head {
                        sample: lane.files[lane.at],
                        pos: 0.0,
                    });
                    lane.fade = 0.0;
                }
                let mut v = cur.at(lane.cur.pos);
                lane.cur.pos += step;
                if let Some(next) = lane.next.as_mut() {
                    let t = lane.fade.min(1.0) * std::f32::consts::FRAC_PI_2;
                    let ns = bank.get(next.sample);
                    v = v * t.cos() + ns.map_or(0.0, |s| s.at(next.pos)) * t.sin();
                    next.pos += ns.map_or(step, |s| s.rate as f32 / self.rate * self.pitch);
                    lane.fade += step / xf;
                    if lane.fade >= 1.0 {
                        lane.cur = *next;
                        lane.next = None;
                    }
                }
                y += v * w;
            }
            let x = y * lvl;
            *o += StereoFrame::new(x, x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample_set::SampleSet;
    use crate::samples::Sample;

    /// A bank of `n` files, file `k` a constant `(k + 1) / 10` (so the
    /// output tells which file plays), one second at 1 kHz.
    fn bank(n: usize) -> (Arc<SampleBank>, LoadedSet) {
        let mut b = SampleBank::new();
        let mut set = SampleSet::new(&[]);
        for k in 0..n {
            let file = format!("f{k}");
            b.insert(Sample {
                file: file.clone(),
                frames: vec![(3276.8 * (k + 1) as f32) as i16; 1000],
                rate: 1000,
            });
            set.files.push(file);
        }
        set.looped = true;
        set.crossfade_s = 0.1;
        (
            Arc::new(b),
            LoadedSet {
                name: "t".into(),
                set,
                ids: (0..n).collect(),
                longest_s: 1.0,
            },
        )
    }

    fn render(v: &mut SampleLoop, seconds: f32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut buf = vec![StereoFrame::ZERO; 100];
        for _ in 0..(seconds * 10.0) as usize {
            buf.fill(StereoFrame::ZERO);
            v.render(&mut buf);
            out.extend(buf.iter().map(|f| f.left));
        }
        out
    }

    #[test]
    fn a_loop_runs_through_its_files_without_gaps() {
        let (b, set) = bank(3);
        let c = VoiceControls::new();
        let mut v = SampleLoop::new(c.clone(), 1, b, &set);
        v.set_sample_rate(1000.0);
        assert!(render(&mut v, 0.5).iter().all(|&x| x == 0.0), "silent at 0");
        c.set_level(1.0);
        let out = render(&mut v, 10.0);
        // Never silent once the level rose; every file heard alone.
        assert!(out[500..].iter().all(|&x| x > 0.05), "a gap");
        for k in 1..=3 {
            let want = 0.1 * k as f32;
            assert!(
                out[500..].iter().any(|&x| (x - want).abs() < 0.005),
                "file {k} never played alone"
            );
        }
    }

    #[test]
    fn layers_follow_their_parameter() {
        let (b, mut set) = bank(2);
        set.set.pick = Pick::Layers;
        set.set.layer_param = Some(1);
        let c = VoiceControls::new();
        let mut v = SampleLoop::new(c.clone(), 3, b, &set);
        v.set_sample_rate(1000.0);
        c.set_level(1.0);
        c.set_param(1, 0.0);
        let low = render(&mut v, 3.0);
        c.set_param(1, 1.0);
        let high = render(&mut v, 3.0);
        assert!((low[2900] - 0.1).abs() < 0.01, "{}", low[2900]);
        assert!((high[2900] - 0.2).abs() < 0.01, "{}", high[2900]);
    }
}
