//! The music state machine: silence, a track picked and started, its
//! fade-in and fade-out, silence again. Pure arithmetic on real seconds
//! (`docs/systems/audio-math.md` §10); the service starts and stops the
//! backend at the cues it returns.

use lithium_core::hash::hash_u32;

use super::config::MusicConfig;

/// What the service must do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    /// Start track `i` and report its length with [`Playlist::started`]
    /// (or [`Playlist::failed`]).
    Start(usize),
    /// Stop the track now (its fade-out is over).
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    /// Silent, this many seconds to go.
    Gap(f32),
    /// Asked to start track `i`; the answer is awaited.
    Loading(usize),
    /// Playing track `track`, `t` seconds in, `len` long.
    Playing { track: usize, t: f32, len: f32 },
}

/// The picker and clock (see the module docs).
#[derive(Debug, Clone)]
pub struct Playlist {
    first_delay_s: f32,
    gap_s: [f32; 2],
    fade_in_s: f32,
    fade_out_s: f32,
    weights: Vec<f32>,
    broken: Vec<bool>,
    last: Option<usize>,
    seed: u32,
    draws: u32,
    phase: Phase,
}

impl Playlist {
    /// A playlist of `cfg`'s tracks, silent for `first_delay_s` first.
    pub fn new(cfg: &MusicConfig, seed: u32) -> Self {
        Self {
            first_delay_s: cfg.first_delay_s,
            gap_s: cfg.gap_s,
            fade_in_s: cfg.fade_in_s,
            fade_out_s: cfg.fade_out_s,
            weights: cfg.tracks.iter().map(|t| t.weight).collect(),
            broken: vec![false; cfg.tracks.len()],
            last: None,
            seed,
            draws: 0,
            phase: Phase::Gap(cfg.first_delay_s),
        }
    }

    fn unit(&mut self) -> f32 {
        self.draws += 1;
        let h = hash_u32(self.seed ^ self.draws.wrapping_mul(0x9E37_79B9));
        h as f32 / u32::MAX as f32
    }

    fn gap(&mut self) -> f32 {
        let u = self.unit();
        self.gap_s[0] + (self.gap_s[1] - self.gap_s[0]) * u
    }

    /// The next track: by weight among those that play, never the one
    /// just played unless it is the only one. `None` with nothing left.
    fn pick(&mut self) -> Option<usize> {
        let usable =
            |s: &Self, i: usize| !s.broken[i] && (s.last != Some(i) || s.usable_count() == 1);
        let total: f32 = (0..self.weights.len())
            .filter(|&i| usable(self, i))
            .map(|i| self.weights[i])
            .sum();
        if total <= 0.0 {
            return None;
        }
        let mut u = self.unit() * total;
        let mut chosen = None;
        for i in (0..self.weights.len()).filter(|&i| usable(self, i)) {
            chosen = Some(i);
            u -= self.weights[i];
            if u < 0.0 {
                break;
            }
        }
        chosen
    }

    fn usable_count(&self) -> usize {
        self.broken.iter().filter(|b| !**b).count()
    }

    /// Advance `dt` real seconds; a cue when the service must act.
    pub fn step(&mut self, dt: f32) -> Option<Cue> {
        match self.phase {
            Phase::Gap(left) => {
                let left = left - dt;
                if left > 0.0 {
                    self.phase = Phase::Gap(left);
                    return None;
                }
                match self.pick() {
                    Some(i) => {
                        self.phase = Phase::Loading(i);
                        Some(Cue::Start(i))
                    }
                    None => {
                        // Nothing plays: look again after a long gap.
                        self.phase = Phase::Gap(self.gap_s[1].max(10.0));
                        None
                    }
                }
            }
            Phase::Loading(_) => None,
            Phase::Playing { track, t, len } => {
                let t = t + dt;
                if t >= len {
                    self.last = Some(track);
                    self.phase = Phase::Gap(self.gap());
                    return Some(Cue::Stop);
                }
                self.phase = Phase::Playing { track, t, len };
                None
            }
        }
    }

    /// The requested track started and lasts `len_s` seconds.
    pub fn started(&mut self, len_s: f32) {
        if let Phase::Loading(track) = self.phase {
            self.phase = Phase::Playing {
                track,
                t: 0.0,
                len: len_s.max(0.1),
            };
        }
    }

    /// The requested track could not be played: not picked again.
    pub fn failed(&mut self) {
        if let Phase::Loading(track) = self.phase {
            self.broken[track] = true;
            self.last = Some(track);
            self.phase = Phase::Gap(1.0);
        }
    }

    /// The backend stopped the track by itself (a stream that ended or
    /// died): silence follows.
    pub fn ended(&mut self) {
        if let Phase::Playing { track, .. } = self.phase {
            self.last = Some(track);
            self.phase = Phase::Gap(self.gap());
        }
    }

    /// The track playing, if any.
    pub fn playing(&self) -> Option<usize> {
        match self.phase {
            Phase::Playing { track, .. } => Some(track),
            _ => None,
        }
    }

    /// Whether the clock is in a silence.
    pub fn in_gap(&self) -> bool {
        matches!(self.phase, Phase::Gap(_))
    }

    /// Seconds into the playing track.
    pub fn position_s(&self) -> Option<f32> {
        match self.phase {
            Phase::Playing { t, .. } => Some(t),
            _ => None,
        }
    }

    /// The fade gain, 0 to 1: a raised cosine in over `fade_in_s` and out
    /// over the last `fade_out_s` (both shrunk to fit a short track).
    pub fn fade(&self) -> f32 {
        let Phase::Playing { t, len, .. } = self.phase else {
            return 0.0;
        };
        let (fi, fo) = fit_fades(self.fade_in_s, self.fade_out_s, len);
        ramp(t, fi) * ramp(len - t, fo)
    }

    /// The configured first silence, seconds.
    pub fn first_delay_s(&self) -> f32 {
        self.first_delay_s
    }
}

/// The two fades shrunk together so they never overlap.
fn fit_fades(fade_in: f32, fade_out: f32, len: f32) -> (f32, f32) {
    let sum = fade_in + fade_out;
    if sum > len && sum > 0.0 {
        let k = len / sum;
        (fade_in * k, fade_out * k)
    } else {
        (fade_in, fade_out)
    }
}

/// 0 at `x <= 0`, 1 at `x >= span`, a raised cosine between.
fn ramp(x: f32, span: f32) -> f32 {
    if span <= 0.0 {
        return if x > 0.0 { 1.0 } else { 0.0 };
    }
    let u = (x / span).clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f32::consts::PI * u).cos()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::music::config::Track;

    fn cfg(n: usize) -> MusicConfig {
        MusicConfig {
            first_delay_s: 2.0,
            gap_s: [5.0, 10.0],
            fade_in_s: 3.0,
            fade_out_s: 4.0,
            tracks: (0..n)
                .map(|i| Track {
                    name: format!("t{i}"),
                    file: format!("t{i}.ogg"),
                    gain_db: 0.0,
                    weight: 1.0,
                })
                .collect(),
            ..MusicConfig::default()
        }
    }

    /// Run `seconds`, answering every start with a `len`-second track;
    /// the cues in order with their time.
    fn run(p: &mut Playlist, seconds: f32, len: f32) -> Vec<(f32, Cue)> {
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            if let Some(c) = p.step(0.1) {
                if let Cue::Start(_) = c {
                    p.started(len);
                }
                out.push((t, c));
            }
            t += 0.1;
        }
        out
    }

    #[test]
    fn silent_first_then_a_track_then_a_gap_then_another() {
        let mut p = Playlist::new(&cfg(2), 1);
        assert_eq!(p.fade(), 0.0);
        let cues = run(&mut p, 80.0, 20.0);
        assert!(matches!(cues[0], (t, Cue::Start(_)) if (1.8..2.3).contains(&t)));
        assert_eq!(cues[1].1, Cue::Stop);
        assert!((cues[1].0 - cues[0].0 - 20.0).abs() < 0.3);
        // A gap of 5 to 10 s, then the next start.
        let gap = cues[2].0 - cues[1].0;
        assert!((4.8..10.3).contains(&gap), "{gap}");
        assert!(cues.len() >= 5, "{cues:?}");
    }

    #[test]
    fn it_never_repeats_a_track_unless_it_is_the_only_one() {
        let mut p = Playlist::new(&cfg(3), 9);
        let starts: Vec<usize> = run(&mut p, 600.0, 10.0)
            .into_iter()
            .filter_map(|(_, c)| if let Cue::Start(i) = c { Some(i) } else { None })
            .collect();
        assert!(starts.len() > 20);
        assert!(starts.windows(2).all(|w| w[0] != w[1]), "{starts:?}");
        assert!(starts.contains(&0) && starts.contains(&1) && starts.contains(&2));
        let mut one = Playlist::new(&cfg(1), 9);
        let starts = run(&mut one, 100.0, 10.0);
        assert!(
            starts
                .iter()
                .filter(|(_, c)| matches!(c, Cue::Start(0)))
                .count()
                >= 3
        );
    }

    #[test]
    fn weights_bias_the_pick() {
        let mut c = cfg(2);
        c.tracks[0].weight = 9.0;
        let mut p = Playlist::new(&c, 5);
        let starts: Vec<usize> = run(&mut p, 4000.0, 1.0)
            .into_iter()
            .filter_map(|(_, c)| if let Cue::Start(i) = c { Some(i) } else { None })
            .collect();
        // Never twice in a row, so the heavy one alternates with the
        // light one: about half and half; but with three tracks it wins.
        assert!(starts.windows(2).all(|w| w[0] != w[1]));
        let mut c3 = cfg(3);
        c3.tracks[0].weight = 20.0;
        let mut p = Playlist::new(&c3, 5);
        let starts: Vec<usize> = run(&mut p, 6000.0, 1.0)
            .into_iter()
            .filter_map(|(_, c)| if let Cue::Start(i) = c { Some(i) } else { None })
            .collect();
        let zeros = starts.iter().filter(|&&i| i == 0).count();
        assert!(
            zeros * 2 > starts.len() - zeros,
            "{zeros} of {}",
            starts.len()
        );
    }

    #[test]
    fn the_fade_rises_holds_and_falls() {
        let mut p = Playlist::new(&cfg(1), 1);
        p.step(10.0);
        p.started(30.0);
        assert!(p.fade() < 0.01);
        p.step(1.5);
        assert!((p.fade() - 0.5).abs() < 0.01, "{}", p.fade());
        p.step(3.0);
        assert!(p.fade() > 0.99);
        p.step(25.0); // 29.5 s in: 0.5 s left of a 4 s fade-out
        assert!(p.fade() < 0.2, "{}", p.fade());
        assert_eq!(p.step(10.0), Some(Cue::Stop));
        assert_eq!(p.fade(), 0.0);
    }

    #[test]
    fn a_short_track_shrinks_its_fades() {
        let mut p = Playlist::new(&cfg(1), 1);
        p.step(10.0);
        p.started(3.5);
        p.step(1.5);
        let mid = p.fade();
        assert!(mid > 0.0 && mid <= 1.0);
        assert!(p.fade() < 1.01);
    }

    #[test]
    fn a_track_that_fails_is_skipped_and_all_failing_goes_quiet() {
        let mut p = Playlist::new(&cfg(2), 3);
        let mut started = 0;
        for _ in 0..600 {
            if let Some(Cue::Start(_)) = p.step(0.5) {
                started += 1;
                p.failed();
            }
        }
        assert_eq!(started, 2, "each broken track is tried once");
        assert!(p.in_gap());
    }

    #[test]
    fn a_stream_that_ends_early_leads_to_silence() {
        let mut p = Playlist::new(&cfg(1), 1);
        p.step(10.0);
        p.started(100.0);
        assert!(p.playing().is_some());
        p.ended();
        assert!(p.playing().is_none() && p.in_gap());
    }

    #[test]
    fn no_tracks_no_cues() {
        let mut p = Playlist::new(&cfg(0), 1);
        assert!(run(&mut p, 500.0, 10.0).is_empty());
    }
}
