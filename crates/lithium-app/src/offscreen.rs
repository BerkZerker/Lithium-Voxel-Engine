//! `lithium --offscreen`: render N frames without a window, optionally
//! write a PNG and print GPU pass timings (ARCHITECTURE §7.2). Scripted
//! edits, saves and loads (`--edits`, `--save`, `--load`) run first.

use std::time::Duration;

use anyhow::{Context as _, Result};
use lithium_render::{GpuContext, RenderTarget, Renderer, ShaderLoader};

use crate::carve::carve_at_look;
use crate::cli::RenderArgs;
use crate::edits_cli;
use crate::offscreen_bench::OffscreenBench;
use crate::scene::Scene;

/// Frames rendered before benchmark timing starts.
const BENCH_WARMUP: u32 = 8;

/// `--bench`: render this long (not counted in `--frames`) before the
/// warm-up frames. The GPU raises its clocks only after ~0.25 s of load;
/// without warm-up, the first ~24 measured frames ran every tracing pass
/// 11.5 % slower and inflated lighting p99 (4.6 ms vs 3.9 mean).
const BENCH_CLOCK_WARMUP: Duration = Duration::from_secs(1);

/// Simulated frame time of `--fly` in offscreen mode (seconds).
const FLY_DT: f32 = 1.0 / 60.0;

/// Run the offscreen mode: optionally carve (see `--carve-from`), stream
/// the whole view in (blocking, so the picture is complete), then render.
/// With `--fly`, nothing is streamed up front: every frame moves the
/// camera by `FLY_DT` seconds of flight and runs one non-blocking streamer
/// update, like the interactive app at 60 fps (for reproducing streaming
/// artefacts and costs without a window).
/// `--screenshot-frames`: frame `i`'s file next to `path`
/// (`shot.png` -> `shot_f007.png`).
/// Live, awake and parked objects (the bench's "objects" rows).
fn object_counts(w: &lithium_core::World) -> [u32; 3] {
    let awake = w.objects.iter().filter(|(_, o)| !o.sleeping).count();
    [
        w.objects.len() as u32,
        awake as u32,
        w.far_objects.len() as u32,
    ]
}

fn frame_path(path: &std::path::Path, i: u32) -> std::path::PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{stem}_f{i:03}.png"))
}

pub(crate) fn run(args: &RenderArgs) -> Result<()> {
    // Never the settings file, never calibration: reproducible frames.
    let machine = crate::settings::LiveSettings::fixed(args)?.effective;
    let demos = crate::demos::DemoRegistry::reference();
    let requests = crate::demos::requests(args);
    demos.check(&requests)?;
    // A demo built at a fixed site (the glass chapel) moves the spawn
    // there.
    let at_origin = demos.at_origin(&requests).then(|| RenderArgs {
        spawn: crate::cli::SpawnArg::Origin,
        ..args.clone()
    });
    let args = at_origin.as_ref().unwrap_or(args);
    let mut scene = Scene::build(args, &machine)?;
    let timeout = Duration::from_secs_f32(args.stream_timeout.max(0.1));
    if let Some(path) = &args.edit.load {
        scene.load_from(path, args.camera.is_some())?;
    }
    if let Some(path) = &args.edit.replay {
        if args.carve
            || !requests.is_empty()
            || args.demo_player.is_some()
            || args.simulate.is_some()
            || !args.commands.is_empty()
        {
            anyhow::bail!(
                "--replay applies only the recorded commands; drop --carve, --command and --demo-*"
            );
        }
        crate::record::replay(&mut scene, path, args.edit.sim_checksum, timeout)?;
    }
    if let Some(path) = &args.edit.record {
        scene.start_recording(path);
    }
    if args.carve {
        // Carve from `--carve-from` (streamed in around it first, as if
        // the player had been there), then come back to the render camera.
        let from = args.carve_from.map_or(scene.camera, |c| c.camera());
        let render_camera = std::mem::replace(&mut scene.camera, from);
        scene.stream_in(timeout);
        carve_at_look(&mut scene.world, &scene.camera, args.carve_radius);
        scene.camera = render_camera;
    }
    let e = &args.edit;
    if e.edits.is_some() || e.edit_bench.is_some() || e.save.is_some() {
        // Edit from `--edits-from` (streamed in around it first), then come
        // back to the render camera and save from there.
        let from = e.edits_from.map_or(scene.camera, |c| c.camera());
        let render_camera = std::mem::replace(&mut scene.camera, from);
        scene.stream_in(timeout);
        if let Some(edits) = &e.edits {
            edits_cli::apply_edits(&mut scene.world, edits)?;
        }
        if let Some(n) = e.edit_bench {
            edits_cli::bench(&mut scene.world, &scene.camera, n)?;
        }
        scene.camera = render_camera;
        if let Some(path) = &e.save {
            let s = scene.save_to(path)?;
            println!(
                "saved {} edited chunks ({} bricks) to {}: {} bytes",
                s.chunks,
                s.bricks,
                path.display(),
                s.bytes
            );
        }
    }
    crate::destroy_cli::run(&mut scene, &args.destroy, timeout)?;
    if (args.fly.is_none() || args.preload) && !scene.stream_in(timeout) {
        log::warn!("the world did not finish streaming in; the picture may have holes");
    }
    demos.run(&mut scene, args, &requests)?;
    let save_path = args
        .edit
        .save
        .clone()
        .unwrap_or_else(|| std::path::PathBuf::from(crate::persist::DEFAULT_SAVE_PATH));
    let mut scene = crate::console::run_offscreen(scene, &args.commands, save_path)?;
    let torch = crate::torch::TorchTool::new(&scene.pack.torch, args.torch.held_torch);
    if args.torch.place_torch {
        crate::torch::place_offscreen(&mut scene, &torch);
    }
    if let Some(mode) = args.demo_player {
        crate::player::demo_player(&mut scene, mode, args.demo_seconds)?;
    }
    let mut timed = crate::timed_edits::TimedRunner::new(&args.edit.edits_at);
    if let Some(secs) = args.simulate
        && args.water.water_trace
    {
        return crate::water_trace::run(&mut scene, secs, &mut timed);
    }
    if let Some(secs) = args.simulate {
        let s = &mut scene;
        let (steps, ms) = if timed.is_idle() {
            let r = s.session.simulate(&mut s.world, secs.max(0.0));
            (r.steps, r.ms)
        } else {
            // Step by step: the timed edits land at their step.
            let start = std::time::Instant::now();
            let steps = lithium_core::clock::steps_from_seconds(secs);
            for _ in 0..steps {
                timed.update(&mut s.world, &s.session)?;
                s.session.advance(&mut s.world, 1);
            }
            (steps, start.elapsed().as_secs_f32() * 1000.0)
        };
        log::info!("simulated {secs} s ({steps} steps) in {ms:.1} ms");
    }
    // A live run records its frames' steps too (for deterministic flight
    // replays).
    if !args.live_sim {
        scene.finish_recording()?;
    }
    if args.edit.sim_checksum {
        crate::record::print_step_hashes(&mut scene.session);
        println!(
            "state hash at step {}: {:#018x}",
            scene.world.clock.step,
            scene.world.state_hash()
        );
    }
    if args.lod_report {
        crate::lod_report::print(&scene.world, &scene.camera, args.size);
    }
    if args.trace_report {
        crate::trace_report::print(&scene.world, &scene.camera, args.size, &scene.settings);
    }
    if args.audio.offline() {
        crate::audio_offline::run(&mut scene, args, &machine)?;
        print_end_hash(&scene, args);
        return Ok(());
    }
    let mut audio = crate::audio::AudioView::offscreen(&args.audio, &machine.audio, &mut scene)?;
    let ctx =
        GpuContext::new_headless_with(args.trace_backend).context("creating the GPU context")?;
    let loader = ShaderLoader::new(args.shader_dir.clone())
        .with_pipeline_cache(crate::gfx::pipeline_cache(&ctx));
    let mut renderer = Renderer::new_offscreen(ctx, &mut scene.world, loader, args.size)
        .context("creating the renderer")?;
    renderer.gpu_world_mut().budget_bytes = machine.upload_budget_bytes();
    renderer.gpu_world_mut().budget_ms = machine.upload_budget_ms();
    renderer.set_split_timing(args.split_timing);

    if let (Some(a), Some(n)) = (renderer.accel_mut(), args.rq_build_budget) {
        a.budget = n;
    }
    // The wind at a fixed presentation time (frames converge) unless it
    // is animated like a flight (1/60 s per frame).
    let animate_wind = args.wind.wind_animate || args.fly.is_some() || args.spin.is_some();
    let wind_t0 = scene.world.clock.seconds() + args.wind.wind_time as f64;
    let wind_time = |i: u32| {
        wind_t0
            + if animate_wind {
                i.min(args.fly_frames.map_or(u32::MAX, |n| {
                    args.fly_after + if args.fly_back { 2 * n } else { n }
                })) as f64
                    * FLY_DT as f64
            } else {
                0.0
            }
    };
    renderer.set_wind(scene.wind.uniform(&scene.world, wind_time(0)));
    renderer.set_sky_time(wind_time(0));
    renderer.set_torches(torch.lights(&scene, &scene.camera));
    let mut held_view =
        crate::view_model::OffscreenHeld::new(&scene, &args.view_model, &mut renderer);
    scene.wind.update(&mut scene.world);
    scene
        .wind
        .present(&scene.world, &scene.pack.sway, wind_time(0));
    renderer.set_sway(scene.wind.sway);
    if let Some(path) = &args.upscale_bench {
        let opts = args.upscale_bench_opts.clone().unwrap_or_default();
        let torch = scene.pack.torch.clone();
        return crate::upscale_bench::run(&mut scene, &mut renderer, &torch, path, &opts);
    }
    if args.beam_check {
        // With the wind drawn as the frames are (the swaying foliage
        // widens the beam's tests).
        return crate::beam_check::run(&mut scene, &mut renderer, args.frames.max(1));
    }
    let frames = args.frames.max(1);
    let warmup = if args.bench {
        args.bench_warmup.unwrap_or(BENCH_WARMUP).min(frames / 2)
    } else {
        0
    };
    let mut bench = OffscreenBench::default();
    let mut water_bench = crate::water_bench::WaterBench::default();
    // `--fly-back` retraces the outbound positions (a flight lifts the
    // camera over the ground and never lowers it).
    let mut trail: Vec<glam::DVec3> = Vec::new();
    if args.bench {
        // The report reads the last frame's iterations.
        renderer.prepare_iterations();
        let start = std::time::Instant::now();
        while start.elapsed() < BENCH_CLOCK_WARMUP {
            renderer.render_frame(
                &mut scene.world,
                &scene.camera,
                &scene.settings,
                RenderTarget::Offscreen,
            );
            renderer.wait_idle();
        }
    }
    for i in 0..frames {
        if args.bench && i == warmup {
            renderer.wait_idle();
            renderer.poll_timings();
            renderer.reset_timings();
        }
        let measured = args.bench && i >= warmup;
        if measured {
            bench.begin_frame();
        }
        if let Some(v) = args.fly {
            match (i.checked_sub(args.fly_after), args.fly_frames) {
                (None, _) => {}
                (Some(f), Some(n)) if f < n => {
                    if args.fly_back {
                        trail.push(scene.camera.position);
                    }
                    scene.fly(v, FLY_DT);
                }
                (Some(f), Some(n)) if args.fly_back && f < 2 * n => {
                    if let Some(p) = trail.pop() {
                        scene.camera.position = p;
                    }
                }
                (Some(_), Some(_)) => {}
                (Some(_), None) => scene.fly(v, FLY_DT),
            }
            scene
                .streamer
                .update(&mut scene.world, scene.camera.position);
        } else if args.live_sim {
            // Streams as in play.
            scene
                .streamer
                .update(&mut scene.world, scene.camera.position);
        }
        if args.carve_at.contains(&i) {
            carve_at_look(&mut scene.world, &scene.camera, args.carve_radius);
        }
        let mut update_ms = None;
        let mut physics = lithium_core::object::physics::PhysicsReport::default();
        if args.live_sim {
            timed.update(&mut scene.world, &scene.session)?;
            if measured {
                bench.note_probe(timed.watch_ms);
            }
            let dt = std::time::Duration::from_secs_f32(FLY_DT);
            let t0 = std::time::Instant::now();
            physics = scene.session.update(&mut scene.world, dt);
            update_ms = Some(t0.elapsed().as_secs_f32() * 1000.0);
            crate::record::print_step_hashes(&mut scene.session);
            // The anchor follows the camera, as in play (a `--fly` flight's
            // demand moves with it).
            scene.note_anchor();
        }
        // The turn keeps to the flight's frames (`--fly-after`,
        // `--fly-frames`), so a view can settle before and after it.
        let turning = i
            .checked_sub(args.fly_after)
            .is_some_and(|f| args.fly_frames.is_none_or(|n| f < n));
        if let Some(deg_per_s) = args.spin.filter(|_| turning) {
            scene.camera.yaw += (deg_per_s * FLY_DT).to_radians();
        }
        if animate_wind && i > 0 {
            scene.wind.update(&mut scene.world);
        }
        audio.update(&mut scene, FLY_DT, None);
        let t_present = std::time::Instant::now();
        crate::water::present(&mut scene, &mut renderer, FLY_DT, wind_time(i), None);
        let present_ms = t_present.elapsed().as_secs_f32() * 1000.0;
        renderer.set_wind(scene.wind.uniform(&scene.world, wind_time(i)));
        renderer.set_sky_time(wind_time(i));
        renderer.set_torches(torch.lights(&scene, &scene.camera));
        held_view.present(&mut renderer, torch.held, scene.camera.position);
        scene
            .wind
            .present(&scene.world, &scene.pack.sway, wind_time(i));
        renderer.set_sway(scene.wind.sway);
        renderer.keep_iterations(args.bench && i + 1 == frames);
        renderer.render_frame(
            &mut scene.world,
            &scene.camera,
            &scene.settings,
            RenderTarget::Offscreen,
        );
        if measured {
            bench.mark_submitted();
        }
        if args.bench {
            // Let every frame's timestamps land (the timer never blocks).
            renderer.wait_idle();
            renderer.poll_timings();
            let last = renderer.stats().gpu_last;
            let ms = last.total_ms.unwrap_or(0.0);
            if ms > 16.0 {
                let st = scene.streamer.stats();
                log::debug!(
                    "frame {i}: GPU {ms:.1} ms {:?}, camera {:.1}, queued {} loaded {:?}",
                    last.pass_ms,
                    scene.camera.position,
                    st.queued + st.in_flight + st.ready,
                    &st.per_level_loaded[..st.level_count]
                );
            }
        }
        if let Some(n) = args.light_report
            && i % n == 0
            && let Some(s) = renderer.read_light_stats()?
        {
            let park = renderer.light_park_stats();
            log::info!(
                "light report frame {i}: {} pages, {} waiting for room, {} of {} builds, {} seeded, {} restored, RAM store {} pages ({:.1} MB, {} parked this frame, {} in the restore table), {} converging on screen ({} not ready, {} settling), {} refresh items x{} (not ready x{}, settling x{})",
                s.pages,
                s.full,
                s.built,
                s.requested,
                s.seeded,
                s.restored,
                park.pages,
                park.bytes as f64 / (1 << 20) as f64,
                park.parked,
                park.table,
                s.classes[0] + s.classes[1] + s.settling,
                s.classes[1],
                s.settling,
                s.queued,
                s.batch,
                s.batch_young,
                s.batch_settling
            );
        }
        if let Some(path) = &args.screenshot
            && args.screenshot_frames.contains(&i)
        {
            let path = frame_path(path, i);
            renderer
                .read_back_png(&path)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        if measured {
            let stream = (args.fly.is_some() || args.live_sim).then(|| scene.streamer.stats());
            let sim = scene.session.ticks_as::<lithium_sim::Simulation>();
            let (ticks, sim_ms) = scene.session.last_frame_ticks;
            let cpu = crate::offscreen_bench::CpuFrame {
                update_ms: update_ms.unwrap_or(0.0),
                present_ms,
                water_present_ms: sim.map_or(0.0, |s| s.water().present_ms()),
                upload: renderer.water_upload_bytes(),
                ticks,
                sim_ms,
                ticked: crate::offscreen_bench::TickedFrame::of(sim.filter(|_| ticks > 0)),
                ..Default::default()
            };
            let sim_frame = crate::sim::simulation(&scene).map(|s| {
                let spt = s.state().config().steps_per_tick();
                crate::offscreen_bench::SimFrame {
                    ticks: scene.world.clock.step.div_ceil(spt),
                    steps_per_tick: spt,
                    propagation: scene.world.propagation_stats(),
                    objects: object_counts(&scene.world),
                    water_parked: s.water().core().parked_fill(),
                    water_clipped: s.water().present_clipped(),
                    water_pages: s.water().present_peak(),
                }
            });
            bench.end_frame(
                &mut renderer,
                stream,
                scene.world.bricks.used(),
                cpu,
                sim_frame,
            );
            if let Some(ms) = update_ms {
                water_bench.frame(
                    scene.session.ticks_as::<lithium_sim::Simulation>(),
                    ms,
                    renderer.water_upload_bytes(),
                    &physics,
                );
            }
        }
    }
    renderer.wait_idle();
    renderer.poll_timings();
    if args.live_sim {
        scene.finish_recording()?;
    }
    print_end_hash(&scene, args);
    if timed.pending() > 0 {
        log::warn!(
            "{} --edits-at list(s) never came due (the simulation clock stopped at {:.2} s)",
            timed.pending(),
            scene.world.clock.seconds()
        );
    }
    if args.bench {
        let report = bench.report(&renderer, args, &scene.camera, warmup);
        report.print();
        audio.print_timings();
        water_bench.print();
        if let Some(path) = &args.bench_json {
            report.write_json(path)?;
        }
        if let Some(path) = &args.bench_frames {
            bench.write_frames(path)?;
        }
    }
    if let Some(path) = &args.screenshot {
        renderer
            .read_back_png(path)
            .with_context(|| format!("writing {}", path.display()))?;
        log::info!("screenshot written to {}", path.display());
    }
    // Where a flight or turn ended, to render the same view again (e.g.
    // still).
    let c = &scene.camera;
    log::info!(
        "final camera: --camera={:.6},{:.6},{:.6},{:.6},{:.6}",
        c.position.x,
        c.position.y,
        c.position.z,
        c.yaw.to_degrees(),
        c.pitch.to_degrees()
    );
    if let Some(bytes) = renderer.gpu_memory_bytes() {
        log::info!("GPU memory reserved: {} MiB", bytes >> 20);
    }
    let gw = renderer.gpu_world();
    let w = &scene.world;
    log::info!(
        "world memory: {} bricks live of {} slots used (ceiling {}), {} MB of CPU bricks; GPU world {} MB ({} pool slots + {} receiving)",
        w.bricks.used(),
        w.bricks.len(),
        w.bricks.capacity(),
        (w.bricks.len() as u64 * size_of::<lithium_core::Brick>() as u64) >> 20,
        gw.buffer_bytes() >> 20,
        gw.brick_capacity(),
        gw.receiver_capacity()
    );
    log::info!(
        "translucent: {} of {} brick slots hold translucent voxels; tracing variant {}",
        gw.translucent_bricks(),
        scene.world.bricks.len(),
        if gw.has_translucent() {
            "with TRACE_TRANSLUCENT"
        } else {
            "plain"
        }
    );
    if let Some(p) = &scene.particles.store {
        let s = p.stats();
        log::info!(
            "particles: {} remnants, {} leaves, {} dust; {} voxels deposited; last step {:.2} ms",
            s.remnants,
            s.leaves,
            s.dust,
            s.deposited,
            s.ms
        );
    }
    if let Some(s) = renderer.read_light_stats()? {
        log::info!(
            "light pages: {} of {} pages, {} of {} blocks, {} of {} chunk directories, {} entries, {} exposed voxels ({} split) ({:.1} MB in use of {} MB); {} bricks without a lit face, {} waiting for room; last frame {} builds asked, {} built, {} refresh items queued for {} entries ({} samples each, {} if not ready, {} if settling; classes {:?}, {} settling)",
            s.pages,
            s.page_capacity,
            s.blocks,
            s.block_capacity,
            s.cds,
            s.cd_capacity,
            s.faces,
            s.voxels,
            s.split,
            (s.pages as u64 * lithium_render::passes::light_pages::HEADER_BYTES
                + s.blocks as u64 * lithium_render::passes::light_pages::BLOCK_BYTES)
                as f64
                / (1 << 20) as f64,
            s.pool_bytes >> 20,
            s.empty,
            s.full,
            s.requested,
            s.built,
            s.queued,
            s.refresh_requested,
            s.batch,
            s.batch_young,
            s.batch_settling,
            s.classes,
            s.settling
        );
    }
    if scene.settings.auto_exposure {
        let e = renderer.read_exposure()?;
        log::info!(
            "auto exposure {:.3} (target {:.3}), metered mean luminance {:.4}",
            e.exposure,
            e.target,
            e.mean_log2.exp2()
        );
    }
    Ok(())
}

/// `--sim-checksum`: the state hash once the run's frames are done (the
/// world only steps with `--simulate`, `--live-sim` or a simulating demo,
/// so without them it is the hash printed before the frames).
fn print_end_hash(scene: &Scene, args: &RenderArgs) {
    if args.edit.sim_checksum {
        println!(
            "state hash at the end of the run (step {}): {:#018x}",
            scene.world.clock.step,
            scene.world.state_hash()
        );
    }
}
