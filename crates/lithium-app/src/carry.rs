//! The objects item (`docs/systems/objects-physics.md`, "Carrying"):
//! right click on terrain cuts the brush region into an object and picks
//! it up, on an object picks that up; while carrying, left click throws
//! it along the view and right click drops it. Switching away from the
//! item drops it too.
//!
//! Every change goes through commands: the cut is an undoable
//! `CommandKind::Cut`, the pick-up, throw and drop are
//! `lithium.carry_object` entity commands for the player
//! (`lithium_entity::carry`), so the hold is the player's state and a
//! replay drives the object the same way. The pack's `tools.toml` `[carry]`
//! says what may be carried and how hard a throw is.
//!
//! A client's pick-up of terrain is one request, `CutAndHold`: the server
//! cuts, names the object (networking.md §7 item 2) and has the player hold
//! it within the pack's `[carry]`. The tool waits for the server's serial
//! (`ClientEvent::Cut`, [`answer`]) and for the world to pass the cut's
//! step, then shows what the player holds.
//!
//! Presentation: the camera's look is the frame's and the world's steps
//! are a step or more behind it, so the renderer draws the carried
//! object moved by the gap between where the camera holds it now and
//! where the world's last step held it
//! ([`CarryTool::shift`], `Renderer::set_carried`).

use glam::DVec3;
use lithium_core::command::CommandError;
use lithium_core::{CutCommand, FixedEdit};
use lithium_entity::carry::hold_look;
use lithium_entity::{CARRY_OBJECT, CarryOrder, EntityId, EntitySystem, Holding, carry_payload};
use lithium_render::Camera;

use crate::actions::Action;
use crate::brush::EditMode;
use crate::editing::EditTool;
use crate::scene::Scene;

/// Largest presentation shift, metres: past it (a teleport, a long held
/// frame) the object is drawn where the world has it.
const MAX_SHIFT_M: f64 = 4.0;

/// An object the player carries.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Held {
    /// Its serial.
    pub serial: u64,
    /// How far in front of the eye its centre is held, metres.
    pub distance_m: f32,
}

/// The objects item's state (presentation; the hold itself is the
/// player entity's).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CarryTool {
    /// What the player carries.
    pub held: Option<Held>,
    /// Where the world's last step held it (read while the world is home).
    target: Option<DVec3>,
    /// A client's cut to pick up once the server has named it.
    waiting: Option<Waiting>,
}

/// A client's cut on its way through the server.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Waiting {
    /// Sent with this serial; the server has not answered.
    Asked(u64),
    /// The server's serial for it and the step it applies at.
    Named { serial: u64, step: u64 },
}

impl CarryTool {
    /// The carried object and how far from its world pose to draw it for
    /// `camera`: where the camera holds it now less where the world's
    /// last step held it.
    pub(crate) fn shift(&self, camera: &Camera) -> Option<(u64, DVec3)> {
        let held = self.held?;
        let target = self.target?;
        let look = hold_look(camera.yaw, camera.pitch).as_dvec3();
        let shift = camera.position + look * held.distance_m as f64 - target;
        (shift.length() <= MAX_SHIFT_M).then_some((held.serial, shift))
    }
}

/// Primary or secondary pressed with the objects item: right picks up or
/// drops, left throws what is carried. Returns whether the press was
/// used (a left click carrying nothing digs as usual).
pub(crate) fn press(
    action: Action,
    scene: &mut Scene,
    edit: &mut EditTool,
    player: Option<EntityId>,
) -> bool {
    let Some(player) = player else {
        if action == Action::Secondary {
            edit.status = "objects: no player to carry with".into();
        }
        return action == Action::Secondary;
    };
    if edit.carry.waiting.is_some() {
        if action == Action::Secondary {
            edit.status = "carry: waiting for the server's cut".into();
        }
        return action == Action::Secondary;
    }
    match (action, edit.carry.held) {
        (Action::Secondary, Some(_)) => release(scene, edit, player, false),
        (Action::Primary, Some(_)) => release(scene, edit, player, true),
        (Action::Secondary, None) => pick_up(scene, edit, player),
        _ => return false,
    }
    true
}

/// Let go of the carried object, if any (dropped at rest): switching to
/// another item.
pub(crate) fn drop_held(scene: &mut Scene, edit: &mut EditTool, player: Option<EntityId>) {
    // A cut still on its way stays an object, not carried.
    edit.carry.waiting = None;
    if let (Some(_), Some(player)) = (edit.carry.held, player) {
        release(scene, edit, player, false);
    }
}

/// Pick up the object under the crosshair, or cut the brush region of
/// the terrain there into one and pick that up.
fn pick_up(scene: &mut Scene, edit: &mut EditTool, player: EntityId) {
    let Some(p) = edit.pick else {
        edit.status = "carry: nothing under the crosshair".into();
        return;
    };
    let serial = match p.hit.object {
        Some(serial) => serial,
        None => {
            edit.release();
            let region = edit.brush.edit(&p, EditMode::Remove);
            let world = &mut scene.world;
            if !world.edit_region_loaded(&region) {
                edit.status = "carry: terrain not loaded there yet".into();
                return;
            }
            let cut = CutCommand::at_rest(
                FixedEdit::from_edit(&region),
                world.allocate_object_serial(),
            );
            if edit.history.send_cut_and_hold(&cut) {
                edit.carry.waiting = Some(Waiting::Asked(cut.serial));
                edit.status = "carry: cutting".into();
                return;
            }
            match edit.history.cut(world, &cut) {
                Ok(Some(serial)) => serial,
                Ok(None) => {
                    edit.status = "carry: nothing solid in the brush".into();
                    return;
                }
                Err(e) => {
                    edit.status = format!("carry: {e}");
                    return;
                }
            }
        }
    };
    hold(scene, edit, player, serial);
}

/// Pick up the object `serial` if the pack allows carrying it.
fn hold(scene: &mut Scene, edit: &mut EditTool, player: EntityId, serial: u64) {
    let Some(o) = scene.world.object(serial) else {
        edit.status = "carry: that object is gone".into();
        return;
    };
    let limits = scene.pack.carry;
    let voxels = o.shape.voxel_count;
    if let Err(why) = limits.allows(o) {
        // A cut that cannot be carried stays an object and falls.
        edit.status = format!("carry: {voxels} voxels, {why}");
        return;
    }
    let distance_m = limits.distance_m(o);
    let order = CarryOrder::Hold {
        object: serial,
        distance_m,
    };
    match issue(scene, edit, player, order) {
        Ok(()) => carrying(scene, edit, Held { serial, distance_m }),
        Err(e) => edit.status = format!("carry: {e}"),
    }
}

/// Carry `held` from now on.
fn carrying(scene: &Scene, edit: &mut EditTool, held: Held) {
    edit.carry = CarryTool {
        held: Some(held),
        target: None,
        waiting: None,
    };
    let o = scene.world.object(held.serial);
    edit.status = format!(
        "carrying {} voxels ({:.0} kg): left throws, right drops",
        o.map_or(0, |o| o.shape.voxel_count),
        o.map_or(0.0, |o| o.mass)
    );
}

/// A client's cut and hold has been applied: carry what the server had
/// the player hold, or say why it holds nothing.
fn cut_applied(scene: &Scene, edit: &mut EditTool, player: EntityId, serial: u64) {
    edit.carry.waiting = None;
    if let Some(held) = holding(scene, Some(player)).filter(|h| h.serial == serial) {
        carrying(scene, edit, held);
        return;
    }
    edit.status = match scene.world.object(serial) {
        None => "carry: nothing solid in the brush".into(),
        Some(o) => match scene.pack.carry.allows(o) {
            Err(why) => format!("carry: {} voxels, {why}", o.shape.voxel_count),
            Ok(()) => "carry: the server did not hold it".into(),
        },
    };
}

/// What `player`'s entity holds.
fn holding(scene: &Scene, player: Option<EntityId>) -> Option<Held> {
    let id = player?;
    let p = scene
        .session
        .entities_as::<EntitySystem>()?
        .entities
        .player(id)?;
    match p.holding {
        Holding::Object { object, distance } => Some(Held {
            serial: object,
            distance_m: distance as f32 / lithium_entity::carry::CARRY_SCALE,
        }),
        _ => None,
    }
}

/// Throw (`throw`) or drop what is carried.
fn release(scene: &mut Scene, edit: &mut EditTool, player: EntityId, throw: bool) {
    let Some(held) = edit.carry.held else {
        return;
    };
    let speed_m_s = match scene.world.object(held.serial) {
        Some(o) if throw => scene.pack.carry.throw_speed(o.mass),
        _ => 0.0,
    };
    edit.carry = CarryTool::default();
    edit.status = match issue(scene, edit, player, CarryOrder::Release { speed_m_s }) {
        Ok(()) if throw => format!("threw it at {speed_m_s:.1} m/s"),
        Ok(()) => "dropped it".into(),
        Err(e) => format!("carry: {e}"),
    };
}

/// Issue `order` for `player` at its next step (through the world; a
/// client sends it to the server, whose stream brings it back).
fn issue(
    scene: &mut Scene,
    edit: &mut EditTool,
    player: EntityId,
    order: CarryOrder,
) -> Result<(), CommandError> {
    let payload = carry_payload(player, order);
    if edit.history.is_remote() {
        let kind = scene
            .world
            .commands
            .command(CARRY_OBJECT, payload)
            .ok_or(CommandError::Invalid("entity command not registered"))?;
        return edit.history.issue(&mut scene.world, kind).map(|_| ());
    }
    crate::player::issue_entity(scene, CARRY_OBJECT, payload)
}

/// The server answered the client's cut sent with serial `asked`
/// (`ClientEvent::Cut`): `applied` is its serial and step, `None` if it
/// was refused.
pub(crate) fn answer(edit: &mut EditTool, asked: u64, applied: Option<(u64, u64)>) {
    if edit.carry.waiting != Some(Waiting::Asked(asked)) {
        return;
    }
    edit.carry.waiting = applied.map(|(serial, step)| Waiting::Named { serial, step });
}

/// The player was attached (a new world, a loaded save): carry what its
/// entity holds, or nothing.
pub(crate) fn adopt(scene: &Scene, edit: &mut EditTool, player: Option<EntityId>) {
    edit.carry = CarryTool {
        held: holding(scene, player),
        ..CarryTool::default()
    };
}

/// Once a frame with the world home: remember where its last step held
/// the carried object, and let go of one that is gone (undone, fell out
/// of the world).
pub(crate) fn update(scene: &mut Scene, edit: &mut EditTool, player: Option<EntityId>) {
    let Some(player) = player else {
        return;
    };
    if let Some(Waiting::Named { serial, step }) = edit.carry.waiting
        && scene.world.clock.step > step
    {
        cut_applied(scene, edit, player, serial);
    }
    let Some(held) = edit.carry.held else {
        return;
    };
    if scene.world.object(held.serial).is_none() {
        release(scene, edit, player, false);
        edit.status = "the carried object is gone".into();
        return;
    }
    // Before the hold's first step the world has none: keep the last.
    if let Some(t) = scene.world.carry_target(held.serial) {
        edit.carry.target = Some(t);
    }
}

#[cfg(test)]
mod tests;
