//! Extension points (`docs/systems/extending.md` "Sound"): a game's
//! category with its own layer and voice gets an id from 1000 and its
//! own emitters; a built-in category can be removed.

mod common;

use std::sync::Arc;

use common::*;
use glam::{IVec3, UVec3, Vec3};
use lithium_audio::category::GAME_IDS;
use lithium_audio::mixer::NullBackend;
use lithium_audio::prelude::*;
use lithium_audio::voices::noise_bed::NoiseBed;
use lithium_core::{
    materials::AIR,
    testutil::mat::{GLOW, STONE},
};

/// A hum that grows with the square root of the count, brighter near.
struct Hum;

impl AmbienceLayer for Hum {
    fn drive(&self, _cx: &DriveContext<'_>, e: &EmitterInput) -> Drive {
        let mut d = Drive {
            level: (e.energy / 500.0).sqrt().min(1.0),
            ..Default::default()
        };
        d.params[0] = 1.0 / (1.0 + e.distance);
        d
    }
}

#[test]
fn a_game_category_with_its_own_layer_and_voice_sounds() {
    let mut w = empty_world(UVec3::new(8, 4, 8), IVec3::ZERO);
    paint(&mut w, |v| {
        if v.y < 0 {
            STONE
        } else if (v - IVec3::new(80, 16, -80)).abs().max_element() < 8 {
            GLOW
        } else {
            AIR
        }
    });
    let mut registry = example_table().registry().expect("registry");
    registry.register_layer("hum", Arc::new(Hum));
    let id = registry
        .register(
            "glow_hum",
            CategoryDef {
                materials: vec!["glow".into()],
                flags: Vec::new(),
                not_flags: Vec::new(),
                from: Vec::new(),
                source: None,
                driver: "hum".into(),
                voice: SoundRef::procedural("hum_voice", &[]),
                radius_m: 32.0,
                gain_db: 0.0,
                hero: false,
            },
        )
        .expect("register");
    assert_eq!(id, GAME_IDS);
    assert!(registry.remove("insects"));
    let mut voices = VoiceRegistry::with_builtins();
    voices.register(
        "hum_voice",
        Arc::new(|a| Box::new(NoiseBed::new(a.controls.clone(), a.seed, 220.0, 4.0))),
    );
    let mut e = AudioEngine::with_registry(
        Box::new(NullBackend::new()),
        AudioSettings::default(),
        example_content(),
        registry,
        &voices,
        &mut w,
    )
    .expect("engine");
    frame(&mut e, &mut w, Vec3::new(0.0, 1.7, 0.0), 0.0);
    let a = e.aggregator();
    let plan = a.plans.iter().find(|p| p.name == "glow_hum").expect("plan");
    assert_eq!(plan.id, GAME_IDS);
    let heard: f32 = a.emitters[plan.first..plan.first + plan.count]
        .iter()
        .map(|em| em.heard())
        .sum();
    assert!(heard > 0.0, "the game's category is silent");
    assert!(a.plans.iter().all(|p| p.name != "insects"));
}
