//! Listening aid: renders the walker's footsteps on each surface of a
//! pack to WAV files (`LITHIUM_FOOTSTEP_WAV_DIR=DIR cargo test -p
//! lithium-content --test footstep_wavs -- --ignored`) and prints each
//! file's peak and brightness.

use std::path::{Path, PathBuf};

use glam::{DVec3, IVec3, UVec3};
use lithium_audio::engine_events::Walker;
use lithium_audio::mixer::{CaptureBackend, ListenerPose};
use lithium_audio::prelude::*;
use lithium_content::ContentPack;
use lithium_core::World;
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_gen::ChunkBuilder;

const RATE: u32 = 48_000;
const FPS: f32 = 60.0;

fn world(material: u8) -> World {
    let mut w = lithium_gen::testutil::test_world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(4, 2, 4),
        max_trace_distance: f32::INFINITY,
    }]));
    let mut d = lithium_core::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(0, -1, 0), &mut d)
        .expect("recentre");
    let mut b = ChunkBuilder::new();
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        b.clear();
        if c.y < 0 || (c.y == 0 && false) {
            for z in 0..64 {
                for y in 0..64 {
                    for x in 0..64 {
                        b.set(x, y, z, material);
                    }
                }
            }
        }
        w.insert_packed(0, c, &b.pack()).expect("insert");
    }
    w
}

/// The walker's steps on `material` at `speed` for `seconds`, mono.
fn render(pack: &ContentPack, material: u8, speed: f32, seconds: f32) -> Vec<f32> {
    let mut w = world(material);
    let content = AudioContent {
        table: pack.sounds.clone(),
        samples: pack.sample_source(),
        use_samples: true,
        tools: Vec::new(),
        music: Default::default(),
    };
    let mut e = AudioEngine::new(
        Box::new(CaptureBackend::capture(RATE, 0.7).expect("capture")),
        AudioSettings::default(),
        content,
        &VoiceRegistry::with_builtins(),
        &mut w,
    )
    .expect("engine");
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let walker = Some(Walker {
        feet: DVec3::new(1.0, 0.0, 0.0),
        on_ground: true,
        speed,
        airspeed: 0.0,
        vertical_speed: 0.0,
    });
    for i in 0..(seconds * FPS) as usize {
        let t = i as f64 / FPS as f64;
        e.collect(&mut w.observe);
        let inputs = AudioInputs {
            world: &w,
            sim: None,
            listener: ListenerPose {
                position: DVec3::new(0.0, 1.62, 0.0),
                yaw: 0.0,
                pitch: 0.0,
            },
            time_s: t,
            dt: 1.0 / FPS,
            hour: 12.0,
            walker,
        };
        e.settle(&inputs);
        e.update(&inputs);
        buf.clear();
        e.capture_output()
            .expect("capture")
            .render((RATE as f32 / FPS) as usize, &mut buf);
        out.extend(buf.chunks(2).map(|c| (c[0] + c[1]) * 0.5));
    }
    out
}

fn write_wav(path: &Path, x: &[f32]) {
    let data: Vec<u8> = x
        .iter()
        .flat_map(|v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut f = Vec::new();
    f.extend(b"RIFF");
    f.extend((36 + data.len() as u32).to_le_bytes());
    f.extend(b"WAVEfmt ");
    f.extend(16u32.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(RATE.to_le_bytes());
    f.extend((RATE * 2).to_le_bytes());
    f.extend(2u16.to_le_bytes());
    f.extend(16u16.to_le_bytes());
    f.extend(b"data");
    f.extend((data.len() as u32).to_le_bytes());
    f.extend(data);
    std::fs::write(path, f).expect("write wav");
}

fn brightness(x: &[f32]) -> f32 {
    let e: f32 = x.iter().map(|v| v * v).sum();
    x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / e.max(1e-9)
}

#[test]
#[ignore = "listening aid: writes WAV files"]
fn render_footsteps() {
    let Some(dir) = std::env::var_os("LITHIUM_FOOTSTEP_WAV_DIR").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&dir).expect("dir");
    let pack = ContentPack::builtin();
    use lithium_core::testutil::mat::{DIRT, GRASS, SAND, SNOW, STONE, WOOD};
    let surfaces = [
        ("stone", STONE),
        ("dirt", DIRT),
        ("grass", GRASS),
        ("sand", SAND),
        ("wood", WOOD),
        ("snow", SNOW),
    ];
    for (name, m) in surfaces {
        for (label, speed) in [("walk", 1.5f32), ("jog", 4.5), ("sprint", 9.0)] {
            let x = render(&pack, m, speed, 5.0);
            let peak = x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            println!(
                "{name} {label}: peak {peak:.3} brightness {:.3}",
                brightness(&x)
            );
            write_wav(&dir.join(format!("{name}_{label}.wav")), &x);
        }
    }
}
