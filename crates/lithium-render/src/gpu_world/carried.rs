//! The carried object's presentation shift (`docs/systems/objects-physics.md`,
//! "Carrying"): the camera's look is the frame's and the world's steps
//! are a step or more behind it, so the object a player carries is drawn moved by the gap between where the camera
//! holds it now and where the world's last step held it. Presentation
//! only: the world, its physics and the CPU picks keep the world pose.
//!
//! With the world home the shift is folded into the object list as it is
//! built (`ObjectMirror::build`); on a frame without the world only the
//! carried object's entries move, by the change of the shift, and the
//! list and its grid are written again.

use glam::{DVec3, Mat4, Vec3};

use super::GpuWorld;
use super::objects::{GpuObject, cols};

impl GpuWorld {
    /// Draw object `serial` moved by `shift` metres from its world pose
    /// from the next object list on (`None`: no carried object).
    pub fn set_carried(&mut self, carried: Option<(u64, DVec3)>) {
        self.object_mirror.carried = carried;
    }

    /// A frame without the world: move the carried object's entries to
    /// the shift set now and write the list again (nothing when it has
    /// not changed or the object was not traced).
    pub(crate) fn move_carried(&mut self, queue: &wgpu::Queue) {
        let m = &mut self.object_mirror;
        let Some((_, shift)) = m.carried else {
            return;
        };
        let delta = (shift - m.carried_applied).as_vec3();
        if m.carried_entries.is_empty() || delta == Vec3::ZERO {
            return;
        }
        for &i in &m.carried_entries {
            if let Some(g) = m.staging.get_mut(i) {
                translate(g, delta);
            }
        }
        m.carried_applied = shift;
        m.grid.build(
            m.staging
                .iter()
                .map(|o| (o.world_min.into(), o.world_max.into())),
        );
        self.write_object_list(queue);
    }
}

/// `g` moved by `d` world metres; its last transform becomes the motion
/// vectors' previous one.
pub(super) fn translate(g: &mut GpuObject, d: Vec3) {
    let to_world = Mat4::from_cols_array_2d(&g.local_to_world);
    let to_local = Mat4::from_cols_array_2d(&g.world_to_local);
    g.prev_local_to_world = g.local_to_world;
    g.local_to_world = cols(Mat4::from_translation(d) * to_world);
    g.world_to_local = cols(to_local * Mat4::from_translation(-d));
    for k in 0..3 {
        g.world_min[k] += d[k];
        g.world_max[k] += d[k];
    }
}

#[cfg(test)]
mod tests {
    use bytemuck::Zeroable;
    use glam::{Mat4, Quat, Vec3};

    use super::*;

    #[test]
    fn a_translated_entry_maps_points_consistently() {
        let m =
            Mat4::from_rotation_translation(Quat::from_rotation_y(0.7), Vec3::new(1.0, 2.0, 3.0));
        let mut g = GpuObject::zeroed();
        g.local_to_world = cols(m);
        g.world_to_local = cols(m.inverse());
        g.world_min = [0.0; 3];
        g.world_max = [1.0; 3];
        let d = Vec3::new(0.5, -0.25, 2.0);
        translate(&mut g, d);
        let to_world = Mat4::from_cols_array_2d(&g.local_to_world);
        let to_local = Mat4::from_cols_array_2d(&g.world_to_local);
        let p = Vec3::new(3.0, -1.0, 0.5);
        assert!((to_world.transform_point3(p) - (m.transform_point3(p) + d)).length() < 1e-5);
        assert!((to_local.transform_point3(to_world.transform_point3(p)) - p).length() < 1e-5);
        assert_eq!(g.prev_local_to_world, cols(m));
        assert_eq!(g.world_min, [0.5, -0.25, 2.0]);
    }
}
