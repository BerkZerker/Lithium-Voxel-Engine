//! Sample sets end to end, on the capture output: no listener can check
//! them, so the tests do. A played file comes out of the mixer as itself;
//! a missing file falls back to the procedural voice; `--audio-samples
//! off` plays none; a looping set is placed like any emitter. The files
//! are generated here (a chirp); a game checks its own pack's sets.

mod common;

use std::path::PathBuf;

use common::*;
use glam::{IVec3, UVec3, Vec3};
use lithium_audio::mixer::{CaptureBackend, ListenerPose};
use lithium_audio::prelude::*;
use lithium_core::World;
use lithium_core::{
    materials::AIR,
    testutil::mat::{GLOW, STONE},
};

const RATE: u32 = 48_000;

fn capture_engine(
    w: &mut World,
    table: SoundTable,
    samples: SampleSource,
    on: bool,
) -> AudioEngine {
    AudioEngine::new(
        Box::new(CaptureBackend::capture(RATE, 0.7).expect("capture")),
        AudioSettings::default(),
        AudioContent {
            table,
            samples,
            use_samples: on,
            tools: Vec::new(),
            music: Default::default(),
        },
        &VoiceRegistry::with_builtins(),
        w,
    )
    .expect("engine")
}

/// One frame at the origin, then `seconds` of the mix (mono).
fn run(e: &mut AudioEngine, w: &World, seconds: f32, frame: &mut u64) -> Vec<f32> {
    let mut out = Vec::new();
    let frames = (seconds * 60.0).round() as usize;
    let mut buf = Vec::new();
    for _ in 0..frames {
        let inputs = AudioInputs {
            world: w,
            sim: None,
            listener: ListenerPose::default(),
            time_s: *frame as f64 / 60.0,
            dt: 1.0 / 60.0,
            hour: 12.0,
            walker: None,
        };
        e.update(&inputs);
        *frame += 1;
        buf.clear();
        e.capture_output()
            .expect("capture")
            .render((RATE / 60) as usize, &mut buf);
        out.extend(buf.chunks(2).map(|c| (c[0] + c[1]) * 0.5));
    }
    out
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// An empty world (air) around the origin.
fn open_world() -> World {
    let mut w = empty_world(UVec3::new(4, 2, 4), IVec3::new(0, -1, 0));
    paint(&mut w, |_| AIR);
    w
}

/// A test pack in a temporary directory with one generated file.
struct TempPack(PathBuf);

impl TempPack {
    /// `file` (relative) holds a 0.3 s chirp at 44.1 kHz.
    fn with_chirp(file: &str) -> (Self, Vec<f32>) {
        let dir = std::env::temp_dir().join(format!(
            "lithium-samples-{}-{}",
            std::process::id(),
            file.replace('/', "_")
        ));
        std::fs::create_dir_all(dir.join("sounds")).expect("dir");
        let n = (0.3 * 44_100.0) as usize;
        let chirp: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / 44_100.0;
                let f = 300.0 + 3000.0 * t / 0.3;
                (std::f32::consts::TAU * f * t).sin() * 0.5 * (1.0 - t / 0.3)
            })
            .collect();
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wr = hound::WavWriter::create(dir.join(file), spec).expect("wav");
        for &s in &chirp {
            wr.write_sample((s * 32767.0) as i16).expect("sample");
        }
        wr.finalize().expect("finalize");
        (Self(dir), chirp)
    }
}

impl Drop for TempPack {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CHIRP_TABLE: &str = r#"
[sample_set.chirp]
files = ["sounds/chirp.wav"]

[event.chirp.sound]
procedural = "knock"
samples = "chirp"
"#;

/// Normalised cross-correlation of `x` with `reference` (resampled from
/// 44.1 to 48 kHz), best over the lags of `x`'s first 0.2 s.
fn correlation(x: &[f32], reference: &[f32]) -> f32 {
    let ratio = 44_100.0 / RATE as f32;
    let n = (reference.len() as f32 / ratio) as usize;
    let r: Vec<f32> = (0..n)
        .map(|i| {
            let p = i as f32 * ratio;
            let k = p as usize;
            let f = p - k as f32;
            let a = reference[k];
            let b = *reference.get(k + 1).unwrap_or(&0.0);
            a + (b - a) * f
        })
        .collect();
    let rr = r.iter().map(|v| v * v).sum::<f32>().sqrt();
    let mut best = 0.0f32;
    for lag in 0..(RATE as usize / 5) {
        let Some(seg) = x.get(lag..lag + n) else {
            break;
        };
        let xx = seg.iter().map(|v| v * v).sum::<f32>().sqrt();
        if xx < 1e-6 {
            continue;
        }
        let dot: f32 = seg.iter().zip(&r).map(|(a, b)| a * b).sum();
        best = best.max(dot / (xx * rr));
    }
    best
}

#[test]
fn a_played_file_comes_out_of_the_mixer_as_itself() {
    let (pack, chirp) = TempPack::with_chirp("sounds/chirp.wav");
    let mut w = open_world();
    let table = SoundTable::from_toml(CHIRP_TABLE).expect("table");
    let mut e = capture_engine(&mut w, table, SampleSource::Dir(pack.0.clone()), true);
    let mut frame = 0;
    run(&mut e, &w, 0.2, &mut frame);
    e.emit(SoundEvent::Custom {
        name: "chirp".into(),
        position: glam::DVec3::new(0.0, 0.0, -1.0),
        gain: 1.0,
    });
    let out = run(&mut e, &w, 0.6, &mut frame);
    assert_eq!(e.recent_samples(), ["sounds/chirp.wav"]);
    let c = correlation(&out, &chirp);
    assert!(c > 0.9, "the capture matches the file at {c:.3}");
}

#[test]
fn a_missing_file_falls_back_to_the_procedural_voice() {
    let mut w = open_world();
    let dir = std::env::temp_dir().join(format!("lithium-nosamples-{}", std::process::id()));
    let table = SoundTable::from_toml(CHIRP_TABLE).expect("table");
    let mut e = capture_engine(&mut w, table, SampleSource::Dir(dir), true);
    assert!(e.samples().sets.is_empty(), "the set has no file");
    let mut frame = 0;
    e.emit(SoundEvent::Custom {
        name: "chirp".into(),
        position: glam::DVec3::new(0.0, 0.0, -1.0),
        gain: 1.0,
    });
    let out = run(&mut e, &w, 0.5, &mut frame);
    assert_eq!(e.sample_plays(), 0);
    assert_eq!(e.events_played(), 1, "the knock plays instead");
    assert!(rms(&out) > 1e-4, "the fallback is silent");
}

#[test]
fn samples_off_plays_only_procedural_voices() {
    let (pack, chirp) = TempPack::with_chirp("sounds/chirp.wav");
    let mut w = open_world();
    let table = SoundTable::from_toml(CHIRP_TABLE).expect("table");
    let mut e = capture_engine(&mut w, table, SampleSource::Dir(pack.0.clone()), false);
    let mut frame = 0;
    e.emit(SoundEvent::Custom {
        name: "chirp".into(),
        position: glam::DVec3::new(0.0, 0.0, -1.0),
        gain: 1.0,
    });
    let out = run(&mut e, &w, 0.5, &mut frame);
    assert_eq!(e.sample_plays(), 0);
    assert_eq!(e.events_played(), 1);
    assert!(correlation(&out, &chirp) < 0.5, "the chirp played");
}

/// A looping set on a category is an emitter like any other: a block of
/// glow to one side is louder in that ear, and the balance flips with
/// the side.
#[test]
fn a_looping_set_is_placed_like_any_emitter() {
    let (pack, _) = TempPack::with_chirp("sounds/hum.wav");
    let table = SoundTable::from_toml(
        r#"
[sample_set.hum]
files = ["sounds/hum.wav"]
loop = true
crossfade_s = 0.05

[category.hum]
materials = ["glow"]
driver = "count"
voice = { samples = "hum" }
radius_m = 32.0
"#,
    )
    .expect("table");
    let balance = |x: f32| {
        let mut w = empty_world(UVec3::new(8, 2, 8), IVec3::new(0, -1, 0));
        let lo = vox(Vec3::new(x - 1.0, -1.0, -1.0));
        let hi = vox(Vec3::new(x + 1.0, 1.0, 1.0));
        paint(&mut w, |v| {
            if v.y < -32 {
                STONE
            } else if v.cmpge(lo).all() && v.cmplt(hi).all() {
                GLOW
            } else {
                AIR
            }
        });
        let mut e = capture_engine(
            &mut w,
            table.clone(),
            SampleSource::Dir(pack.0.clone()),
            true,
        );
        let (mut l, mut r) = (0.0f32, 0.0f32);
        let mut buf = Vec::new();
        for f in 0..120 {
            e.collect(&mut w.observe);
            let inputs = AudioInputs {
                world: &w,
                sim: None,
                listener: ListenerPose::default(),
                time_s: f as f64 / 60.0,
                dt: 1.0 / 60.0,
                hour: 12.0,
                walker: None,
            };
            e.settle(&inputs);
            e.update(&inputs);
            buf.clear();
            e.capture_output().expect("capture").render(800, &mut buf);
            if f >= 60 {
                for c in buf.chunks(2) {
                    l += c[0] * c[0];
                    r += c[1] * c[1];
                }
            }
        }
        assert!(l + r > 1e-3, "the hum is silent");
        l / (l + r)
    };
    let east = balance(6.0);
    let west = balance(-6.0);
    assert!(
        (east - 0.5) * (west - 0.5) < 0.0 && (east - west).abs() > 0.2,
        "left share {east:.2} east, {west:.2} west"
    );
}
