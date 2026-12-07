//! The `glow` demo (`--demo glow`): a glowing sphere in front of the
//! camera, to validate emissive global illumination visually.

use glam::Vec3;
use lithium_core::{CommandKind, Edit, FixedEdit, Ray, World};
use lithium_render::Camera;

/// Sphere radius in metres (a 1 m sphere).
const RADIUS: f32 = 0.5;
/// Horizontal distance ahead of the camera (metres).
const AHEAD: f32 = 5.0;
/// How far below the camera the ground is searched for (metres).
const DROP: f32 = 30.0;

/// Place a sphere of the pack's `glow` on the ground [`AHEAD`] metres in front of the
/// camera (along its horizontal view direction), sunk a little into the
/// grass, at level 0 and propagated to the coarser levels (an edit
/// command). Returns the centre, or `None` if the pack has no `glow` or
/// the world refused it.
pub(crate) fn place_glow_sphere(world: &mut World, camera: &Camera) -> Option<Vec3> {
    let Some(glow) = world.materials.id_of("glow") else {
        log::warn!("demo: the content pack has no glow");
        return None;
    };
    let f = camera.forward();
    let ahead = Vec3::new(f.x, 0.0, f.z).normalize_or(Vec3::NEG_Z) * AHEAD;
    let above = camera.position.as_vec3() + ahead;
    let down = Ray::new(above, Vec3::NEG_Y);
    let ground = world.raycast(down, DROP).map_or(DROP, |h| h.t);
    let center = down.at(ground) + Vec3::Y * (RADIUS * 0.7);
    let edit = FixedEdit::from_edit(&Edit::Sphere {
        center: center.as_dvec3(),
        radius: RADIUS,
        material: glow,
    });
    match world.issue(CommandKind::Edit(edit)) {
        Ok(_) => {
            log::info!("demo: glow sphere at {center:.2}");
            Some(center)
        }
        Err(e) => {
            log::warn!("demo: glow sphere failed: {e}");
            None
        }
    }
}
