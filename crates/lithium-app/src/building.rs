//! The building tool (building.md "The building tool"): lays the content
//! pack's patterns through the `Place` command, beside the brushes.
//! Holding the build item switches it on; right press, drag and release
//! lays a wall, a floor or a pane rectangle; left click takes the piece
//! under the crosshair out (`RemovePiece`). The pose comes from the pick
//! and the camera's yaw (free mode) or from the next slot of the placement
//! under the crosshair (snap mode, Q with the item held); the F1 panel sets
//! the overlap mode and,. turn the yaw (Shift: coarse). Every frame the
//! tool plans the command and keeps the world's dry run of it for the
//! preview (`build_overlay.rs`).

use std::time::{Duration, Instant};

use glam::{DVec3, I64Vec3, IVec3};
use lithium_core::place::rotate::Yaw;
use lithium_core::place::{
    LocalBox, MAX_PATTERN_MATERIALS, Overlap, PlaceCommand, PlacePose, PlacePreview, RemovePiece,
    SlotKind, piece_boxes,
};
use lithium_core::sweep::Aabb;
use lithium_core::{CommandError, CommandOutcome, World};

use crate::net::Authority;
use lithium_render::Camera;

use crate::brush::Pick;
use crate::scene::Scene;

/// Yaw fine step (turns/65536): 1/128 turn, about 2.8°.
pub(crate) const YAW_FINE: u16 = 512;
/// Yaw coarse step: an eighth turn.
pub(crate) const YAW_COARSE: u16 = 8192;
/// The dry run is repeated this often while the command stays the same
/// (the world around it may change).
const PREVIEW_REFRESH: Duration = Duration::from_millis(250);
/// Most pieces the preview outlines.
pub(crate) const MAX_OUTLINE_PIECES: usize = 512;
/// How far from the pick snap mode looks for a placement record
/// (voxels).
const SNAP_REACH: i32 = 16;
/// Serial of a previewed command (never a real record's: the authority
/// allocates from 1 upwards).
const PREVIEW_SERIAL: u64 = u64::MAX;

/// Where this frame's pose came from (the HUD shows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PoseSource {
    /// Free mode: the pick and the camera's yaw.
    Free,
    /// Snap mode: a next slot of a placement.
    Snapped(SlotKind),
    /// Snap mode with nothing to snap to: free for this frame.
    NoSnap,
}

impl PoseSource {
    /// The HUD's words.
    pub(crate) fn name(self) -> &'static str {
        match self {
            PoseSource::Free => "free",
            PoseSource::Snapped(SlotKind::Next) => "snap: next",
            PoseSource::Snapped(SlotKind::Previous) => "snap: previous",
            PoseSource::Snapped(SlotKind::Above) => "snap: above",
            PoseSource::Snapped(SlotKind::Beside) => "snap: beside",
            PoseSource::NoSnap => "snap: nothing near, free",
        }
    }
}

/// The overlap mode's name.
pub(crate) fn overlap_name(o: Overlap) -> &'static str {
    match o {
        Overlap::Refuse => "refuse",
        Overlap::FillAir => "fill air",
        Overlap::Overwrite => "overwrite",
    }
}

/// This frame's planned placement and the world's dry run of it.
#[derive(Debug)]
pub(crate) struct Planned {
    /// The command (serial [`PREVIEW_SERIAL`] until issued).
    pub cmd: PlaceCommand,
    /// What it would write, or why it is refused.
    pub result: Result<PlacePreview, CommandError>,
    /// The pieces' local boxes, for the outline.
    pub boxes: Vec<(u32, LocalBox)>,
    /// Where the pose came from.
    pub source: PoseSource,
    /// The dry run in words (`build_overlay::describe`).
    pub text: String,
    /// When the dry run ran.
    at: Instant,
}

/// A right-button drag in progress: the pose at the press.
#[derive(Debug, Clone, Copy)]
struct Drag {
    pose: PlacePose,
    source: PoseSource,
    /// The voxel the press picked (one out from the face).
    start: IVec3,
}

/// The building tool's settings and this frame's plan.
#[derive(Debug, Default)]
pub(crate) struct BuildTool {
    /// The tool replaces the brushes on both buttons (the build item is
    /// held).
    pub active: bool,
    /// The selected pattern (id in `World::patterns`).
    pub pattern: Option<u16>,
    /// Material per slot; 0 takes the pattern's default.
    pub materials: [u8; MAX_PATTERN_MATERIALS],
    /// What happens to solid voxels in the way (F1 panel).
    pub overlap: Overlap,
    /// Snap to the placement under the crosshair (Q) instead of free.
    pub snap: bool,
    /// Turns/65536 added to the camera's yaw (the `,` and `.` keys).
    pub yaw_offset: u16,
    /// Tint placed pieces near the crosshair by piece colour (F1 panel).
    pub tint: bool,
    /// The players' boxes a placement may not overlap (refreshed every
    /// frame).
    pub movers: Vec<Aabb>,
    drag: Option<Drag>,
    /// This frame's plan (none without a pick or a pattern).
    pub plan: Option<Planned>,
    /// The HUD's line while the tool is on.
    pub hud_line: String,
}

/// The camera's yaw as a placement yaw: local +x along the camera's
/// horizontal right, so a wall runs across the view.
pub(crate) fn camera_yaw(camera: &Camera) -> u16 {
    let r = camera.right();
    // Local +x goes to world (cos, 0, -sin) (`rotate.rs`).
    let a = (-r.z).atan2(r.x) as f64;
    let turns = a / std::f64::consts::TAU;
    (turns * 65536.0).round().rem_euclid(65536.0) as u16
}

/// The level 0 voxel one out from the picked face, and the picked one.
fn pick_voxels(pick: &Pick) -> (IVec3, IVec3) {
    let p = pick.point * lithium_core::consts::VOXELS_PER_METER as f64;
    let n = pick.normal.as_dvec3() * 0.5;
    ((p + n).floor().as_ivec3(), (p - n).floor().as_ivec3())
}

/// A placement anchor in world metres.
fn anchor_m(anchor: I64Vec3) -> DVec3 {
    anchor.as_dvec3() / (256.0 * lithium_core::consts::VOXELS_PER_METER as f64)
}

impl BuildTool {
    /// Pick the first pattern of the pack once one exists.
    pub(crate) fn ensure_pattern(&mut self, world: &World) {
        if self.pattern.is_none_or(|p| world.patterns.get(p).is_none()) {
            self.pattern = (!world.patterns.is_empty()).then_some(0);
            self.materials = [0; MAX_PATTERN_MATERIALS];
        }
    }

    /// The pose a placement at `pick` takes now: snap's nearest next slot
    /// or the free pose.
    fn pose(&self, world: &World, camera: &Camera, pick: &Pick) -> (PlacePose, PoseSource) {
        let (out, inside) = pick_voxels(pick);
        if self.snap {
            let serial = world
                .placement_at(inside)
                .or_else(|| world.placements_near(out, SNAP_REACH).last().copied());
            let best = serial.and_then(|s| {
                world.next_slots(s).into_iter().min_by(|a, b| {
                    let d = |p: &PlacePose| anchor_m(p.anchor).distance_squared(pick.point);
                    d(&a.1).total_cmp(&d(&b.1))
                })
            });
            if let Some((kind, pose)) = best {
                return (pose, PoseSource::Snapped(kind));
            }
        }
        let pose = PlacePose {
            anchor: out.as_i64vec3() * 256,
            yaw: camera_yaw(camera).wrapping_add(self.yaw_offset),
        };
        let source = if self.snap {
            PoseSource::NoSnap
        } else {
            PoseSource::Free
        };
        (pose, source)
    }

    /// The command for this frame: the drag's extent from its start to
    /// the pick (the pattern's units), or one unit.
    fn command(&self, world: &World, pick: &Pick, pose: PlacePose) -> Option<PlaceCommand> {
        let id = self.pattern?;
        let pattern = world.patterns.get(id)?.clone();
        let (mut pose, mut extent) = (pose, pattern.drag_extent(IVec3::ONE));
        if let Some(d) = self.drag {
            let (out, _) = pick_voxels(pick);
            let yaw = Yaw::new(pose.yaw);
            let local = yaw.to_local((out - d.start).as_i64vec3() * 256);
            let delta = IVec3::new(
                (local.x as f64 / 256.0).round() as i32,
                (local.y as f64 / 256.0).round() as i32,
                (local.z as f64 / 256.0).round() as i32,
            );
            let size = delta.abs() + 1;
            extent = pattern.drag_extent(size);
            // A drag the other way: the far end stays at the press.
            let mut cmd = world.patterns.command(pattern.name(), pose, extent)?;
            let len = pattern.bounds(&cmd).max;
            let mut shift = IVec3::ZERO;
            for i in 0..3 {
                let mut flat = size;
                flat[i] = 1;
                if delta[i] < 0 && pattern.drag_extent(flat) != extent {
                    shift[i] = 1 - len[i];
                }
            }
            pose.anchor += yaw.to_world(shift.as_i64vec3() * 256);
            cmd.anchor = pose.anchor;
            return Some(self.finish(cmd));
        }
        let cmd = world.patterns.command(pattern.name(), pose, extent)?;
        Some(self.finish(cmd))
    }

    /// The tool's materials, overlap mode and seed on `cmd`.
    fn finish(&self, mut cmd: PlaceCommand) -> PlaceCommand {
        for (slot, &m) in self.materials.iter().enumerate() {
            if m != 0 {
                cmd.materials[slot] = m;
            }
        }
        cmd.overlap = self.overlap;
        // Stone cells differ from place to place, the same in the preview
        // and the placement.
        let a = cmd.anchor;
        cmd.seed =
            lithium_core::hash::mix64((a.x ^ a.y.rotate_left(21) ^ a.z.rotate_left(42)) as u64)
                as u32;
        cmd.serial = PREVIEW_SERIAL;
        cmd
    }

    /// Plan this frame's placement at `pick` and run the dry run when the
    /// command changed (or every [`PREVIEW_REFRESH`]).
    pub(crate) fn update(
        &mut self,
        world: &World,
        camera: &Camera,
        pick: Option<&Pick>,
        now: Instant,
    ) {
        self.ensure_pattern(world);
        let planned = pick.filter(|p| p.hit.object.is_none()).and_then(|p| {
            let (pose, source) = match self.drag {
                Some(d) => (d.pose, d.source),
                None => self.pose(world, camera, p),
            };
            self.command(world, p, pose).map(|c| (c, source))
        });
        let Some((cmd, source)) = planned else {
            self.plan = None;
            self.refresh_hud(None);
            return;
        };
        let fresh = match &mut self.plan {
            Some(p) if p.cmd == cmd => {
                p.source = source;
                now - p.at >= PREVIEW_REFRESH
            }
            _ => {
                let mut boxes = self.plan.take().map(|p| p.boxes).unwrap_or_default();
                if let Some(pattern) = world.patterns.get(cmd.pattern) {
                    piece_boxes(pattern.as_ref(), &cmd, MAX_OUTLINE_PIECES, &mut boxes);
                }
                self.plan = Some(Planned {
                    cmd,
                    result: Err(CommandError::Unloaded),
                    boxes,
                    source,
                    text: String::new(),
                    at: now,
                });
                true
            }
        };
        if fresh && let Some(p) = &mut self.plan {
            p.result = world.place_preview(&p.cmd, &self.movers);
            p.at = now;
            p.text = crate::build_overlay::describe(world, p);
        }
        self.refresh_hud(Some(source));
    }

    /// Write the HUD's line.
    fn refresh_hud(&mut self, source: Option<PoseSource>) {
        use std::fmt::Write as _;
        self.hud_line.clear();
        if !self.active {
            return;
        }
        let deg = |y: u16| y as f64 / 65536.0 * 360.0;
        let yaw = self.plan.as_ref().map_or(self.yaw_offset, |p| p.cmd.yaw);
        let _ = write!(
            self.hud_line,
            "build · {} (Q) · {} · yaw {:.0}°",
            source.map_or(if self.snap { "snap" } else { "free" }, PoseSource::name),
            overlap_name(self.overlap),
            deg(yaw),
        );
    }

    /// Right button down: the drag starts at the current pose.
    pub(crate) fn press(&mut self, world: &World, camera: &Camera, pick: Option<&Pick>) {
        let Some(p) = pick.filter(|p| p.hit.object.is_none()) else {
            return;
        };
        let (pose, source) = self.pose(world, camera, p);
        self.drag = Some(Drag {
            pose,
            source,
            start: pick_voxels(p).0,
        });
    }

    /// Drop a drag without placing (focus lost, tool switched).
    pub(crate) fn cancel(&mut self) {
        self.drag = None;
    }

    /// Right button up: lay the planned placement as one undo step.
    /// Returns the status line.
    pub(crate) fn release(&mut self, world: &mut World, history: &mut Authority) -> String {
        if self.drag.take().is_none() {
            return String::new();
        }
        let Some(plan) = self.plan.take() else {
            return "build: nothing under the crosshair".into();
        };
        let mut cmd = plan.cmd;
        cmd.serial = world.allocate_placement_serial();
        history.begin_stroke();
        let out = history.place(world, &cmd, &self.movers);
        history.end_stroke();
        match out {
            Ok(CommandOutcome::Placed { pieces, report, .. }) => {
                format!("placed {pieces} pieces ({} voxels)", report.written_total())
            }
            Ok(_) => String::new(),
            Err(e) => refusal("place", &e),
        }
    }

    /// Left click: take the piece under the crosshair out, as one undo
    /// step. Returns the status line.
    pub(crate) fn remove(
        world: &mut World,
        history: &mut Authority,
        pick: Option<&Pick>,
    ) -> String {
        let Some(p) = pick.filter(|p| p.hit.object.is_none()) else {
            return "remove piece: nothing under the crosshair".into();
        };
        let voxel = pick_voxels(p).1;
        history.begin_stroke();
        let out = history.remove_piece(world, &RemovePiece { voxel });
        history.end_stroke();
        match out {
            Ok(CommandOutcome::PieceRemoved(report)) => {
                format!("piece removed ({} voxels)", report.replaced_total())
            }
            Ok(_) => String::new(),
            Err(e) => refusal("remove piece", &e),
        }
    }

    /// Turn the yaw by `steps` (positive: counter-clockwise from above).
    pub(crate) fn turn(&mut self, steps: i32, coarse: bool) {
        let step = if coarse { YAW_COARSE } else { YAW_FINE };
        self.yaw_offset = self
            .yaw_offset
            .wrapping_add((steps * step as i32).rem_euclid(65536) as u16);
    }
}

/// The status line for a refused placement or removal: the brushes'
/// wording for unloaded terrain.
pub(crate) fn refusal(what: &str, e: &CommandError) -> String {
    match e {
        CommandError::Unloaded => format!("{what} skipped: terrain not loaded there yet"),
        e => format!("{what} refused: {e}"),
    }
}

/// The boxes of every player a placement may not overlap, into `out`.
pub(crate) fn movers(scene: &Scene, out: &mut Vec<Aabb>) {
    out.clear();
    let Some(sys) = scene.session.entities_as::<lithium_entity::EntitySystem>() else {
        return;
    };
    for (_, t, _) in sys.entities.iter() {
        out.push(lithium_entity::walker::player_box(sys.config(), t.position));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yaw_turns_wrap() {
        let mut t = BuildTool::default();
        t.turn(-1, true);
        assert_eq!(t.yaw_offset, 0u16.wrapping_sub(YAW_COARSE));
        t.turn(1, true);
        t.turn(3, false);
        assert_eq!(t.yaw_offset, 3 * YAW_FINE);
    }

    #[test]
    fn camera_yaw_runs_walls_across_the_view() {
        let mut c = Camera::default();
        for yaw in [0.0f32, 0.7, 2.0, -2.5] {
            c.yaw = yaw;
            let y = Yaw::new(camera_yaw(&c));
            let along = y
                .to_world(I64Vec3::new(1 << 20, 0, 0))
                .as_dvec3()
                .normalize();
            assert!(along.dot(c.right().as_dvec3()) > 0.9999, "{yaw}: {along}");
        }
    }
}
