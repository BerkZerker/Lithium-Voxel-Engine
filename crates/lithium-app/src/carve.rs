//! `--carve`: carve a sphere where the camera looks, propagated to every
//! level. Used for scripted checks of edit propagation and as the upload
//! bench's edit.

use std::time::Instant;

use glam::Vec3;
use lithium_core::{CommandKind, CommandOutcome, Edit, FixedEdit, Ray, World};
use lithium_render::Camera;

/// How far the look ray searches for a surface (metres).
const PICK_DISTANCE: f32 = 2000.0;

/// Carve a sphere of `radius` metres centred on the first surface along
/// the camera's view direction (`World::raycast`), at level 0 and
/// propagated to the coarser levels (an edit command). Returns the
/// centre, or `None` if nothing was hit or the world refused the edit
/// (terrain not loaded).
pub(crate) fn carve_at_look(world: &mut World, camera: &Camera, radius: f32) -> Option<Vec3> {
    let ray = Ray::from_world(camera.position, camera.forward());
    let Some(hit) = world.raycast(ray, PICK_DISTANCE) else {
        log::info!("carve: nothing under the crosshair");
        return None;
    };
    let center = ray.at(hit.t);
    let t = Instant::now();
    let edit = FixedEdit::from_edit(&Edit::Sphere {
        center: center.as_dvec3(),
        radius,
        material: 0,
    });
    match world.issue(CommandKind::Edit(edit)) {
        Ok(CommandOutcome::Edited(Some(range))) => {
            log::info!(
                "carve: {radius} m sphere at {center:.2} ({:.1} m away, hit at level {}), level 0 chunks {}..={}, {:.2} ms",
                hit.t,
                hit.level,
                range.min,
                range.max,
                t.elapsed().as_secs_f64() * 1000.0
            );
            Some(center)
        }
        Ok(_) => None,
        Err(e) => {
            log::warn!("carve failed: {e}");
            None
        }
    }
}
