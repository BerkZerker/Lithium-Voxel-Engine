//! `lithium --offscreen --beam-check`: the beam pre-pass must not change
//! the picture. Renders the same frames with the pre-pass on and off and
//! compares the primary hits (G-buffer depth bits, normal, material,
//! level) and the final images byte for byte (ARCHITECTURE §7 step 0).

use anyhow::{Result, bail};
use lithium_render::{RenderTarget, Renderer};

use crate::scene::Scene;

/// What one run (beam on or off) produced.
struct Run {
    depth: Vec<u8>,
    normal_material: Vec<u8>,
    rgba: Vec<u8>,
    iterations: Vec<u32>,
}

fn render(scene: &mut Scene, renderer: &mut Renderer, frames: u32, beam: bool) -> Result<Run> {
    scene.settings.beam = beam;
    renderer.restart();
    renderer.keep_iterations(true);
    for _ in 0..frames {
        renderer.render_frame(
            &mut scene.world,
            &scene.camera,
            &scene.settings,
            RenderTarget::Offscreen,
        );
    }
    renderer.wait_idle();
    let (depth, normal_material) = renderer.read_gbuffer()?;
    Ok(Run {
        depth,
        normal_material,
        rgba: renderer.read_back_rgba()?,
        iterations: renderer.read_iterations()?,
    })
}

/// Pixels (of `bpp` bytes each) that differ between `a` and `b`.
fn differing(a: &[u8], b: &[u8], bpp: usize) -> usize {
    a.chunks_exact(bpp)
        .zip(b.chunks_exact(bpp))
        .filter(|(x, y)| x != y)
        .count()
}

fn mean(v: &[u32]) -> f64 {
    v.iter().map(|&x| x as f64).sum::<f64>() / v.len().max(1) as f64
}

/// Run the check; an error if anything differs.
pub(crate) fn run(scene: &mut Scene, renderer: &mut Renderer, frames: u32) -> Result<()> {
    let on = render(scene, renderer, frames, true)?;
    let off = render(scene, renderer, frames, false)?;
    let pixels = on.iterations.len();
    let depth = differing(&on.depth, &off.depth, 4);
    let normal = differing(&on.normal_material, &off.normal_material, 8);
    let image = differing(&on.rgba, &off.rgba, 4);
    println!(
        "beam check, {frames} frames, {pixels} pixels: depth differs at {depth}, normal/material/level at {normal}, final image at {image}; primary iterations per pixel {:.1} with the beam, {:.1} without",
        mean(&on.iterations),
        mean(&off.iterations)
    );
    if depth + normal + image > 0 {
        bail!("the beam pre-pass changed the picture");
    }
    println!("beam check: identical");
    Ok(())
}
