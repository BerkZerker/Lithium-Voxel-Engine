//! Wind drag on objects (`docs/systems/wind-math.md` §11):
//! quadratic drag of the relative wind on the object's solid bounds box,
//! applied at its centre of mass (no torque).
//!
//! Applied through the physics' `ExternalForces` hook
//! ([`crate::object::physics::forces::WindDrag`], registered by default):
//! every physics step each awake object gets [`object_wind_drag`],
//! sampling the world's wind at the step's clock time
//! (`WorldClock::seconds`), so a replay applies the same drag. Object
//! physics is not bit-exact across architectures (networking.md §12), so
//! floating-point drag is acceptable.

use glam::{Quat, Vec3};

use super::VoxelObject;
use crate::consts::VOXELS_PER_METER;
use crate::wind::WindField;

/// Density of air, kg/m^3.
pub const AIR_DENSITY: f32 = 1.2;
/// Drag coefficient of a voxel box (a cube face-on: about 1.05).
pub const DRAG_COEFFICIENT: f32 = 1.05;

/// Area (m^2) of a box of edge lengths `size` (metres, object axes)
/// projected along unit direction `u` (object axes):
/// `|u.x| A_yz + |u.y| A_xz + |u.z| A_xy`.
pub fn projected_area(size: Vec3, u: Vec3) -> f32 {
    let a = u.abs();
    a.x * size.y * size.z + a.y * size.x * size.z + a.z * size.x * size.y
}

/// Drag force (newtons, world axes) on a box of edge lengths `size`
/// (metres, object axes) turned by `rotation`, moving at `velocity` in
/// wind `wind` (both m/s, world axes):
/// `F = 1/2 rho C_d A_perp |w - v| (w - v)`.
pub fn wind_drag(wind: Vec3, velocity: Vec3, size: Vec3, rotation: Quat) -> Vec3 {
    let rel = wind - velocity;
    let speed = rel.length();
    if speed < 1e-6 {
        return Vec3::ZERO;
    }
    let u_local = rotation.inverse() * (rel / speed);
    rel * (0.5 * AIR_DENSITY * DRAG_COEFFICIENT * projected_area(size, u_local) * speed)
}

/// The wind drag on `object` from `field` at clock time `time_s`
/// (seconds): the field sampled at the centre of mass, the object's
/// solid bounds as the box. What the `ExternalForces` hook adds
/// ([`crate::object::physics::forces::WindDrag`]).
pub fn object_wind_drag(field: &WindField, object: &VoxelObject, time_s: f64) -> Vec3 {
    let s = &object.shape;
    let size = (s.local_max - s.local_min).as_vec3() / VOXELS_PER_METER as f32;
    let wind = field.sample(object.state.position, time_s);
    wind_drag(wind, object.state.velocity, size, object.state.rotation)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The acceleration table of wind-math §11: cubes in an 8 m/s
    /// relative wind, `a = rho C_d dw^2 / (2 rho_o L)`.
    #[test]
    fn drag_magnitudes() {
        let w = Vec3::new(8.0, 0.0, 0.0);
        for (density, edge, expect) in [
            (2000.0f32, 1.0f32, 0.020f32),
            (2000.0, 0.25, 0.081),
            (2000.0, 1.0 / 16.0, 0.32),
            (600.0, 1.0 / 16.0, 1.08),
        ] {
            let f = wind_drag(w, Vec3::ZERO, Vec3::splat(edge), Quat::IDENTITY);
            let a = f.length() / (density * edge * edge * edge);
            assert!(
                (a - expect).abs() <= expect * 0.01 + 1e-3,
                "{a} vs {expect}"
            );
            assert!(f.x > 0.0 && f.y == 0.0 && f.z == 0.0);
        }
        // Moving with the wind: no drag; against it: more.
        assert_eq!(wind_drag(w, w, Vec3::ONE, Quat::IDENTITY), Vec3::ZERO);
        let head = wind_drag(w, -w, Vec3::ONE, Quat::IDENTITY).length();
        assert!(
            (head / wind_drag(w, Vec3::ZERO, Vec3::ONE, Quat::IDENTITY).length() - 4.0).abs()
                < 1e-4
        );
    }

    #[test]
    fn projected_area_follows_the_box() {
        let size = Vec3::new(2.0, 1.0, 0.5);
        assert_eq!(projected_area(size, Vec3::X), 0.5);
        assert_eq!(projected_area(size, Vec3::Y), 1.0);
        assert_eq!(projected_area(size, Vec3::Z), 2.0);
        // Turned 90 degrees about y, the x wind meets the z face.
        let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let w = Vec3::new(5.0, 0.0, 0.0);
        let turned = wind_drag(w, Vec3::ZERO, size, q).length();
        let face = wind_drag(w, Vec3::ZERO, Vec3::new(0.5, 1.0, 2.0), Quat::IDENTITY).length();
        assert!((turned - face).abs() < 1e-3 * face);
    }
}
