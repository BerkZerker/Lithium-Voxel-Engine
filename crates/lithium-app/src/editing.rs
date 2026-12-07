//! The interactive edit tool: per-frame pick, click and hold to paint
//! with a rate limit, the break tool (force presets, D3; held, a tool
//! with a swing time hits again every `swing_s`), undo/redo
//! (ARCHITECTURE §9 "Editing").

use std::time::{Duration, Instant};

use lithium_core::destruct::{MAX_DEBRIS_OBJECTS, ToolPreset, ToolRegistry};
use lithium_core::{CommandError, Edit, FixedEdit, World};
use lithium_render::Camera;

use crate::brush::{Brush, EditMode, PICK_DISTANCE, Pick, pick_as_rendered};
use crate::destroying::Destroyer;

/// Minimum time between two edits while a button is held.
const PAINT_INTERVAL: Duration = Duration::from_millis(50);
/// While painting, the brush must move this fraction of its radius
/// (at least one voxel) before the next dab.
const PAINT_MIN_MOVE: f32 = 0.25;
/// The status of a click that picks nothing: no surface within
/// [`PICK_DISTANCE`] (water placed from high up did nothing and said
/// nothing).
const OUT_OF_REACH: &str = "nothing within reach (64 m)";

/// Brush, pick, held button, history and the last edit's cost.
#[derive(Debug, Default)]
pub(crate) struct EditTool {
    /// Current brush.
    pub brush: Brush,
    /// Surface under the crosshair this frame.
    pub pick: Option<Pick>,
    /// Undo/redo stacks, or the way to the server (a client).
    pub history: crate::net::Authority,
    /// Button held (painting), if any.
    held: Option<EditMode>,
    /// Time and brush centre of the last dab of the current stroke.
    last_dab: Option<(Instant, glam::DVec3)>,
    /// The break tool's last swing of the held button.
    swing: Option<Swing>,
    /// Break tool swings since start, at a hit or in the air (the held
    /// view replays its swing at each).
    pub swings: u64,
    /// CPU time of the last edit (snapshot + apply + propagate), ms.
    pub last_edit_ms: f32,
    /// Edits applied since start.
    pub edits_applied: u64,
    /// A short status line for the overlay (last error or action).
    pub status: String,
    /// The break tool's presets (the content pack's `tools.toml`).
    pub tools: ToolRegistry,
    /// The gusts the gust items issue (the pack's `[[gust]]`s, by
    /// name; the first when the name is missing).
    pub gusts: lithium_core::command::GustRegistry,
    /// Destroy events waiting for their result.
    pub destroyer: Destroyer,
    /// The building tool (the build item).
    pub build: crate::building::BuildTool,
    /// The objects item: what the player carries (`crate::carry`).
    pub carry: crate::carry::CarryTool,
}

impl EditTool {
    /// An edit tool with the content pack's tools and gusts and its
    /// first solid material in the brush.
    pub(crate) fn with_tools(
        tools: &ToolRegistry,
        gusts: &lithium_core::command::GustRegistry,
        materials: &lithium_core::MaterialRegistry,
    ) -> Self {
        let mut t = Self::default();
        t.brush.material = materials.first_solid().unwrap_or_default();
        t.tools = tools.clone();
        t.gusts = gusts.clone();
        t
    }

    /// A mouse button went down: start a stroke and dab immediately.
    pub(crate) fn press(&mut self, mode: EditMode) {
        if self.held.is_some() {
            return;
        }
        self.held = Some(mode);
        self.last_dab = None;
        self.swing = None;
        self.history.begin_stroke();
    }

    /// The button went up (or focus was lost): finish the stroke.
    pub(crate) fn release(&mut self) {
        self.build.cancel();
        if self.held.take().is_some() {
            self.history.end_stroke();
        }
    }

    /// The held button's mode, if any.
    pub(crate) fn held_mode(&self) -> Option<EditMode> {
        self.held
    }

    /// The selected break preset.
    pub(crate) fn preset(&self) -> &ToolPreset {
        let i = self
            .brush
            .breaking
            .preset
            .min(self.tools.len().saturating_sub(1));
        self.tools
            .at(i)
            .expect("edit tool invariant: the tool registry is not empty")
    }

    /// The break tool while its button is held: a swing at the press
    /// and, for a tool with a swing time, one every `swing_s` after it
    /// ([`next_swing`]). A swing at a terrain pick hits it; one at
    /// nothing or at an object only swings. The hits of one hold are one
    /// undo step (the press's stroke).
    fn swing_break(&mut self, world: &mut World, now: Instant) {
        let every = Duration::from_secs_f32(self.preset().swing_s.max(0.0));
        let target = self.pick.filter(|p| p.hit.object.is_none());
        let Some(at) = next_swing(self.swing, every, target.is_some(), now) else {
            return;
        };
        self.swings += 1;
        self.swing = Some(Swing {
            at,
            hit: target.is_some(),
        });
        match (target, self.pick) {
            (Some(p), _) => self.break_dab(world, &p),
            (None, Some(_)) => set_status(
                &mut self.status,
                "objects cannot be edited (the pick is on an object)",
            ),
            (None, None) => set_status(&mut self.status, OUT_OF_REACH),
        }
    }

    /// One break event at the pick: the preset's command at the picked
    /// level 0 voxel, aimed along the view.
    fn break_dab(&mut self, world: &mut World, pick: &Pick) {
        let preset = self.preset().clone();
        // The first voxel that carries force (through grass and leaves).
        let Some(origin) = world.destroy_aim(pick.ray, PICK_DISTANCE) else {
            set_status(
                &mut self.status,
                "break: nothing solid within reach at level 0",
            );
            return;
        };
        let seed = self.destroyer.next_seed(world);
        if self.history.is_remote() {
            // A client: the server names the debris and plans the event
            // (networking.md §7); the serial here only says "make objects".
            let cmd = preset
                .command(origin, pick.ray.dir, self.brush.breaking.force, seed)
                .with_serial(0);
            self.history.send_destroy(cmd);
            return;
        }
        // The authority names the event's debris objects up front.
        let serial = world.allocate_object_serials(MAX_DEBRIS_OBJECTS);
        let cmd = preset
            .command(origin, pick.ray.dir, self.brush.breaking.force, seed)
            .with_serial(serial);
        self.destroyer.issue(cmd);
        // A dig lands this frame: its plan is back within the wait.
        self.drain_destroys(world);
    }

    /// Start, collect and apply pending destroy events.
    fn drain_destroys(&mut self, world: &mut World) {
        if let Some(msg) = self.destroyer.update(world, &mut self.history) {
            self.status = msg;
        } else if let Some(last) = &self.destroyer.last {
            self.last_edit_ms = last.apply_ms;
        }
    }

    /// Once per frame after the camera moved: pick, and dab if painting.
    /// `trace_distance` maps `(level, configured distance)` to the one the
    /// GPU renders with (`RenderSettings::trace_distance`), so the pick
    /// hits the surface on screen; `moving` is the moving water drawn
    /// (the renderer's input, `None` without a renderer), which the pick
    /// stops at.
    pub(crate) fn update(
        &mut self,
        world: &mut World,
        camera: &Camera,
        now: Instant,
        trace_distance: impl Fn(usize, f32) -> f32,
        sway: &lithium_core::sway::SwayParams,
        moving: Option<&lithium_core::water::MovingWater>,
    ) {
        self.pick = pick_as_rendered(world, camera, trace_distance, Some(sway), moving);
        self.drain_destroys(world);
        if self.build.active {
            self.build.update(world, camera, self.pick.as_ref(), now);
            return;
        }
        let Some(mode) = self.held else {
            return;
        };
        if self.brush.breaking.active {
            if mode == EditMode::Remove {
                self.swing_break(world, now);
            }
            return;
        }
        let Some(p) = self.pick else {
            if self.last_dab.is_none() {
                set_status(&mut self.status, OUT_OF_REACH);
            }
            return;
        };
        if p.hit.object.is_some() {
            set_status(
                &mut self.status,
                "objects cannot be edited (the pick is on an object)",
            );
            return;
        }
        let edit = self.brush.edit(&p, mode);
        let center = edit_center(&edit);
        if let Some((t, c)) = self.last_dab {
            let min_move = (self.brush.radius * PAINT_MIN_MOVE).max(1.0 / 16.0);
            if now - t < PAINT_INTERVAL || c.distance(center) < min_move as f64 {
                return;
            }
        }
        self.last_dab = Some((now, center));
        let command = self.brush.command(&p, mode, &world.materials);
        self.apply(world, &command);
    }

    /// Apply one edit through the history (an edit command); the world
    /// refuses it while the level 0 chunks it touches are still
    /// streaming in.
    fn apply(&mut self, world: &mut World, edit: &FixedEdit) {
        let t = Instant::now();
        match self.history.apply_fixed(world, edit) {
            Ok(_) => {
                self.last_edit_ms = t.elapsed().as_secs_f32() * 1000.0;
                self.edits_applied += 1;
                self.status.clear();
            }
            Err(CommandError::Unloaded) => set_status(
                &mut self.status,
                "edit skipped: terrain not loaded there yet",
            ),
            Err(e) => {
                log::warn!("edit failed: {e}");
                self.status = format!("edit failed: {e}");
            }
        }
    }

    /// Undo the last stroke (Ctrl+Z).
    pub(crate) fn undo(&mut self, world: &mut World) {
        self.release();
        self.status = match self.history.undo(world) {
            Ok(true) => "undone".into(),
            Ok(false) => "nothing to undo".into(),
            Err(e) => format!("undo: {e}"),
        };
    }

    /// Redo the last undone stroke (Ctrl+Y).
    pub(crate) fn redo(&mut self, world: &mut World) {
        self.release();
        self.status = match self.history.redo(world) {
            Ok(true) => "redone".into(),
            Ok(false) => "nothing to redo".into(),
            Err(e) => format!("redo: {e}"),
        };
    }
}

/// A break tool swing of the held button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Swing {
    /// When it was due (the cadence runs on from here).
    at: Instant,
    /// It hit the terrain (else it swung at nothing or an object).
    hit: bool,
}

/// When the held break tool swings next, if this frame (`now`): at the
/// press; at once when `target` (a terrain pick) comes after a swing that
/// hit nothing; and, for a tool swinging `every` (zero: one hit a press),
/// on its cadence, restarted when a frame came more than a swing late.
/// Wall clock: the hold only paces the player's input; the hits are
/// commands, and only those are recorded and replayed.
fn next_swing(last: Option<Swing>, every: Duration, target: bool, now: Instant) -> Option<Instant> {
    let Some(last) = last else {
        return Some(now);
    };
    if target && !last.hit {
        return Some(now);
    }
    if every.is_zero() {
        return None;
    }
    let due = last.at + every;
    match now.checked_duration_since(due) {
        Some(late) if late < every => Some(due),
        Some(_) => Some(now),
        None => None,
    }
}

/// A representative centre of an edit (for the paint distance check).
pub(crate) fn edit_center(edit: &Edit) -> glam::DVec3 {
    match *edit {
        Edit::Sphere { center, .. } | Edit::Cylinder { center, .. } => center,
        Edit::Box { min, max, .. } => (min + max) * 0.5,
    }
}

/// Set `status` to `msg`, reusing its buffer and writing nothing when it
/// already says that: the object message is set every frame while painting
/// on an object (avoids allocating a new `String` per frame).
fn set_status(status: &mut String, msg: &str) {
    if status != msg {
        status.clear();
        status.push_str(msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeating_a_status_does_not_reallocate() {
        let mut s = String::new();
        set_status(&mut s, "objects cannot be edited");
        let ptr = s.as_ptr();
        for _ in 0..10 {
            set_status(&mut s, "objects cannot be edited");
        }
        assert_eq!(s.as_ptr(), ptr);
        set_status(&mut s, "edit");
        assert_eq!(s, "edit");
    }

    #[test]
    fn a_held_tool_swings_on_its_cadence_and_hits_as_soon_as_it_aims() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let every = ms(600);
        let swing = |at, hit| Some(Swing { at, hit });
        // The press swings at once, at a target or not.
        assert_eq!(next_swing(None, every, true, t0), Some(t0));
        assert_eq!(next_swing(None, every, false, t0), Some(t0));
        // Then every 600 ms on the cadence, not the frame that saw it.
        assert_eq!(next_swing(swing(t0, true), every, true, t0 + ms(599)), None);
        assert_eq!(
            next_swing(swing(t0, true), every, true, t0 + ms(610)),
            Some(t0 + every)
        );
        // In the air it keeps swinging, and a target is hit as soon as
        // the crosshair lands on it.
        assert_eq!(
            next_swing(swing(t0, true), every, false, t0 + ms(600)),
            Some(t0 + every)
        );
        assert_eq!(
            next_swing(swing(t0, false), every, true, t0 + ms(100)),
            Some(t0 + ms(100))
        );
        // A frame over a swing late restarts the cadence.
        assert_eq!(
            next_swing(swing(t0, true), every, true, t0 + ms(1500)),
            Some(t0 + ms(1500))
        );
        // No swing time: one hit a press, even when it first swung at
        // nothing.
        let once = Duration::ZERO;
        assert_eq!(next_swing(swing(t0, true), once, true, t0 + ms(5000)), None);
        assert_eq!(
            next_swing(swing(t0, false), once, true, t0 + ms(50)),
            Some(t0 + ms(50))
        );
        assert_eq!(
            next_swing(swing(t0, false), once, false, t0 + ms(5000)),
            None
        );
    }

    #[test]
    fn a_click_that_picks_nothing_says_so() {
        assert!(OUT_OF_REACH.contains(&format!("{PICK_DISTANCE} m")));
        let mut scene = crate::scene::Scene::build_fixed(&crate::ab::tests_args()).expect("scene");
        let mut edit = EditTool::default();
        edit.update(
            &mut scene.world,
            &scene.camera,
            Instant::now(),
            |_, d| d,
            &Default::default(),
            None,
        );
        assert!(edit.pick.is_none(), "nothing streamed in, nothing to pick");
        assert!(edit.status.is_empty(), "no click, no status");
        for mode in [EditMode::Place, EditMode::Remove] {
            edit.press(mode);
            edit.update(
                &mut scene.world,
                &scene.camera,
                Instant::now(),
                |_, d| d,
                &Default::default(),
                None,
            );
            assert_eq!(edit.status, OUT_OF_REACH);
            edit.release();
            edit.status.clear();
        }
    }
}
