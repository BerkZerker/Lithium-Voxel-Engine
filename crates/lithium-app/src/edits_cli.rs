//! Command line edits, saves and loads (`--edits`, `--edits-from`,
//! `--save`, `--load`, `--edit-bench`): the scripted path used to verify
//! editing, propagation and persistence without a human.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Result, bail};
use clap::Args;
use glam::{DVec3, Vec2, Vec3};
use lithium_core::place::{Overlap, PlacePose};
use lithium_core::{
    CommandKind, CommandOutcome, Edit, EditHistory, FixedEdit, MaterialRegistry, World,
};
use lithium_render::Camera;

use crate::brush::pick;
use crate::cli::{CameraArg, parse_camera};
use crate::report::Series;

/// A parsed `--edits` list, applied in order.
#[derive(Debug, Clone, PartialEq)]
pub struct EditList(pub Vec<ListEdit>);

/// One `--edits` item.
#[derive(Debug, Clone, PartialEq)]
pub enum ListEdit {
    /// A brush edit (material 0) with the material as written (a name or an
    /// id; `None` removes), resolved against the content pack's table when
    /// applied, so a pack's own materials can be placed by name.
    Brush(Edit, Option<String>),
    /// A flowing material placed as the brush places it:
    /// `pour:x,y,z,r,material`, a sphere filling only the air connected to
    /// the voxel holding its centre.
    Pour(Edit, String),
    /// A placement of a content pack pattern.
    Place(PlaceSpec),
}

/// `pattern:NAME,x,y,z,yaw,e0,e1,e2[,overlap]`: the pattern's local
/// origin at `x,y,z` metres, `yaw` degrees about +Y, the extent in the
/// pattern's units, the overlap mode (`refuse`, `fill`, `overwrite`;
/// default `refuse`), the pattern's default materials.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaceSpec {
    /// Pattern name in the pack's `patterns.toml`.
    pub pattern: String,
    /// Where the local origin goes, metres.
    pub at: DVec3,
    /// Turns/65536 about +Y.
    pub yaw: u16,
    /// The pattern's extent.
    pub extent: [i32; 3],
    /// What solid voxels in the way do.
    pub overlap: Overlap,
}

/// The id `text` (a name or an id) names in `materials`: an id must be
/// registered (unregistered ids render black), and only a box may place
/// air.
fn resolve_material(materials: &MaterialRegistry, text: &str, air_ok: bool) -> Option<u8> {
    text.parse::<u8>()
        .ok()
        .or_else(|| materials.id_of(text))
        .filter(|&id| (air_ok || id != 0) && materials.name(id).is_some())
}

/// Editing and persistence arguments (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct EditArgs {
    /// Edits applied (with propagation) once the world has streamed in:
    /// "remove:x,y,z,r;place:x,y,z,r,material;box:x0,y0,z0,x1,y1,z1,material"
    /// (metres; material by name or id, `air` removes a box), and
    /// "pattern:NAME,x,y,z,yaw,e0,e1,e2[,refuse|fill|overwrite]" lays a
    /// patterns.toml pattern (yaw in degrees, extent in its units);
    /// "pour:x,y,z,r,material" places a sphere as the brush places water
    /// (only the air connected to its centre). Offscreen only.
    #[arg(long, value_parser = parse_edits, allow_hyphen_values = true)]
    pub edits: Option<EditList>,
    /// Offscreen: apply edits as commands once the simulation clock
    /// reaches T seconds, "T:EDITS" (EDITS as for --edits; repeatable):
    /// mid-way through --simulate or a --live-sim run, so water can be
    /// placed while other water moves. Prints the ticks until water moves
    /// where each one landed.
    #[arg(long, value_parser = crate::timed_edits::parse_timed_edits, allow_hyphen_values = true)]
    pub edits_at: Vec<crate::timed_edits::TimedEdits>,
    /// Offscreen: apply --edits from this camera "x,y,z,yaw,pitch" (the
    /// world is streamed in around it first), then render at --camera.
    #[arg(long, value_parser = parse_camera, allow_hyphen_values = true)]
    pub edits_from: Option<CameraArg>,
    /// Offscreen: save the edited world here after --edits. Interactive:
    /// where F5 saves and F9 loads (default saves/world.lith).
    #[arg(long)]
    pub save: Option<PathBuf>,
    /// Load a save before streaming (camera from the save unless --camera
    /// is given).
    #[arg(long)]
    pub load: Option<PathBuf>,
    /// Offscreen: time this many radius 2 m sphere edits around the look
    /// point (with undo snapshots and propagation) and print the CPU cost.
    #[arg(long)]
    pub edit_bench: Option<u32>,
    /// Record every world command (and where the camera was) to this
    /// file; written when the app exits or the offscreen run ends.
    #[arg(long)]
    pub record: Option<PathBuf>,
    /// Offscreen: replay a --record file into the fresh world (same
    /// --seed), check that it ends in the recorded state, then render.
    #[arg(long, conflicts_with_all = ["edits", "edit_bench", "record"])]
    pub replay: Option<PathBuf>,
    /// Print the world state hash at every simulation step, and at the
    /// end of an offscreen run (offscreen, steps run only with
    /// --simulate SECS or --live-sim).
    #[arg(long)]
    pub sim_checksum: bool,
}

pub(crate) fn parse_edits(s: &str) -> Result<EditList, String> {
    let mut out = Vec::new();
    for item in s.split(';').map(str::trim).filter(|i| !i.is_empty()) {
        let (kind, rest) = item
            .split_once(':')
            .ok_or_else(|| format!("{item:?}: expected KIND:ARGS"))?;
        let parts: Vec<&str> = rest.split(',').map(str::trim).collect();
        if kind == "pattern" {
            out.push(ListEdit::Place(parse_place(item, &parts)?));
            continue;
        }
        if kind == "box" {
            // An axis-aligned box (glass walls, dams).
            let n = |i: usize| -> Result<f32, String> {
                let p = parts
                    .get(i)
                    .ok_or_else(|| format!("{item:?}: missing argument {}", i + 1))?;
                crate::cli::parse_finite(p).map_err(|e| format!("{item:?}: {e}"))
            };
            let (a, b) = (
                Vec3::new(n(0)?, n(1)?, n(2)?),
                Vec3::new(n(3)?, n(4)?, n(5)?),
            );
            let m = parts
                .get(6)
                .ok_or_else(|| format!("{item:?}: expected box:x0,y0,z0,x1,y1,z1,material"))?;
            if (b - a).abs().max_element() > 64.0 {
                return Err(format!("{item:?}: a box is at most 64 m"));
            }
            let edit = Edit::Box {
                min: (a.min(b)).as_dvec3(),
                max: (a.max(b)).as_dvec3(),
                material: 0,
            };
            out.push(ListEdit::Brush(edit, Some(m.to_string())));
            continue;
        }
        let num = |i: usize| -> Result<f32, String> {
            let p = parts
                .get(i)
                .ok_or_else(|| format!("{item:?}: missing argument {}", i + 1))?;
            crate::cli::parse_finite(p).map_err(|e| format!("{item:?}: {e}"))
        };
        let center = Vec3::new(num(0)?, num(1)?, num(2)?);
        let radius = num(3)?;
        if !(radius > 0.0 && radius <= 64.0) {
            return Err(format!("{item:?}: radius must be in (0, 64] m"));
        }
        let edit = Edit::Sphere {
            center: center.as_dvec3(),
            radius,
            material: 0,
        };
        out.push(match (kind, parts.len()) {
            ("remove", 4) => ListEdit::Brush(edit, None),
            ("place", 5) if !parts[4].is_empty() => {
                ListEdit::Brush(edit, Some(parts[4].to_string()))
            }
            ("pour", 5) if !parts[4].is_empty() => ListEdit::Pour(edit, parts[4].to_string()),
            _ => {
                return Err(format!(
                    "{item:?}: expected remove:x,y,z,r, place:x,y,z,r,material or pour:x,y,z,r,material"
                ));
            }
        });
    }
    if out.is_empty() {
        return Err("no edits given".into());
    }
    Ok(EditList(out))
}

/// A `pattern:` item's arguments.
fn parse_place(item: &str, parts: &[&str]) -> Result<PlaceSpec, String> {
    if !(8..=9).contains(&parts.len()) || parts[0].is_empty() {
        return Err(format!(
            "{item:?}: expected pattern:NAME,x,y,z,yaw,e0,e1,e2[,refuse|fill|overwrite]"
        ));
    }
    let num = |i: usize| crate::cli::parse_finite(parts[i]).map_err(|e| format!("{item:?}: {e}"));
    let int = |i: usize| {
        parts[i]
            .parse::<i32>()
            .map_err(|e| format!("{item:?}: extent {}: {e}", parts[i]))
    };
    let yaw = (num(4)? as f64 / 360.0 * 65536.0)
        .round()
        .rem_euclid(65536.0) as u16;
    let overlap = match parts.get(8).copied() {
        None | Some("refuse") => Overlap::Refuse,
        Some("fill") => Overlap::FillAir,
        Some("overwrite") => Overlap::Overwrite,
        Some(o) => return Err(format!("{item:?}: overlap {o:?} (refuse, fill, overwrite)")),
    };
    Ok(PlaceSpec {
        pattern: parts[0].to_string(),
        at: DVec3::new(num(1)? as f64, num(2)? as f64, num(3)? as f64),
        yaw,
        extent: [int(5)?, int(6)?, int(7)?],
        overlap,
    })
}

/// Lay `spec` as the authority would: the dry run (no movers), then the
/// command.
fn apply_place(world: &mut World, spec: &PlaceSpec) -> Result<()> {
    let pose = PlacePose {
        anchor: (spec.at * 16.0 * 256.0).round().as_i64vec3(),
        yaw: spec.yaw,
    };
    let mut cmd = world
        .patterns
        .command(&spec.pattern, pose, spec.extent)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "--edits: the content pack has no pattern {:?}",
                spec.pattern
            )
        })?;
    cmd.overlap = spec.overlap;
    cmd.serial = world.allocate_placement_serial();
    let t = Instant::now();
    world
        .place_preview(&cmd, &[])
        .and_then(|_| world.issue(CommandKind::Place(cmd)))
        .map(|out| {
            if let CommandOutcome::Placed { pieces, report, .. } = out {
                log::info!(
                    "pattern {} at {:.2}: {pieces} pieces, {} voxels, {:.2} ms",
                    spec.pattern,
                    spec.at,
                    report.written_total(),
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
        })
        .map_err(|e| anyhow::anyhow!("pattern {} at {:.2}: {e}", spec.pattern, spec.at))
}

/// Apply `edits` as edit and placement commands (with propagation),
/// logging each one's CPU cost. Fails if the world refuses one (its
/// level 0 chunks are not loaded, a placement in the way).
pub(crate) fn apply_edits(world: &mut World, edits: &EditList) -> Result<()> {
    for item in &edits.0 {
        let (e, m, pour) = match item {
            ListEdit::Brush(e, m) => (e, m.as_deref(), false),
            ListEdit::Pour(e, m) => (e, Some(m.as_str()), true),
            ListEdit::Place(p) => {
                apply_place(world, p)?;
                continue;
            }
        };
        let e = match m {
            None => *e,
            Some(text) => {
                let air_ok = matches!(e, Edit::Box { .. });
                let id = resolve_material(&world.materials, text, air_ok).ok_or_else(|| {
                    anyhow::anyhow!("--edits: the content pack has no material {text:?}")
                })?;
                e.with_material(id)
            }
        };
        let e = &e;
        let fixed = FixedEdit::from_edit(e);
        let fixed = match (pour, e) {
            (true, Edit::Sphere { center, .. }) => fixed.filling_from(
                (*center * lithium_core::consts::VOXELS_PER_METER as f64)
                    .floor()
                    .as_ivec3(),
            ),
            _ => fixed,
        };
        let t = Instant::now();
        let range = world
            .issue(CommandKind::Edit(fixed))
            .map_err(|err| anyhow::anyhow!("edit {e:?}: {err}"))?;
        log::info!(
            "edit {e:?}: level 0 chunks {:?}, {:.2} ms (apply + propagate)",
            range,
            t.elapsed().as_secs_f64() * 1000.0
        );
    }
    log::info!(
        "edited chunks: {} live, {} stored",
        world.edited.live_count(),
        world.edited.stored_count()
    );
    Ok(())
}

/// `--edit-bench N`: alternately carve and refill radius 2 m spheres at
/// jittered points around the look point and print the CPU cost of the
/// interactive path (undo snapshot + edit command + propagate) and of its
/// parts (the inner functions the command calls, timed directly).
pub(crate) fn bench(world: &mut World, camera: &Camera, n: u32) -> Result<()> {
    let Some(p) = pick(world, camera) else {
        bail!("--edit-bench: nothing under the crosshair");
    };
    let Some(fill) = world.materials.first_solid() else {
        bail!("--edit-bench: the content pack has no solid material");
    };
    let mut history = EditHistory::default();
    let mut full = Vec::new();
    let mut apply = Vec::new();
    let mut propagate = Vec::new();
    let mut snapshot_bytes = 0;
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    for i in 0..n.max(1) {
        // A golden-angle spiral of points within 3 m of the look point.
        let a = i as f32 * 2.399_963;
        let off = Vec2::from_angle(a) * (3.0 * ((i % 16) as f32 / 16.0).sqrt());
        let edit = Edit::Sphere {
            center: p.point + DVec3::new(off.x as f64, 0.0, off.y as f64),
            radius: 2.0,
            material: if i % 2 == 0 { 0 } else { fill },
        };
        if !world.edit_region_loaded(&edit) {
            bail!("--edit-bench: edit region not loaded");
        }
        let t = Instant::now();
        history.apply(world, &edit)?;
        full.push(ms(t));
        snapshot_bytes = snapshot_bytes.max(history.bytes());
        // Undo (untimed), then time the same edit in its parts.
        history.undo(world)?;
        let t = Instant::now();
        world.apply_edit(&edit)?;
        apply.push(ms(t));
        let t = Instant::now();
        if let Some((lo, hi)) = world.edit_brick_span(&edit) {
            world.propagate_bricks(lo, hi)?;
        }
        propagate.push(ms(t));
    }
    println!(
        "edit bench: {} radius 2 m spheres around {:.1} ({:.1} m away)",
        full.len(),
        p.point,
        p.hit.t
    );
    println!("  undo snapshot + apply + propagate: {}", summary(&full));
    println!("  apply (level 0 only):              {}", summary(&apply));
    println!(
        "  propagate (whole brick span):      {}",
        summary(&propagate)
    );
    println!(
        "  undo snapshot: up to {:.0} KB per edit",
        snapshot_bytes as f64 / 1024.0
    );
    Ok(())
}

/// Mean, median, p99 and maximum of millisecond samples (the
/// nearest-rank rule of [`Series`], shared by every report).
pub(crate) fn summary(v: &[f64]) -> String {
    let s = v.iter().copied().collect::<Series>().summary();
    format!(
        "mean {:.2} ms, median {:.2}, p99 {:.2}, max {:.2}",
        s.mean, s.p50, s.p99, s.max
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::testutil::mat::STONE;

    #[test]
    fn parses_edit_lists() {
        let l = parse_edits("remove:1,2,-3,2.5; place:0,0,0,1,stone;place:1,1,1,0.5,4").unwrap();
        assert_eq!(l.0.len(), 3);
        assert_eq!(
            l.0[0],
            ListEdit::Brush(
                Edit::Sphere {
                    center: DVec3::new(1.0, 2.0, -3.0),
                    radius: 2.5,
                    material: 0
                },
                None
            )
        );
        assert!(matches!(&l.0[1], ListEdit::Brush(_, Some(s)) if s == "stone"));
        let w = parse_edits("pour:1,2,3,1,water").unwrap();
        assert!(
            matches!(&w.0[0], ListEdit::Pour(Edit::Sphere { radius, .. }, s) if *radius == 1.0 && s == "water")
        );
        assert!(parse_edits("pour:1,2,3,1").is_err());
        let p = parse_edits("pattern:brick_running,1,2,3,90,4,2,0,fill").unwrap();
        assert_eq!(
            p.0[0],
            ListEdit::Place(PlaceSpec {
                pattern: "brick_running".into(),
                at: DVec3::new(1.0, 2.0, 3.0),
                yaw: 16384,
                extent: [4, 2, 0],
                overlap: Overlap::FillAir,
            })
        );
        assert!(parse_edits("pattern:brick_running,1,2,3,90,4,2").is_err());
        assert!(parse_edits("pattern:brick_running,1,2,3,90,4,2,0,squash").is_err());
        assert!(parse_edits("place:0,0,0,1").is_err());
        assert!(parse_edits("remove:0,0,0,-1").is_err());
        // Names and ids resolve in the pack's table when applied;
        // unregistered ids are refused, air only in a box.
        let mut pack = lithium_core::testutil::palette();
        let mine = pack
            .register(
                "mine",
                lithium_core::GpuMaterial::diffuse_srgb([1.0; 3]),
                Default::default(),
            )
            .unwrap();
        assert_eq!(resolve_material(&pack, "stone", false), Some(STONE));
        assert_eq!(resolve_material(&pack, "4", false), Some(4));
        assert_eq!(resolve_material(&pack, "mine", false), Some(mine));
        assert_eq!(resolve_material(&pack, "unobtainium", false), None);
        assert_eq!(resolve_material(&pack, "200", false), None);
        assert_eq!(resolve_material(&pack, "air", false), None);
        assert_eq!(resolve_material(&pack, "air", true), Some(0));
        // No NaN or infinite coordinates.
        assert!(parse_edits("remove:nan,0,0,1").is_err());
        assert!(parse_edits("remove:0,inf,0,1").is_err());
        assert!(parse_edits("").is_err());
    }
}
