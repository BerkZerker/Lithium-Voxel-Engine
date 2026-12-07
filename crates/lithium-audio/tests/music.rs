//! The music service end to end on the capture output: the backend plays
//! a file and pans it; a pack's `music.toml` makes the engine start a
//! track after a silence, fade it in and out, wait, and play again; a
//! broken track is skipped; muting silences it.

mod common;

use std::path::{Path, PathBuf};

use common::*;
use glam::{IVec3, UVec3};
use lithium_audio::mixer::{AudioBackend, CaptureBackend, ListenerPose, MusicState};
use lithium_audio::music::MusicConfig;
use lithium_audio::prelude::*;
use lithium_core::World;
use lithium_core::materials::AIR;

const RATE: u32 = 48_000;

/// A `seconds`-long 440 Hz tone, half scale, in `dir`.
fn tone(dir: &Path, name: &str, seconds: f32) -> PathBuf {
    let path = dir.join(name);
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(&path, spec).expect("wav");
    for i in 0..(seconds * RATE as f32) as usize {
        let v = (i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5;
        let s = (v * 32767.0) as i16;
        w.write_sample(s).expect("sample");
        w.write_sample(s).expect("sample");
    }
    w.finalize().expect("finalize");
    path
}

/// A test's own directory under the temp dir, removed when it drops.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("lithium-music-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    Scratch(dir)
}

fn state(volume_db: f32, pan: f32) -> MusicState {
    MusicState {
        volume_db,
        pan,
        cutoff_hz: 20_000.0,
        send: 0.0,
        echo: 0.0,
    }
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32
}

#[test]
fn the_backend_plays_once_pans_and_stops() {
    let dir = scratch("backend");
    let path = tone(&dir, "a.wav", 1.0);
    let mut b = CaptureBackend::capture(RATE, 0.7).expect("capture output");
    assert!(!b.music_playing());
    let len = b.play_music(&path).expect("music starts");
    assert!((len - 1.0).abs() < 0.01, "{len}");
    b.set_music(&state(0.0, -1.0));
    let mut out = Vec::new();
    for _ in 0..200 {
        b.output().render(256, &mut out);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let tail = &out[out.len() / 2..];
    let ch = |c: usize| energy(&tail.iter().skip(c).step_by(2).copied().collect::<Vec<_>>());
    assert!(ch(0) > 1e-4, "music is silent ({})", ch(0));
    assert!(ch(1) < ch(0) * 0.05, "hard left leaks right");
    // One second long: it ends by itself, once.
    for _ in 0..400 {
        b.output().render(256, &mut out);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(!b.music_playing(), "a single play, not a loop");
    assert!(b.play_music(&dir.join("missing.wav")).is_err());
}

fn open_world() -> World {
    let mut w = empty_world(UVec3::new(4, 2, 4), IVec3::new(0, -1, 0));
    paint(&mut w, |_| AIR);
    w
}

fn engine_with(w: &mut World, music: MusicConfig) -> AudioEngine {
    AudioEngine::new(
        Box::new(CaptureBackend::capture(RATE, 0.7).expect("capture")),
        AudioSettings::default(),
        AudioContent {
            music,
            ..example_content()
        },
        &VoiceRegistry::with_builtins(),
        w,
    )
    .expect("engine")
}

/// Run `seconds` of frames, returning the RMS of the mix per second.
fn run(e: &mut AudioEngine, w: &World, seconds: usize, t0: &mut u64) -> Vec<f32> {
    let mut per_second = Vec::new();
    let mut buf = Vec::new();
    for _ in 0..seconds {
        let mut acc = Vec::new();
        for _ in 0..60 {
            let inputs = AudioInputs {
                world: w,
                sim: None,
                listener: ListenerPose::default(),
                time_s: *t0 as f64 / 60.0,
                dt: 1.0 / 60.0,
                hour: 12.0,
                walker: None,
            };
            e.update(&inputs);
            *t0 += 1;
            buf.clear();
            e.capture_output()
                .expect("capture")
                .render((RATE / 60) as usize, &mut buf);
            acc.extend(buf.chunks(2).map(|c| (c[0] + c[1]) * 0.5));
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        per_second.push(energy(&acc).sqrt());
    }
    per_second
}

fn config(dir: &Path, files: &[&str]) -> MusicConfig {
    let rows: String = files
        .iter()
        .map(|f| format!("[[track]]\nname = \"{f}\"\nfile = \"{f}\"\n"))
        .collect();
    let mut c = MusicConfig::from_toml(&format!(
        "first_delay_s = 1.0\ngap_s = [2.0, 2.0]\nfade_in_s = 1.0\nfade_out_s = 1.0\nswell = false\n{rows}"
    ))
    .expect("config");
    c.root = Some(dir.to_path_buf());
    c
}

/// The environment's own sound (wind, birds) is not what is measured:
/// the world is air and the hour noon, so the mix is the music alone
/// plus faint beds; the threshold is far above them.
const HEARD: f32 = 0.01;

#[test]
fn a_track_follows_a_silence_fades_and_comes_again() {
    let dir = scratch("service");
    tone(&dir, "a.wav", 6.0);
    let mut w = open_world();
    let mut e = engine_with(&mut w, config(&dir, &["a.wav"]));
    let mut t = 0;
    let rms = run(&mut e, &w, 20, &mut t);
    // 1 s silence, a 6 s track (1 s fades), a 2 s gap, the track again.
    assert!(rms[0] < HEARD, "starts silent: {rms:?}");
    assert!(rms[4] > HEARD, "mid-track: {rms:?}");
    assert!(
        rms[1] > HEARD && rms[1] < 0.7 * rms[4],
        "fade-in rises: {rms:?}"
    );
    assert!(rms[8] < HEARD, "the gap: {rms:?}");
    assert!(rms[12] > HEARD, "plays again: {rms:?}");
    let status = e.music_status().expect("a service");
    assert!(status.track.is_some());
}

#[test]
fn a_broken_track_is_skipped_and_the_good_one_plays() {
    let dir = scratch("broken");
    tone(&dir, "good.wav", 6.0);
    std::fs::write(dir.join("bad.wav"), b"not audio").expect("write");
    let mut w = open_world();
    let mut e = engine_with(&mut w, config(&dir, &["bad.wav", "good.wav"]));
    let mut t = 0;
    let rms = run(&mut e, &w, 14, &mut t);
    assert!(rms.iter().any(|&r| r > HEARD), "{rms:?}");
}

#[test]
fn muting_silences_the_music_but_not_its_clock() {
    let dir = scratch("mute");
    tone(&dir, "a.wav", 8.0);
    let mut w = open_world();
    let mut e = engine_with(&mut w, config(&dir, &["a.wav"]));
    let mut t = 0;
    run(&mut e, &w, 4, &mut t);
    e.set_music_muted(true);
    let muted = run(&mut e, &w, 2, &mut t);
    assert!(muted[1] < HEARD, "{muted:?}");
    e.set_music_muted(false);
    let back = run(&mut e, &w, 3, &mut t);
    assert!(back[2] > HEARD, "{back:?}");
}

#[test]
fn a_pack_without_tracks_has_no_service() {
    let mut w = open_world();
    let e = engine_with(&mut w, MusicConfig::default());
    assert!(e.music().is_none());
}

/// Listening aid: the same track in the open, in a cave, under water and
/// in a gale, written as WAV files (`LITHIUM_MUSIC_WAV_DIR=DIR
/// LITHIUM_MUSIC_TRACK=FILE cargo test -p lithium-audio --test music --
/// --ignored`).
#[test]
#[ignore = "listening aid: writes WAV files"]
fn render_music_environments() {
    use lithium_core::testutil::mat::{STONE, WATER};
    use lithium_core::wind::{WindField, WindSettings};
    let Some(out_dir) = std::env::var_os("LITHIUM_MUSIC_WAV_DIR").map(PathBuf::from) else {
        return;
    };
    let track = std::env::var_os("LITHIUM_MUSIC_TRACK")
        .map(PathBuf::from)
        .expect("LITHIUM_MUSIC_TRACK names the track to render");
    std::fs::create_dir_all(&out_dir).expect("dir");
    let dir = track.parent().expect("a directory").to_path_buf();
    let file = track
        .file_name()
        .expect("a file")
        .to_string_lossy()
        .to_string();
    let mut cfg = config(&dir, &[&file]);
    cfg.first_delay_s = 0.0;
    cfg.fade_in_s = 0.5;
    cfg.fade_out_s = 0.5;
    for scenario in ["open", "cave", "underwater", "gale"] {
        let mut w = empty_world(UVec3::new(4, 2, 4), IVec3::ZERO);
        match scenario {
            "cave" => paint(&mut w, |v| {
                let inside = v.x.abs() < 48 && (0..48).contains(&v.y) && v.z.abs() < 100;
                if inside { AIR } else { STONE }
            }),
            "underwater" => paint(&mut w, |_| WATER),
            _ => paint(&mut w, |v| if v.y < 0 { STONE } else { AIR }),
        }
        if scenario == "gale" {
            w.wind = WindField::new(WindSettings {
                speed: 16.0,
                gust: 6.0,
                ..WindSettings::default()
            });
        }
        let mut e = engine_with(&mut w, cfg.clone());
        let mut samples = Vec::new();
        let mut buf = Vec::new();
        for i in 0..(24 * 60u64) {
            let inputs = AudioInputs {
                world: &w,
                sim: None,
                listener: ListenerPose {
                    position: glam::DVec3::new(0.0, 1.5, 0.0),
                    yaw: 0.0,
                    pitch: 0.0,
                },
                time_s: i as f64 / 60.0,
                dt: 1.0 / 60.0,
                hour: 12.0,
                walker: None,
            };
            e.update(&inputs);
            buf.clear();
            e.capture_output()
                .expect("capture")
                .render((RATE / 60) as usize, &mut buf);
            samples.extend_from_slice(&buf);
            std::thread::sleep(std::time::Duration::from_millis(4));
        }
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(out_dir.join(format!("music_{scenario}.wav")), spec)
            .expect("wav");
        for s in &samples {
            wav.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)
                .expect("sample");
        }
        wav.finalize().expect("finalize");
        let st = e.music_status().expect("service").processing;
        println!(
            "{scenario}: cave {:.2} water {:.2} wind {:.2}, cutoff {:.0} Hz, echo {:.2}",
            st.cave, st.water, st.wind, st.cutoff_hz, st.echo_mix
        );
    }
}
