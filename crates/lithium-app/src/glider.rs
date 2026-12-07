//! The glider in the app (`docs/systems/characters.md` "Gliding"; the
//! flight is the player entity's, `lithium_entity::glider`): the steering
//! and the live tuning the A/B panel sets ([`GliderLive`]), the mouse as
//! an aim or a stick while the wings are open, and the camera on the
//! glider: with aim steering the mouse's look is banked by the glider's
//! roll (the mouse controls the glider; the glider never moves the
//! mouse), with the others the glider's attitude; a field of view that
//! widens with airspeed and a slight shake in the wind ([`GliderView`]).

use std::f32::consts::{FRAC_PI_2, TAU};

use glam::{EulerRot, Vec2};
use lithium_entity::{GliderParams, GliderState, Steering};
use lithium_render::Camera;

/// What the A/B panel sets: the steering every input carries and the
/// glider's numbers (sent as `lithium.glider_tune` when changed).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GliderLive {
    /// How the input steers.
    pub steering: Steering,
    /// The numbers the panel shows (`player.toml`'s at the start).
    pub params: GliderParams,
    /// `params` changed and is not sent yet.
    pub tuned: bool,
    /// The mouse's sensitivity while gliding, as a share of the look's.
    pub mouse_scale: f32,
}

/// Default [`GliderLive::mouse_scale`].
pub const GLIDER_MOUSE_SCALE: f32 = 0.5;

impl GliderLive {
    /// The pack's numbers with the default steering.
    pub fn new(params: GliderParams) -> Self {
        Self {
            steering: Steering::default(),
            params,
            tuned: false,
            mouse_scale: GLIDER_MOUSE_SCALE,
        }
    }
}

/// Mouse counts (at sensitivity 1) for a full stick.
const STICK_COUNTS: f32 = 120.0;
/// Time constant of the stick's return to centre, s.
const STICK_RETURN_S: f32 = 0.15;
/// Steepest aim, radians.
const AIM_PITCH_MAX: f32 = 85.0 * std::f32::consts::PI / 180.0;
/// Field of view scale at and past `FOV_FULL_MPS`.
const FOV_GAIN: f32 = 0.15;
/// Airspeed of the widest field of view, m/s.
const FOV_FULL_MPS: f32 = 60.0;
/// Time constant of the field of view and of the roll levelling after
/// the wings close, s.
const EASE_S: f32 = 0.3;

/// The player's glider as the app shows it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct GliderView {
    /// The wings were open at the last frame, with this steering.
    pub open: Option<Steering>,
    /// Where the aim steering points (yaw, pitch).
    pub aim: Vec2,
    /// The mouse as a stick, -1..1 (x right, y up).
    pub stick: Vec2,
    /// Shake clock, s.
    shake_t: f32,
}

impl GliderView {
    /// A mouse delta while the wings are open: the aim, or the stick.
    pub(crate) fn mouse(&mut self, sensitivity: f32, invert_y: bool, dx: f64, dy: f64) {
        let dy = if invert_y { -dy } else { dy } as f32;
        let dx = dx as f32;
        match self.open {
            Some(Steering::Aim) => {
                self.aim.x = (self.aim.x - dx * sensitivity).rem_euclid(TAU);
                self.aim.y = (self.aim.y - dy * sensitivity).clamp(-AIM_PITCH_MAX, AIM_PITCH_MAX);
            }
            Some(steering) => {
                let gain =
                    sensitivity / crate::fly::FlyController::DEFAULT_SENSITIVITY / STICK_COUNTS;
                if steering == Steering::Stick {
                    self.stick.x += dx * gain;
                }
                self.stick.y -= dy * gain;
                self.stick = self.stick.clamp(Vec2::NEG_ONE, Vec2::ONE);
            }
            None => {}
        }
    }

    /// The stick as the input carries it.
    pub(crate) fn stick_input(&self) -> [i8; 2] {
        let q = |v: f32| (v.clamp(-1.0, 1.0) * 127.0).round() as i8;
        [q(self.stick.x), q(self.stick.y)]
    }

    /// Put `camera` on the glider for this frame (flown with `live`'s
    /// steering and numbers): the aim banked by the glider's roll (aim
    /// steering) or the attitude, between the last two steps by `alpha`,
    /// with a shake from the wind `wind` (m/s) and the field of view by
    /// airspeed. With the wings closed the
    /// roll and the field of view settle back.
    pub(crate) fn place(
        &mut self,
        camera: &mut Camera,
        g: &GliderState,
        live: &GliderLive,
        wind: glam::Vec3,
        dt: f32,
        alpha: f32,
    ) {
        let ease = 1.0 - (-dt / EASE_S).exp();
        if !g.open {
            if self.open.take().is_some() {
                camera.clamp_pitch();
            }
            camera.roll -= camera.roll * ease;
            if camera.roll.abs() < 1e-4 {
                camera.roll = 0.0;
            }
            camera.fov_scale += (1.0 - camera.fov_scale) * ease;
            return;
        }
        if self.open.is_none() {
            self.aim = Vec2::new(camera.yaw, camera.pitch);
            self.stick = Vec2::ZERO;
        }
        self.open = Some(live.steering);
        let params = &live.params;
        self.stick *= (-dt / STICK_RETURN_S).exp();
        let attitude = g.previous_attitude.slerp(g.attitude, alpha.clamp(0.0, 1.0));
        let (yaw, pitch, roll) = if live.steering == Steering::Aim {
            let (right, up) = (attitude * glam::Vec3::X, attitude * glam::Vec3::Y);
            (self.aim.x, self.aim.y, right.y.atan2(up.y))
        } else {
            attitude.to_euler(EulerRot::YXZ)
        };
        let airspeed = (g.velocity - wind).length();
        self.shake_t += dt;
        let t = self.shake_t;
        // Cap shake past a 10 m/s wind (storms blow up to 13.5 m/s).
        let amp = params.shake_rad
            * (wind.length() / 10.0).min(1.0)
            * (airspeed / params.best_mps).clamp(0.5, 2.0);
        camera.yaw = (yaw + amp * (t * 7.3).sin() * (t * 1.9).cos()).rem_euclid(TAU);
        camera.pitch =
            (pitch + amp * (t * 11.1).sin() * (t * 2.3).sin()).clamp(-FRAC_PI_2, FRAC_PI_2);
        camera.roll = roll + amp * 1.5 * (t * 5.3).sin() * (t * 1.3).cos();
        let fast =
            ((airspeed - params.best_mps) / (FOV_FULL_MPS - params.best_mps)).clamp(0.0, 1.0);
        camera.fov_scale += (1.0 + FOV_GAIN * fast - camera.fov_scale) * ease;
    }
}

#[cfg(test)]
mod tests {
    use glam::{Quat, Vec3};

    use super::*;

    /// With the stick steerings the camera shows the glider's attitude,
    /// roll included, and levels out after the wings close; with the aim
    /// steering it holds the mouse's look and takes only the roll.
    #[test]
    fn camera_follows_the_attitude_and_levels_after() {
        let mut view = GliderView::default();
        let mut cam = Camera::default();
        let attitude =
            Quat::from_rotation_y(1.0) * Quat::from_rotation_x(-0.3) * Quat::from_rotation_z(0.5);
        let mut g = GliderState {
            open: true,
            attitude,
            previous_attitude: attitude,
            velocity: Vec3::new(0.0, -5.0, -40.0),
            ..Default::default()
        };
        let live = GliderLive {
            steering: Steering::Bank,
            ..GliderLive::new(GliderParams::default())
        };
        for _ in 0..60 {
            view.place(&mut cam, &g, &live, Vec3::ZERO, 1.0 / 60.0, 1.0);
        }
        assert!((cam.yaw - 1.0).abs() < 1e-4 && (cam.pitch + 0.3).abs() < 1e-4);
        assert!((cam.roll - 0.5).abs() < 1e-4);
        assert!(cam.fov_scale > 1.05, "wider at 40 m/s: {}", cam.fov_scale);
        g.open = false;
        for _ in 0..120 {
            view.place(&mut cam, &g, &live, Vec3::ZERO, 1.0 / 60.0, 1.0);
        }
        assert!(cam.roll.abs() < 0.01 && (cam.fov_scale - 1.0).abs() < 0.01);
        assert!(view.open.is_none());

        g.open = true;
        let aim = GliderLive::new(GliderParams::default());
        cam.yaw = 2.0;
        cam.pitch = 0.1;
        for _ in 0..60 {
            view.place(&mut cam, &g, &aim, Vec3::ZERO, 1.0 / 60.0, 1.0);
        }
        assert!(
            (cam.yaw - 2.0).abs() < 1e-4 && (cam.pitch - 0.1).abs() < 1e-4,
            "the look stays"
        );
        assert!((cam.roll - 0.5).abs() < 1e-3, "banked: {}", cam.roll);
    }

    /// The shake is the pack's, grows with the wind up to 10 m/s and no
    /// further (a 13.5 m/s storm shakes as 10 m/s does), and 0 stills it.
    #[test]
    fn the_shake_stops_growing_past_a_10_m_s_wind() {
        let largest = |shake_rad: f32, wind: f32| {
            let mut view = GliderView::default();
            let mut cam = Camera::default();
            let wind = Vec3::new(wind, 0.0, 0.0);
            let g = GliderState {
                open: true,
                velocity: wind + Vec3::new(0.0, 0.0, -18.0),
                ..Default::default()
            };
            let live = GliderLive {
                steering: Steering::Bank,
                ..GliderLive::new(GliderParams {
                    shake_rad,
                    ..GliderParams::default()
                })
            };
            let mut most = 0f32;
            for _ in 0..240 {
                view.place(&mut cam, &g, &live, wind, 1.0 / 60.0, 1.0);
                most = most.max(cam.roll.abs());
            }
            most
        };
        let (calm, ten, storm) = (
            largest(0.006, 5.0),
            largest(0.006, 10.0),
            largest(0.006, 13.5),
        );
        assert!(calm < ten && ten > 0.005, "{calm} {ten}");
        assert_eq!(ten, storm);
        assert!((largest(0.003, 10.0) - ten / 2.0).abs() < 1e-6);
        assert_eq!(largest(0.0, 13.5), 0.0);
    }

    /// The aim steering moves an aim, the stick ones a stick that
    /// returns to centre.
    #[test]
    fn the_mouse_aims_or_moves_the_stick() {
        let mut view = GliderView {
            open: Some(Steering::Aim),
            ..Default::default()
        };
        view.mouse(0.0022, false, -100.0, -50.0);
        assert!(view.aim.x > 0.2 && view.aim.y > 0.1);
        assert_eq!(view.stick, Vec2::ZERO);
        view.open = Some(Steering::Stick);
        view.mouse(0.0022, false, 60.0, -60.0);
        assert_eq!(view.stick_input(), [64, 64]);
        view.open = Some(Steering::Bank);
        view.stick = Vec2::ZERO;
        view.mouse(0.0022, false, 60.0, 0.0);
        assert_eq!(view.stick.x, 0.0, "A/D roll, the mouse only pitches");
    }
}
