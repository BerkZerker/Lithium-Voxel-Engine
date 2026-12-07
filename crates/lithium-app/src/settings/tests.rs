//! Machine settings tests: presets, detection, the file, overrides and
//! calibration.

use clap::Parser;
use glam::UVec3;
use lithium_core::WorldConfig;
use lithium_render::upscale::Upscaler;
use lithium_render::wgpu::{Backend, DeviceType};
use lithium_render::{RenderSettings, wgpu};

use super::calibrate::{BUDGET_TOLERANCE, CALIBRATION_WARMUP_FRAMES, MAX_STEP_DOWNS};
use super::file::SETTINGS_VERSION;
use super::startup::CliOverrides;
use super::*;

#[derive(Parser)]
struct TestCli {
    #[command(flatten)]
    render: crate::cli::RenderArgs,
}

fn args(flags: &[&str]) -> crate::cli::RenderArgs {
    TestCli::parse_from(std::iter::once("lithium").chain(flags.iter().copied())).render
}

fn adapter(
    name: &str,
    backend: Backend,
    device_type: DeviceType,
    binding_mib: u64,
) -> AdapterFacts {
    AdapterFacts {
        name: name.into(),
        backend,
        device_type,
        max_storage_binding: binding_mib << 20,
    }
}

#[test]
fn the_default_preset_is_the_engine_defaults() {
    // Offscreen frames and benchmarks run DEFAULT_PRESET: it must be
    // exactly what the engine did before presets existed.
    let m = MachineSettings::default();
    assert_eq!(m.preset.as_str(), DEFAULT_PRESET);
    // The engine's windows with the default simulation distance.
    let margin = lithium_core::config::sim_margin_for(
        WorldConfig::default().levels[0].dims,
        lithium_core::config::DEFAULT_SIM_REACH_M as f32,
    );
    assert_eq!(margin, 10);
    // With the brick pool those windows hold at worst.
    let mut engine = WorldConfig::default().with_sim_margin(margin);
    engine.brick_pool_capacity = engine.worst_brick_pool();
    assert_eq!(engine.brick_pool_capacity, 2_443_882);
    assert_eq!(m.world_config().unwrap(), engine);
    let mut s = RenderSettings::default();
    m.apply_render(&mut s);
    assert_eq!(s, RenderSettings::default());
    assert_eq!(
        m.upload_budget_bytes(),
        lithium_render::gpu_world::DEFAULT_UPLOAD_BUDGET
    );
    assert_eq!(m.streaming.worker_threads, 0);
    let fixed = LiveSettings::fixed(&args(&[])).unwrap();
    assert_eq!(fixed.effective, m);
    assert!(fixed.path.is_none() && fixed.calibrator.is_none());
}

#[test]
fn builtin_presets_are_ordered_and_valid() {
    let t = PresetTable::builtin();
    let names: Vec<&str> = t.presets().iter().map(|p| p.id.as_str()).collect();
    assert_eq!(names, ["low", "medium", "high", "ultra"]);
    assert_eq!(
        t.lower(&PresetId::new("high")).unwrap().id.as_str(),
        "medium"
    );
    assert!(t.lower(&PresetId::new("low")).is_none());
    for p in t.presets() {
        assert_eq!(p.settings.preset, p.id);
        let c = p.settings.world_config().expect("valid world config");
        // Level 0 stays the default window (the simulation's reach).
        assert_eq!(c.levels[0].dims, WorldConfig::default().levels[0].dims);
        assert!(c.levels.last().unwrap().max_trace_distance.is_infinite());
        assert!(p.frame_budget_ms > 0.0);
    }
}

#[test]
fn detection_classifies_reference_gpus() {
    let t = PresetTable::builtin();
    let d = |a: AdapterFacts| t.detect(&a).0;
    use Backend::{Metal, Vulkan};
    use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};
    assert_eq!(
        d(adapter(
            "NVIDIA GeForce RTX 4070",
            Vulkan,
            DiscreteGpu,
            2048
        )),
        "high"
    );
    assert_eq!(
        d(adapter(
            "NVIDIA GeForce RTX 4090",
            Vulkan,
            DiscreteGpu,
            4096
        )),
        "ultra"
    );
    assert_eq!(d(adapter("Apple M3", Metal, IntegratedGpu, 4096)), "medium");
    assert_eq!(d(adapter("Apple M1", Metal, IntegratedGpu, 4096)), "low");
    assert_eq!(
        d(adapter(
            "Intel(R) UHD Graphics 770",
            Vulkan,
            IntegratedGpu,
            2048
        )),
        "low"
    );
    assert_eq!(
        d(adapter("Some Discrete GPU", Vulkan, DiscreteGpu, 2048)),
        "medium"
    );
    assert_eq!(
        d(adapter(
            "llvmpipe (LLVM 17.0.6, 256 bits)",
            Vulkan,
            Cpu,
            2048
        )),
        "low"
    );
    // A 4070 whose largest binding cannot hold the default brick pool.
    assert_eq!(
        d(adapter("NVIDIA GeForce RTX 4070", Vulkan, DiscreteGpu, 256)),
        "low"
    );
    // The wgpu entry point gives the same answer.
    let info = wgpu::AdapterInfo {
        name: "NVIDIA GeForce RTX 4070".into(),
        vendor: 0x10de,
        device: 0,
        device_type: DiscreteGpu,
        device_pci_bus_id: String::new(),
        driver: String::new(),
        driver_info: String::new(),
        backend: Vulkan,
        subgroup_min_size: 32,
        subgroup_max_size: 32,
        transient_saves_memory: None,
        limit_bucket: None,
    };
    let limits = wgpu::Limits {
        max_storage_buffer_binding_size: 2 << 30,
        max_buffer_size: 4 << 30,
        ..wgpu::Limits::default()
    };
    assert_eq!(detect_preset(&info, &limits).0, "high");
}

#[test]
fn a_game_builds_its_own_table() {
    let mut t = PresetTable::new(PresetId::new("potato"));
    let base = MachineSettings::default();
    for (name, scale) in [("potato", 0.25), ("fancy", 1.0)] {
        let mut s = base.clone();
        s.preset = PresetId::new(name);
        s.render.resolution_scale = scale;
        t.push(presets::Preset {
            id: PresetId::new(name),
            description: name.into(),
            frame_budget_ms: 16.7,
            settings: s,
        });
    }
    t.add_rule(DetectRuleBuilder::fancy());
    let rtx = adapter("RTX 4070", Backend::Vulkan, DeviceType::DiscreteGpu, 2048);
    let igpu = adapter("UHD", Backend::Vulkan, DeviceType::IntegratedGpu, 2048);
    assert_eq!(t.detect(&rtx).0, "fancy");
    assert_eq!(t.detect(&igpu).0, "potato");
    assert_eq!(
        t.lower(&PresetId::new("fancy")).unwrap().id.as_str(),
        "potato"
    );
}

struct DetectRuleBuilder;
impl DetectRuleBuilder {
    fn fancy() -> presets::DetectRule {
        presets::DetectRule {
            preset: PresetId::new("fancy"),
            device_types: vec![DeviceType::DiscreteGpu],
            backends: Vec::new(),
            name_contains: Vec::new(),
            min_storage_binding: 0,
        }
    }
}

/// The presets set distances, and the brick pool follows them: every
/// preset's pool holds the densest view of its windows, low included,
/// and fits one storage binding of 2,047 MB with its receiving bricks.
#[test]
fn every_preset_pool_holds_its_windows_worst_case() {
    for p in PresetTable::builtin().presets() {
        let c = p.settings.world_config().unwrap();
        assert_eq!(c.brick_pool_capacity, c.worst_brick_pool(), "{}", p.id);
        assert!(
            c.worst_window_bricks() <= c.streaming_brick_limit() as u64,
            "{}",
            p.id
        );
        assert!(
            c.brick_pool_capacity as u64 * 5 / 4 <= 3_726_449,
            "{}",
            p.id
        );
    }
    let mut own = MachineSettings::default();
    own.streaming.brick_pool_capacity = Some(123_456);
    assert_eq!(own.world_config().unwrap().brick_pool_capacity, 123_456);
}

#[test]
fn settings_files_round_trip_and_fill_missing_fields() {
    let dir = std::env::temp_dir().join(format!("lithium-settings-{}", std::process::id()));
    let path = dir.join("nested").join(file::SETTINGS_FILE_NAME);
    assert_eq!(SettingsFile::load(&path).unwrap(), None);
    let mut settings = PresetTable::builtin()
        .get(&PresetId::new("ultra"))
        .unwrap()
        .settings
        .clone();
    settings.render.gi_interleave = 2;
    let f = SettingsFile {
        version: SETTINGS_VERSION,
        adapter: "NVIDIA GeForce RTX 4070 (Vulkan)".into(),
        calibrated: true,
        settings,
    };
    f.save(&path).unwrap();
    assert_eq!(SettingsFile::load(&path).unwrap(), Some(f.clone()));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("preset = \"ultra\""), "{text}");
    // A file written by hand with only a few fields: the rest default.
    std::fs::write(
        &path,
        format!(
            "version = {SETTINGS_VERSION}\nadapter = \"x\"\ncalibrated = false\n[settings]\npreset = \"low\"\n[settings.render]\nresolution_scale = 0.75\n"
        ),
    )
    .unwrap();
    let partial = SettingsFile::load(&path).unwrap().unwrap();
    assert_eq!(partial.settings.preset.as_str(), "low");
    assert_eq!(partial.settings.render.resolution_scale, 0.75);
    assert_eq!(
        partial.settings.render.gi_rays,
        RenderQuality::default().gi_rays
    );
    assert_eq!(partial.settings.view, ViewSettings::default());
    // Another version, or garbage, is an error (the app then detects again
    // and overwrites the file on the next save). A version 1 file's pool
    // size was a preset's starting size, not the fixed pool's.
    std::fs::write(
        &path,
        "version = 1\nadapter = \"x\"\ncalibrated = false\n[settings]\npreset = \"low\"\n[settings.streaming]\nbrick_pool_capacity = 640000\n",
    )
    .unwrap();
    assert!(SettingsFile::load(&path).is_err());
    std::fs::write(
        &path,
        "version = 7\nadapter = \"x\"\ncalibrated = false\n[settings]\n",
    )
    .unwrap();
    assert!(SettingsFile::load(&path).is_err());
    std::fs::write(&path, "not toml [").unwrap();
    assert!(SettingsFile::load(&path).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn flags_override_the_preset_without_touching_the_base() {
    let a = args(&[
        "--preset",
        "low",
        "--levels",
        "2",
        "--resolution-scale",
        "0.8",
        "--gi-interleave",
        "1",
        "--lighting",
        "1/2",
        "--stream-threads",
        "3",
    ]);
    let live = LiveSettings::fixed(&a).unwrap();
    assert_eq!(live.base.preset.as_str(), "low");
    assert_eq!(live.base.view.levels.len(), 5);
    assert_eq!(live.base.render.resolution_scale, 0.5);
    let e = &live.effective;
    assert_eq!(e.view.levels.len(), 2);
    assert_eq!(e.render.resolution_scale, 0.8);
    assert_eq!(e.render.gi_interleave, 1);
    assert!(e.render.lighting_checker && !live.base.render.lighting_checker);
    assert_eq!(e.streaming.worker_threads, 3);
    assert!(CliOverrides::from_args(&a).any());
    assert!(!CliOverrides::from_args(&args(&[])).any());
    assert!(LiveSettings::fixed(&args(&["--preset", "nope"])).is_err());
}

/// The windows are cubes, `--levels` sets their count (the coarsest tracing
/// to infinity), `--lod-window` sets the side and keeps the level count.
#[test]
fn level_window_flags() {
    let world = |a: &[&str]| {
        LiveSettings::fixed(&args(a))
            .unwrap()
            .effective
            .world_config()
            .unwrap()
    };
    let cube = world(&[]);
    assert!(cube.levels.iter().all(|l| l.dims == UVec3::splat(31)));
    let b = world(&["--levels", "5"]);
    assert_eq!(b.levels.len(), 5);
    assert!(b.levels.iter().all(|l| l.dims == UVec3::splat(31)));
    assert!(b.levels[4].max_trace_distance.is_infinite());
    assert_eq!(b.levels[3].max_trace_distance, 480.0);
    let w = world(&["--lod-window", "21"]);
    assert_eq!(w.levels.len(), 6);
    assert_eq!(w.levels[5].dims, UVec3::splat(21));
    assert_eq!(w.levels[0].max_trace_distance, 40.0);
    assert!(
        TestCli::try_parse_from(["lithium", "--lod-window", "33"]).is_err(),
        "a 33-wide cube exceeds the chunk walk"
    );
}

#[test]
fn calibration_steps_down_at_most_twice() {
    let budget = 10.0;
    let run = |c: &mut Calibrator, ms: f32| loop {
        match c.frame(ms, true, true) {
            Calibration::Measuring => continue,
            other => break other,
        }
    };
    // Within budget (including the tolerance): done at once.
    let mut c = Calibrator::new(budget);
    assert!(matches!(
        run(&mut c, budget * BUDGET_TOLERANCE * 0.99),
        Calibration::Done { step_downs: 0, .. }
    ));
    // Not ready (still streaming): nothing is measured.
    let mut c = Calibrator::new(budget);
    for _ in 0..1000 {
        assert_eq!(c.frame(100.0, false, true), Calibration::Measuring);
    }
    assert_eq!(c.progress(), 0);
    // Always over budget: two step-downs, then done.
    let mut steps = 0;
    loop {
        match run(&mut c, 30.0) {
            Calibration::StepDown { .. } => {
                steps += 1;
                c.restart(budget);
            }
            Calibration::Done { step_downs, .. } => {
                assert_eq!(step_downs, MAX_STEP_DOWNS);
                break;
            }
            Calibration::Measuring => unreachable!(),
        }
    }
    assert_eq!(steps, MAX_STEP_DOWNS);
    // A stall or a pipeline build restarts the round.
    let mut c = Calibrator::new(budget);
    for _ in 0..CALIBRATION_WARMUP_FRAMES + 50 {
        c.frame(5.0, true, true);
    }
    assert_eq!(c.progress(), 50);
    c.frame(10_000.0, true, true);
    assert_eq!(c.progress(), 0);
    for _ in 0..CALIBRATION_WARMUP_FRAMES + 5 {
        c.frame(5.0, true, true);
    }
    assert_eq!(c.progress(), 5);
    c.interrupt();
    assert_eq!(c.progress(), 0);
    // The warm-up frames are not measured.
    let mut c = Calibrator::new(budget);
    for _ in 0..CALIBRATION_WARMUP_FRAMES {
        c.frame(1000.0, true, true);
    }
    assert_eq!(c.progress(), 0);
    // No cheaper preset: done even when over budget.
    let mut c = Calibrator::new(budget);
    let r = loop {
        match c.frame(30.0, true, false) {
            Calibration::Measuring => continue,
            other => break other,
        }
    };
    assert!(matches!(r, Calibration::Done { step_downs: 0, .. }));
}

#[test]
fn selecting_a_preset_applies_render_knobs_now_and_the_rest_later() {
    let mut live = LiveSettings::fixed(&args(&[])).unwrap();
    let mut render = RenderSettings::default();
    live.select_preset(&PresetId::new("medium"), &mut render);
    assert_eq!(render.resolution_scale, 0.5);
    assert_eq!(render.gi_interleave, 2);
    // Medium has high's distances (the pools follow them): the same world.
    let built = live.effective.view.clone();
    assert_eq!(live.base.view, built, "medium keeps high's windows");
    live.select_preset(&PresetId::new("high"), &mut render);
    assert_eq!(live.base.view, built, "back to the running world's");
    live.select_preset(&PresetId::new("low"), &mut render);
    assert!(live.apply_pending(), "5 levels apply with Apply");
    assert_eq!(live.effective.view, built, "not before");
    // Overlay edits are captured into the base.
    render.resolution_scale = 0.7;
    live.base.capture_render(&render);
    assert_eq!(live.base.render.resolution_scale, 0.7);
}

#[test]
fn apply_takes_the_streaming_knobs_live_once() {
    let mut live = LiveSettings::fixed(&args(&[])).unwrap();
    assert!(!live.apply_pending());
    assert!(live.apply().is_none());
    live.base.streaming.upload_budget_mib += 8;
    live.base.streaming.worker_threads = 3;
    live.base.streaming.chunk_pool_capacity = Some(1 << 20);
    live.base.view.sim_distance_m += 8;
    assert!(live.apply_pending());
    let (old, new) = live.apply().expect("a change set");
    assert_eq!(
        new.streaming.upload_budget_mib,
        old.streaming.upload_budget_mib + 8
    );
    assert_eq!(new.streaming.worker_threads, 3);
    assert_eq!(live.effective, new);
    // Once per change set.
    assert!(!live.apply_pending());
    assert!(live.apply().is_none());
    assert_eq!(new.streaming.chunk_pool_capacity, Some(1 << 20));
    assert_eq!(new.view.sim_distance_m, old.view.sim_distance_m + 8);
    // The view distance applies live too.
    live.base.view.levels.pop();
    let (old, new) = live.apply().expect("the view distance");
    assert_eq!(new.view.levels.len(), old.view.levels.len() - 1);
}

#[test]
fn calibration_steps_the_session_down_and_saves() {
    let dir = std::env::temp_dir().join(format!("lithium-calibrate-{}", std::process::id()));
    let path = dir.join(file::SETTINGS_FILE_NAME);
    let mut live = LiveSettings::fixed(&args(&["--preset", "ultra"])).unwrap();
    live.path = Some(path.clone());
    live.calibrator = Some(Calibrator::new(live.preset_budget()));
    let mut render = RenderSettings::default();
    // 30 ms frames are over every budget: ultra -> high -> medium, done.
    for _ in 0..2000 {
        live.on_frame(30.0, true, &mut render);
        if live.calibrator.is_none() {
            break;
        }
    }
    assert!(live.calibrator.is_none(), "calibration finished");
    assert!(live.calibrated);
    assert_eq!(live.base.preset.as_str(), "medium");
    assert_eq!(render.resolution_scale, 0.5, "medium's knobs apply at once");
    let saved = SettingsFile::load(&path).unwrap().expect("saved");
    assert!(saved.calibrated);
    assert_eq!(saved.settings, live.base);
    assert!(
        live.apply_pending(),
        "ultra's 7 levels were built; medium's 6 apply next"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn builtin_presets_light_at_half_the_internal_resolution() {
    for p in PresetTable::builtin().presets() {
        assert_eq!(p.settings.render.lighting_scale, 0.5, "{}", p.id);
    }
}

/// The settings menu's upscaler: a pick runs at once, is saved, and
/// survives a preset; `off` turns the TAA off; a saved one that cannot
/// run here goes back to TAA, saved.
#[test]
fn the_upscaler_is_a_machine_field_presets_leave_alone() {
    let dir = std::env::temp_dir().join(format!("lithium-upscaler-{}", std::process::id()));
    let path = dir.join(file::SETTINGS_FILE_NAME);
    let mut live = LiveSettings::fixed(&args(&[])).unwrap();
    live.path = Some(path.clone());
    let mut render = RenderSettings::default();
    assert_eq!(UpscalerChoice::of(&render), Some(UpscalerChoice::Taa));
    live.set_upscaler(UpscalerChoice::Fsr3, &mut render);
    assert_eq!((render.taa, render.upscaler), (true, Upscaler::Fsr3));
    live.select_preset(&PresetId::new("low"), &mut render);
    assert_eq!(live.base.upscaler, UpscalerChoice::Fsr3);
    assert_eq!(
        render.upscaler,
        Upscaler::Fsr3,
        "a preset leaves it as it is"
    );
    live.set_upscaler(UpscalerChoice::Off, &mut render);
    assert!(!render.taa);
    assert_eq!(render.resolution_scale, 0.5, "off keeps the resolution");
    live.save_from(&render);
    let saved = SettingsFile::load(&path).unwrap().expect("saved");
    assert_eq!(saved.settings.upscaler, UpscalerChoice::Off);
    assert!(!live.drop_unrunnable_upscaler(&mut render));
    // A build has at least one it cannot run (DLSS without the feature,
    // MetalFX off macOS).
    if let Some(c) = UpscalerChoice::ALL
        .into_iter()
        .find(|c| c.unavailable().is_some())
    {
        live.base.upscaler = c;
        c.apply(&mut render);
        assert!(live.drop_unrunnable_upscaler(&mut render));
        assert_eq!(UpscalerChoice::of(&render), Some(UpscalerChoice::Taa));
        let saved = SettingsFile::load(&path).unwrap().expect("saved");
        assert_eq!(saved.settings.upscaler, UpscalerChoice::Taa);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn upscaler_choices_round_trip_through_render_settings() {
    for c in UpscalerChoice::ALL {
        let mut s = RenderSettings::default();
        c.apply(&mut s);
        assert_eq!(UpscalerChoice::of(&s), Some(c));
    }
}
