//! `--destroy`, `--destroy-from`, `--destroy-bench`: scripted break-tool
//! events for screenshots and the CPU timing table, without a human.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use clap::Args;
use glam::{DVec3, Vec2, Vec3};
use lithium_core::destruct::{
    DestroyReport, DestroyScratch, MAX_DEBRIS_OBJECTS, ToolPreset, ToolRegistry,
};
use lithium_core::{CommandKind, Edit, EditHistory, FixedEdit, MaterialRegistry, World};
use lithium_render::Camera;

use crate::brush::pick;
use crate::cli::{CameraArg, parse_camera, parse_finite};
use crate::report::Series;
use crate::scene::Scene;

/// Break-tool scripting arguments (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct DestroyArgs {
    /// Offscreen: break-tool events applied (as undoable destroy commands) once
    /// the world has streamed in, separated by ';': "TOOL[:FORCE][@x,y,z][*N]" (a
    /// preset of the pack's `tools.toml`, pickaxe or shovel; aimed at the
    /// crosshair, or from the camera through point x,y,z in metres, hitting the
    /// first solid voxel; N times), "box:MATERIAL,x0,y0,z0,x1,y1,z1" (a box brush
    /// to stage a scene; material "air" removes), "wait:SECONDS" (simulate, e.g.
    /// to let damage heal), "time:HOURS" and "day:SECONDS" (SetTime and
    /// SetDayLength commands).
    #[arg(long, allow_hyphen_values = true)]
    pub destroy: Option<String>,
    /// Offscreen: apply --destroy from this camera "x,y,z,yaw,pitch" (the
    /// world is streamed in around it first), then render at --camera.
    #[arg(long, value_parser = parse_camera, allow_hyphen_values = true)]
    pub destroy_from: Option<CameraArg>,
    /// Offscreen: time this many events of every break preset (at its
    /// preset force) around the crosshair and print the CPU cost table
    /// (region copy, fill, plan after the fill, apply with undo snapshot,
    /// debris objects and settle moves).
    #[arg(long)]
    pub destroy_bench: Option<u32>,
}

/// One scripted step.
#[derive(Debug, Clone, PartialEq)]
enum Step {
    Break {
        tool: String,
        force: Option<f32>,
        at: Option<Vec3>,
        times: u32,
    },
    Box {
        material: u8,
        min: Vec3,
        max: Vec3,
    },
    Wait(f32),
    /// A time command.
    Time(crate::sky::TimeRequest),
}

fn parse_steps(s: &str, tools: &ToolRegistry, materials: &MaterialRegistry) -> Result<Vec<Step>> {
    let mut out = Vec::new();
    for item in s.split(';').map(str::trim).filter(|i| !i.is_empty()) {
        let nums = |rest: &str| -> Result<Vec<f32>> {
            rest.split(',')
                .map(|p| parse_finite(p.trim()).map_err(|e| anyhow::anyhow!("{item:?}: {e}")))
                .collect()
        };
        if let Some(rest) = item.strip_prefix("wait:") {
            let v = nums(rest)?;
            if v.len() != 1 || !(0.0..=600.0).contains(&v[0]) {
                bail!("{item:?}: expected wait:SECONDS (0-600)");
            }
            out.push(Step::Wait(v[0]));
            continue;
        }
        if let Some(rest) = item.strip_prefix("time:") {
            let v = nums(rest)?;
            if v.len() != 1 {
                bail!("{item:?}: expected time:HOURS");
            }
            out.push(Step::Time(crate::sky::TimeRequest::Hour(v[0] as f64)));
            continue;
        }
        if let Some(rest) = item.strip_prefix("day:") {
            let secs = rest
                .trim()
                .parse::<u32>()
                .with_context(|| format!("{item:?}: expected day:SECONDS (0 stops the day)"))?;
            out.push(Step::Time(crate::sky::TimeRequest::DayLength(secs)));
            continue;
        }
        if let Some(rest) = item.strip_prefix("box:") {
            let (m, rest) = rest
                .split_once(',')
                .with_context(|| format!("{item:?}: expected box:MATERIAL,x0,y0,z0,x1,y1,z1"))?;
            let material = if m == "air" {
                0
            } else {
                m.parse::<u8>()
                    .ok()
                    .or_else(|| materials.id_of(m))
                    .filter(|&id| id != 0 && materials.name(id).is_some())
                    .with_context(|| format!("{item:?}: unknown material {m:?}"))?
            };
            let v = nums(rest)?;
            if v.len() != 6 {
                bail!("{item:?}: expected six coordinates");
            }
            let (a, b) = (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]));
            out.push(Step::Box {
                material,
                min: a.min(b),
                max: a.max(b),
            });
            continue;
        }
        let (rest, times) = match item.rsplit_once('*') {
            Some((r, n)) => (
                r,
                n.trim()
                    .parse::<u32>()
                    .with_context(|| format!("{item:?}: count"))?,
            ),
            None => (item, 1),
        };
        let (rest, at) = match rest.split_once('@') {
            Some((r, p)) => {
                let v = nums(p)?;
                if v.len() != 3 {
                    bail!("{item:?}: expected @x,y,z");
                }
                (r, Some(Vec3::new(v[0], v[1], v[2])))
            }
            None => (rest, None),
        };
        let (tool, force) = match rest.split_once(':') {
            Some((t, f)) => (
                t,
                Some(parse_finite(f).map_err(|e| anyhow::anyhow!("{item:?}: {e}"))?),
            ),
            None => (rest, None),
        };
        if tools.get(tool).is_none() {
            bail!("{item:?}: unknown tool {tool:?} (the pack's tools.toml names them)");
        }
        out.push(Step::Break {
            tool: tool.to_owned(),
            force,
            at,
            times: times.clamp(1, 1000),
        });
    }
    Ok(out)
}

/// Run `--destroy` and `--destroy-bench` (offscreen), from
/// `--destroy-from` if given, then return to the render camera.
pub(crate) fn run(scene: &mut Scene, args: &DestroyArgs, timeout: Duration) -> Result<()> {
    if args.destroy.is_none() && args.destroy_bench.is_none() {
        return Ok(());
    }
    let tools = scene.pack.tools.clone();
    let from = args.destroy_from.map_or(scene.camera, |c| c.camera());
    let render_camera = std::mem::replace(&mut scene.camera, from);
    scene.stream_in(timeout);
    let mut history = EditHistory::default();
    let mut scratch = DestroyScratch::default();
    if let Some(s) = &args.destroy {
        let steps = parse_steps(s, &tools, &scene.world.materials)?;
        for step in steps {
            match step {
                Step::Wait(secs) => {
                    let s = &mut *scene;
                    let t = std::time::Instant::now();
                    s.session.simulate(&mut s.world, secs);
                    log::info!(
                        "wait: {secs} s simulated in {:.2} s",
                        t.elapsed().as_secs_f64()
                    );
                    for (_, o) in s.world.objects.iter() {
                        log::debug!(
                            "object {}: at {:.2}, {:.2} m/s{}",
                            o.serial,
                            o.state.position,
                            o.state.velocity.length(),
                            if o.sleeping { ", asleep" } else { "" }
                        );
                    }
                }
                Step::Time(r) => {
                    let s = &mut *scene;
                    log::info!("{}", crate::sky::apply(&mut s.world, &mut s.day, r));
                }
                Step::Box { material, min, max } => {
                    let e = Edit::Box {
                        min: min.as_dvec3(),
                        max: max.as_dvec3(),
                        material,
                    };
                    scene
                        .world
                        .issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
                        .map_err(|err| anyhow::anyhow!("box {e:?}: {err}"))?;
                }
                Step::Break {
                    tool,
                    force,
                    at,
                    times,
                } => {
                    let preset = tools.get(&tool).context("tool")?.clone();
                    for _ in 0..times {
                        let r = break_once(
                            &mut scene.world,
                            &scene.camera,
                            &preset,
                            force,
                            at,
                            &mut history,
                            &mut scratch,
                        )?;
                        println!(
                            "{tool} at {}: {} broken, {} damaged, {} bricks whole, fill {:.2} ms{}",
                            r.2,
                            r.0.broken,
                            r.0.damaged,
                            r.0.interior_bricks,
                            r.0.compute_ms,
                            if r.0.capped { " (capped)" } else { "" }
                        );
                        println!(
                            "  pieces: {} floating, {} objects ({} chunks), {} deleted, {} deposited, {} settle moves",
                            r.0.floating,
                            r.0.objects,
                            r.0.chunks,
                            r.0.deleted,
                            r.0.deposited,
                            r.0.settle_moves
                        );
                        let mats = &scene.world.materials;
                        let by: Vec<String> = (0..=255u8)
                            .filter(|&m| r.0.broken_by_material[m as usize] > 0)
                            .map(|m| {
                                format!(
                                    "{} {}",
                                    mats.name(m).unwrap_or("?"),
                                    r.0.broken_by_material[m as usize]
                                )
                            })
                            .collect();
                        println!("  broken by material: {}", by.join(", "));
                    }
                }
            }
        }
    }
    if let Some(n) = args.destroy_bench {
        bench(&mut scene.world, &scene.camera, &tools, n)?;
    }
    scene.camera = render_camera;
    Ok(())
}

/// One event of `preset` at `at` (or the crosshair), computed in place
/// and applied through `history`. Returns the report and the copy, fill
/// and apply milliseconds.
fn break_once(
    world: &mut World,
    camera: &Camera,
    preset: &ToolPreset,
    force: Option<f32>,
    at: Option<Vec3>,
    history: &mut EditHistory,
    scratch: &mut DestroyScratch,
) -> Result<(DestroyReport, [f64; 3], glam::IVec3)> {
    // Aim like a player: the first solid voxel along the ray from the
    // camera through `at` (or the crosshair), so repeated hits bite in.
    let eye = camera.position;
    let dir = at.map_or(camera.forward(), |p| {
        (p.as_dvec3() - eye)
            .as_vec3()
            .normalize_or(camera.forward())
    });
    let origin = world
        .destroy_aim(lithium_core::Ray::from_world(eye, dir), 500.0)
        .context("--destroy: nothing solid along the aim at level 0")?;
    let seed = lithium_core::hash::hash3(world.clock.step as u32, origin.x, origin.y, origin.z);
    let serial = world.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = preset
        .command(
            origin,
            camera.forward(),
            force.unwrap_or(preset.force),
            seed,
        )
        .with_serial(serial);
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    let job = world
        .destroy_job(&cmd)
        .map_err(|e| anyhow::anyhow!("destroy at {origin}: {e}"))?;
    let copy = ms(t);
    let t = Instant::now();
    let plan = job.run(scratch);
    let fill = ms(t);
    for (i, d) in plan.debris.iter().enumerate() {
        log::debug!(
            "debris {i}: {:?}, {} voxels, {:.2} m/s",
            d.kind,
            d.voxels.len(),
            d.velocity.as_vec3().length() / 4096.0
        );
    }
    let t = Instant::now();
    let report = history
        .destroy(world, plan)
        .map_err(|e| anyhow::anyhow!("destroy at {origin}: {e}"))?;
    Ok((report, [copy, fill, ms(t)], origin))
}

/// `--destroy-bench N`: N events of every preset at jittered points
/// around the crosshair, each applied (so the ground changes as when
/// digging), and the median costs: the fill, the plan after it
/// (connectivity, debris, settle, support, writes) and their total, and
/// how many events fit the in-place budget with their median total.
fn bench(world: &mut World, camera: &Camera, tools: &ToolRegistry, n: u32) -> Result<()> {
    let Some(p) = pick(world, camera) else {
        bail!("--destroy-bench: nothing under the crosshair");
    };
    println!(
        "destroy bench: {} events per preset around {:.1} ({}, {:.1} m away), one thread",
        n.max(1),
        p.point,
        world.materials.name(p.hit.material).unwrap_or("?"),
        p.hit.t
    );
    println!(
        "{:<10} {:>5} {:>8} {:>8} {:>8} {:>9} {:>9} {:>8} {:>8} {:>8} {:>7} {:>7} {:>8}",
        "tool",
        "F",
        "copy ms",
        "fill ms",
        "plan ms",
        "total ms",
        "tot p90",
        "apply ms",
        "broken",
        "damaged",
        "objects",
        "chunks",
        "settle"
    );
    let mut scratch = DestroyScratch::default();
    for preset in tools.iter() {
        let mut history = EditHistory::default();
        let (mut copy, mut fill, mut plan, mut total, mut apply) = (
            Series::default(),
            Series::default(),
            Series::default(),
            Series::default(),
            Series::default(),
        );
        let (mut broken, mut damaged, mut objects, mut chunks, mut settle) = (
            Series::default(),
            Series::default(),
            Series::default(),
            Series::default(),
            Series::default(),
        );
        for i in 0..n.max(1) {
            // A golden-angle spiral of points within 2.5 m of the look
            // point, re-picked so each event starts at the surface.
            let a = i as f32 * 2.399_963;
            let off = Vec2::from_angle(a) * (2.5 * ((i % 16) as f32 / 16.0).sqrt());
            let target = p.point + DVec3::new(off.x as f64, 0.0, off.y as f64);
            let dir = (target - camera.position).as_vec3().normalize();
            let ray = lithium_core::Ray::from_world(camera.position, dir);
            let Some(hit) = world.raycast(ray, 200.0) else {
                continue;
            };
            if hit.level != 0 || hit.object.is_some() {
                continue;
            }
            let at = (hit.voxel.as_vec3() + 0.5) / 16.0;
            let (r, t, _) = break_once(
                world,
                camera,
                preset,
                None,
                Some(at),
                &mut history,
                &mut scratch,
            )?;
            copy.push(t[0]);
            fill.push((r.compute_ms - r.plan_ms) as f64);
            plan.push(r.plan_ms as f64);
            total.push(t[1]);
            apply.push(t[2]);
            broken.push(r.broken as f64);
            damaged.push(r.damaged as f64);
            objects.push(r.objects as f64);
            chunks.push(r.chunks as f64);
            settle.push(r.settle_moves as f64);
        }
        println!(
            "{:<10} {:>5.2} {:>8.3} {:>8.3} {:>8.3} {:>9.3} {:>9.3} {:>8.3} {:>8.0} {:>8.0} {:>7.0} {:>7.0} {:>8.0}",
            preset.name,
            preset.force,
            copy.percentile(0.5),
            fill.percentile(0.5),
            plan.percentile(0.5),
            total.percentile(0.5),
            total.percentile(0.9),
            apply.percentile(0.5),
            broken.percentile(0.5),
            damaged.percentile(0.5),
            objects.percentile(0.5),
            chunks.percentile(0.5),
            settle.percentile(0.5)
        );
        // Put the ground back for the next preset.
        while history.undo(world)? {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_parse() {
        let tools = lithium_core::testutil::tools::dig();
        let mats = lithium_core::testutil::palette();
        let s = parse_steps(
            "pickaxe*3; shovel:2.5@1,2,-3; box:stone,0,0,0,-1,2,1; box:air,0,0,0,1,1,1; wait:2; time:18.5; day:0",
            &tools,
            &mats,
        )
        .unwrap();
        assert_eq!(s.len(), 7);
        assert_eq!(s[5], Step::Time(crate::sky::TimeRequest::Hour(18.5)));
        assert_eq!(s[6], Step::Time(crate::sky::TimeRequest::DayLength(0)));
        assert!(parse_steps("weather:storm", &tools, &mats).is_err());
        assert_eq!(
            s[0],
            Step::Break {
                tool: "pickaxe".into(),
                force: None,
                at: None,
                times: 3
            }
        );
        assert_eq!(
            s[1],
            Step::Break {
                tool: "shovel".into(),
                force: Some(2.5),
                at: Some(Vec3::new(1.0, 2.0, -3.0)),
                times: 1
            }
        );
        assert!(
            matches!(s[2], Step::Box { material: 1, min, .. } if min == Vec3::new(-1.0, 0.0, 0.0))
        );
        assert!(matches!(s[3], Step::Box { material: 0, .. }));
        assert_eq!(s[4], Step::Wait(2.0));
        assert!(parse_steps("hammer", &tools, &mats).is_err());
        assert!(parse_steps("box:unobtainium,0,0,0,1,1,1", &tools, &mats).is_err());
    }
}
