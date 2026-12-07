//! `--lod-report`: check the level transitions of the current view with the
//! CPU tracer (which agrees with the GPU one ray for ray). For a grid of
//! pixels it records the hit distance per level and verifies the ring
//! rule: a hit at level L lies within L's trace distance, and beyond the
//! finer level's distance unless the point is outside the finer window or
//! the finer chunk there is unloaded. It also counts the hits a window's
//! edge rather than the distance handed to a coarser level (none with
//! cubic windows: the level then depends on the distance alone).

use glam::UVec2;
use lithium_core::{Ray, World};
use lithium_render::Camera;

/// Pixel stride of the sample grid.
const STRIDE: u32 = 4;

/// Trace a pixel grid of `camera` at `size` and print per-level hit
/// distance ranges and rule violations.
pub(crate) fn print(world: &World, camera: &Camera, size: UVec2) {
    let n = world.levels.len();
    let mut range = vec![(f32::INFINITY, 0.0f32, 0u32); n];
    let mut violations = 0u32;
    let mut misses = 0u32;
    // Hits a coarser level drew before the finer level's trace distance:
    // the finer window ended first (cubic windows have none).
    let mut early = 0u32;
    let origin = camera.position.as_vec3();
    for py in (0..size.y).step_by(STRIDE as usize) {
        for px in (0..size.x).step_by(STRIDE as usize) {
            let ray = Ray::new(origin, camera.pixel_dir(UVec2::new(px, py), size));
            let Some(h) = world.raycast(ray, 1e5) else {
                misses += 1;
                continue;
            };
            let li = h.level as usize;
            let r = &mut range[li];
            *r = (r.0.min(h.t), r.1.max(h.t), r.2 + 1);
            let p = ray.at(h.t);
            let too_far = h.t > world.levels[li].max_trace_distance + 0.01;
            let finer_should_win = li > 0
                && world.sample_level(p, h.t, 0).is_some_and(|s| s < li)
                && h.t < world.levels[li - 1].max_trace_distance - 0.01;
            if li > 0 && h.t < world.levels[li - 1].max_trace_distance - 0.01 {
                early += 1;
            }
            if too_far || finer_should_win {
                violations += 1;
            }
        }
    }
    println!(
        "lod report ({}x{} pixels, every {STRIDE}th): {misses} sky",
        size.x, size.y
    );
    for (i, (lo, hi, count)) in range.iter().enumerate() {
        let l = &world.levels[i];
        if *count == 0 {
            println!(
                "  L{i}: no hits (trace distance {:.0} m)",
                l.max_trace_distance
            );
        } else {
            println!(
                "  L{i}: {count:6} hits at {lo:7.1} .. {hi:7.1} m (trace distance {:.0} m)",
                l.max_trace_distance
            );
        }
    }
    println!("  ring rule violations: {violations}");
    println!("  early hand-overs (a finer window ended before its trace distance): {early}");
}
