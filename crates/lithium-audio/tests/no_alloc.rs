//! The audio thread never allocates: render the full mix through the
//! capture backend with `assert_no_alloc`'s allocator installed (kira's
//! `assert_no_alloc` feature wraps the device callback the same way),
//! with a looping sample set playing (§14g; a generated tone) and event
//! voices.
//!
//! Debug builds only: `assert_no_alloc`'s `disable_release` feature
//! (on by default, and kept on by kira's own dependency on the crate)
//! compiles `AllocDisabler` out of release builds, so this test cannot
//! build there; `cargo test --release` skips it.
#![cfg(debug_assertions)]

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lithium_audio::mixer::CaptureBackend;
use lithium_audio::prelude::*;
use lithium_core::WorldConfig;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn rendering_the_mix_does_not_allocate() {
    let pack = hum_pack();
    let mut table = SoundTable::from_toml(&format!(
        "{}\n[sample_set.hum]\nfiles = [\"sounds/hum.wav\"]\nloop = true\ncrossfade_s = 0.5\n",
        std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../content/example/sounds.toml"),
        )
        .expect("sounds.toml")
    ))
    .expect("parses");
    // Bind the looping hum to the wind so a looping set plays in the
    // open air.
    table
        .category
        .get_mut("wind")
        .expect("the wind category")
        .voice
        .samples = Some("hum".into());
    // And to the splash, so sample events play too.
    table
        .event
        .get_mut("splash")
        .expect("the splash event")
        .sound
        .samples = Some("hum".into());
    let mut world = lithium_gen::testutil::test_world(WorldConfig::with_level_count(1));
    let backend = CaptureBackend::capture(48_000, 0.7).expect("capture mixer");
    let mut engine = AudioEngine::new(
        Box::new(backend),
        AudioSettings::default(),
        AudioContent {
            table,
            samples: SampleSource::Dir(pack.clone()),
            use_samples: true,
            tools: Vec::new(),
            music: Default::default(),
        },
        &VoiceRegistry::with_builtins(),
        &mut world,
    )
    .expect("engine");
    // Event voices play while the mix renders.
    for (k, x) in [-3.0f32, 3.0].into_iter().enumerate() {
        engine.emit(SoundEvent::Explosion {
            position: glam::DVec3::new(x as f64, 0.0, -4.0),
            size: 1.0,
        });
        engine.emit(SoundEvent::Splash {
            position: glam::DVec3::new(x as f64, 0.0, k as f64),
            size: 0.8,
        });
    }
    let mut buf = vec![0.0f32; 512 * 2];
    let mut peak = 0.0f32;
    for frame in 0..120 {
        let inputs = AudioInputs {
            world: &world,
            sim: None,
            listener: ListenerPose::default(),
            time_s: frame as f64 / 60.0,
            dt: 1.0 / 60.0,
            hour: 12.0,
            walker: None,
        };
        engine.update(&inputs);
        let out = engine.capture_output().expect("capture backend");
        assert_no_alloc(|| out.render_into(&mut buf));
        peak = buf.iter().fold(peak, |m, s| m.max(s.abs()));
    }
    assert!(peak > 0.0, "the mix is silent");
    assert!(engine.sample_plays() >= 2, "no sample event played");
    assert!(!engine.samples().sets.is_empty(), "no sample set loaded");
    std::fs::remove_dir_all(&pack).ok();
}

/// A pack directory holding `sounds/hum.wav`: 2 s of a 220 Hz tone at
/// 22.05 kHz.
fn hum_pack() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("lithium-no-alloc-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sounds")).expect("dir");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 22_050,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wr = hound::WavWriter::create(dir.join("sounds/hum.wav"), spec).expect("wav");
    for i in 0..44_100 {
        let t = i as f32 / 22_050.0;
        let s = (std::f32::consts::TAU * 220.0 * t).sin() * 0.3;
        wr.write_sample((s * 32767.0) as i16).expect("sample");
    }
    wr.finalize().expect("finalize");
    dir
}
