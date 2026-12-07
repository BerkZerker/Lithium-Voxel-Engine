//! Audio is presentation only: a burning copse simulated for 600 ticks
//! reaches the same state hashes with the sound engine running every tick
//! and without it.

mod common;

use std::sync::Arc;

use common::*;
use glam::{DVec3, UVec3, Vec3};
use lithium_audio::mixer::ListenerPose;
use lithium_audio::prelude::*;
use lithium_core::coords::world_to_chunk;
use lithium_core::testutil::mat::EMBER;
use lithium_core::{Anchor, CommandKind, Edit, FixedEdit, Session, World};
use lithium_sim::{SimConfig, Simulation, TerrainGrowth};

const TICKS: u32 = 600;

fn copse(with_audio: bool) -> (Vec<u64>, Vec<u8>) {
    let g = lithium_gen::testutil::world_pipeline(1);
    // The tree nearest the origin is the copse's centre.
    let mut near = Vec::new();
    g.trees_in_box(
        Vec3::new(-200.0, -1e4, -200.0),
        Vec3::new(200.0, 1e4, 200.0),
        &mut near,
    );
    let first = near
        .iter()
        .min_by(|a, b| a.base.length().total_cmp(&b.base.length()))
        .expect("a tree within 200 m of the origin")
        .base;
    let centre_m = Vec3::new(first.x, g.height_at(first.x, first.z), first.z);
    let mut w = generated_world(&g, UVec3::new(6, 4, 6), world_to_chunk(centre_m, 0));
    let growth = Arc::new(TerrainGrowth::new(Arc::new(
        lithium_gen::testutil::world_pipeline(1),
    )));
    // The example pack's rules (the engine keeps no default file).
    let rules = lithium_sim::rules::RulesFile::from_toml(include_str!(
        "../../../content/example/rules.toml"
    ))
    .expect("the example rules parse")
    .build(&w.materials, growth.clone())
    .expect("the example rules resolve");
    let mut sim =
        Simulation::with_rules(SimConfig::default(), &mut w, rules, growth, 2).expect("sim");
    sim.set_anchors(&[Anchor::new(centre_m.as_dvec3(), 48.0)]);
    let spt = sim.state().config().steps_per_tick() as u32;
    let mut engine = with_audio.then(|| engine(&mut w));
    let mut trees = Vec::new();
    g.trees_in_box(
        centre_m - Vec3::new(10.0, 30.0, 10.0),
        centre_m + Vec3::new(10.0, 30.0, 10.0),
        &mut trees,
    );
    for t in &trees {
        let e = Edit::Box {
            min: (t.base + Vec3::new(-0.6, 0.02, -0.6)).as_dvec3(),
            max: (t.base + Vec3::new(0.6, 0.3, 0.6)).as_dvec3(),
            material: EMBER,
        };
        let _ = w.issue(CommandKind::Edit(FixedEdit::from_edit(&e)));
    }
    let mut session = Session::default();
    session.ticks = Some(Box::new(sim));
    let mut hashes = Vec::new();
    for tick in 0..TICKS {
        session.advance(&mut w, spt);
        if let Some(e) = engine.as_mut() {
            e.collect(&mut w.observe);
            let inputs = AudioInputs {
                world: &w,
                sim: session.ticks_as::<Simulation>(),
                listener: ListenerPose {
                    position: (centre_m + Vec3::new(0.0, 2.0, 6.0)).as_dvec3(),
                    yaw: 0.0,
                    pitch: 0.0,
                },
                time_s: w.clock.seconds(),
                dt: spt as f32 / 120.0,
                hour: 12.0,
                walker: None,
            };
            e.update(&inputs);
        }
        if tick % 100 == 99 {
            hashes.push(w.state_hash());
        }
    }
    if let Some(e) = &engine {
        // The fire was heard.
        let fire = e
            .aggregator()
            .emitters
            .iter()
            .zip(0..)
            .filter(|(_, i)| e.aggregator().emitter_name(*i).starts_with("fire"))
            .map(|(em, _)| em.energy)
            .sum::<f32>();
        assert!(fire > 0.0, "the burning copse is silent");
    }
    // Saves carry nothing of the sound engine.
    let path = std::env::temp_dir().join(format!(
        "lithium-audio-n3-{}-{with_audio}.lith",
        std::process::id()
    ));
    let sim = session
        .ticks_as_mut::<Simulation>()
        .expect("sim")
        .save_data(&mut w);
    let meta = lithium_core::save::SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save_with(&path, &meta, &Default::default(), Some(&sim))
        .expect("save");
    let bytes = std::fs::read(&path).expect("read save");
    let _ = std::fs::remove_file(&path);
    let _: &World = &w;
    (hashes, bytes)
}

#[test]
fn state_hashes_are_equal_with_audio_on_and_off() {
    let (off, save_off) = copse(false);
    let (on, save_on) = copse(true);
    assert_eq!(off, on);
    assert!(save_off == save_on, "saves differ with audio on");
}
