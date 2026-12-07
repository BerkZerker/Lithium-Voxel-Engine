//! `--audio-report` is reproducible (verification): the same world, tick
//! and camera give the same report bytes.

mod common;

use common::*;
use glam::{UVec3, Vec3};
use lithium_audio::mixer::{ListenerPose, NullBackend};
use lithium_audio::prelude::*;
use lithium_core::coords::world_to_chunk;

fn report() -> String {
    let g = lithium_gen::testutil::world_pipeline(1);
    let eye = Vec3::new(0.0, g.height_at(0.0, 0.0) + 2.5, 0.0);
    let mut w = generated_world(&g, UVec3::new(6, 4, 6), world_to_chunk(eye, 0));
    let settings = AudioSettings::default();
    let mut e = AudioEngine::new(
        Box::new(NullBackend::new()),
        settings,
        example_content(),
        &VoiceRegistry::with_builtins(),
        &mut w,
    )
    .expect("engine");
    let pose = ListenerPose {
        position: eye.as_dvec3(),
        yaw: 270f32.to_radians(),
        pitch: -0.1,
    };
    for i in 0..45 {
        e.collect(&mut w.observe);
        let inputs = AudioInputs {
            world: &w,
            sim: None,
            listener: pose,
            time_s: i as f64 / 60.0,
            dt: 1.0 / 60.0,
            hour: 14.0,
            walker: None,
        };
        e.settle(&inputs);
        e.update(&inputs);
    }
    e.report(&pose)
}

#[test]
fn the_report_is_reproducible() {
    let a = report();
    let b = report();
    assert_eq!(a, b, "two runs differ");
    assert!(a.contains("room (smoothed)") && a.contains("leaves"), "{a}");
}
