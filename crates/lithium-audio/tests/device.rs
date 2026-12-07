//! The audio device opens through kira and cpal (`playback` feature).
//! Ignored by default: it needs an audio device. Run with
//! `cargo test -p lithium-audio --features playback --test device -- --ignored`.
//! Plays nothing audible (every voice stays at level 0).

mod common;

#[cfg(feature = "playback")]
#[test]
#[ignore]
fn the_default_device_opens_and_runs_the_mix() {
    use lithium_audio::mixer::KiraBackend;
    use lithium_audio::prelude::*;
    use lithium_core::WorldConfig;
    let backend = match KiraBackend::open_device(0.7) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("no audio device here: {e}");
            return;
        }
    };
    let mut world = lithium_gen::testutil::test_world(WorldConfig::with_level_count(1));
    let mut engine = AudioEngine::new(
        Box::new(backend),
        AudioSettings::default(),
        common::example_content(),
        &VoiceRegistry::with_builtins(),
        &mut world,
    )
    .expect("engine on the device");
    engine.set_muted(true);
    for i in 0..20 {
        engine.collect(&mut world.observe);
        engine.update(&AudioInputs {
            world: &world,
            sim: None,
            listener: ListenerPose::default(),
            time_s: i as f64 / 60.0,
            dt: 1.0 / 60.0,
            hour: 12.0,
            walker: None,
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(engine.backend().name(), "kira");
}
