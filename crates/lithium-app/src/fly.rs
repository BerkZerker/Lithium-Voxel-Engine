//! The held movement actions and the mouse look (`actions.rs`; by
//! default WASD, Space/Ctrl, Shift). What they do is the player entity's
//! (`player.rs`): its input is these actions and the camera's angles.

use lithium_render::Camera;

use crate::actions::Action;

/// Held movement keys and the look's sensitivity.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FlyController {
    forward: bool,
    back: bool,
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    sprint: bool,
    /// Radians per mouse count.
    pub sensitivity: f32,
    /// Mouse up looks down (the settings' Camera tab).
    pub invert_y: bool,
}

impl Default for FlyController {
    fn default() -> Self {
        Self {
            forward: false,
            back: false,
            left: false,
            right: false,
            up: false,
            down: false,
            sprint: false,
            sensitivity: Self::DEFAULT_SENSITIVITY,
            invert_y: false,
        }
    }
}

impl FlyController {
    /// Radians per mouse count at sensitivity 1.
    pub(crate) const DEFAULT_SENSITIVITY: f32 = 0.0022;

    /// Start or end a held movement action; returns whether `action` is
    /// one.
    pub(crate) fn set(&mut self, action: Action, pressed: bool) -> bool {
        let slot = match action {
            Action::MoveForward => &mut self.forward,
            Action::MoveBack => &mut self.back,
            Action::MoveLeft => &mut self.left,
            Action::MoveRight => &mut self.right,
            Action::Up => &mut self.up,
            Action::Down => &mut self.down,
            Action::Sprint => &mut self.sprint,
            _ => return false,
        };
        *slot = pressed;
        true
    }

    /// Release every key (e.g. on focus loss).
    pub(crate) fn release_all(&mut self) {
        *self = Self {
            sensitivity: self.sensitivity,
            invert_y: self.invert_y,
            ..Self::default()
        };
    }

    /// Forward minus back, right minus left, Space, Ctrl, Shift.
    pub(crate) fn axes(&self) -> (i8, i8, bool, bool, bool) {
        let axis = |pos: bool, neg: bool| pos as i8 - neg as i8;
        (
            axis(self.forward, self.back),
            axis(self.right, self.left),
            self.up,
            self.down,
            self.sprint,
        )
    }

    /// Apply a raw mouse delta.
    pub(crate) fn look(&self, camera: &mut Camera, dx: f64, dy: f64) {
        camera.yaw -= dx as f32 * self.sensitivity;
        let dy = if self.invert_y { -dy } else { dy };
        camera.pitch -= dy as f32 * self.sensitivity;
        camera.yaw = camera.yaw.rem_euclid(std::f32::consts::TAU);
        camera.clamp_pitch();
    }
}
