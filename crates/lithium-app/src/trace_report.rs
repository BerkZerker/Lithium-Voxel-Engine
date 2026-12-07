//! `--trace-report`: traversal cost of the current view, measured with the
//! CPU tracer (the same DDA as the GPU tracer, ARCHITECTURE §5, except that
//! the GPU also ends a level's chunk DDA above its highest solid row, so
//! GPU counts are lower for upward rays; `--bench` reads back the GPU's own
//! per-pixel counts). Prints the distribution of iterations per primary ray
//! for sky and surface pixels, per hit level, and per horizontal band of
//! the screen, so a traversal change can be judged by where its steps went,
//! next to the GPU timings of `--bench`. The tables count the plain walk; a
//! last line gives the mean with each exact traversal skip (tight
//! brick boxes, Chebyshev jumps, both), which find the same hits with fewer
//! steps. A second part ([`secondary`]) measures the lighting pass's sun
//! and bounce rays and the light pages' sample rays the same way.

mod secondary;

use glam::UVec2;
use lithium_core::raycast::TraceSkips;
use lithium_core::raycast::distance::ChunkDistances;
use lithium_core::{Ray, World};
use lithium_render::{Camera, RenderSettings};
use rayon::prelude::*;

use crate::report::Series;

/// Pixel stride of the sample grid (both axes).
const STRIDE: u32 = 2;
/// Horizontal screen bands in the per-band table.
const BANDS: usize = 8;

/// One traced pixel.
#[derive(Clone, Copy)]
struct Sample {
    row: u32,
    iterations: u32,
    /// Hit level, `None` for sky.
    level: Option<u8>,
    /// Iterations with boxes, with jumps, with both.
    skipping: [u32; 3],
}

/// Mean and percentiles of a set of iteration counts (the nearest-rank
/// rule of [`Series`], shared by every report).
pub(crate) fn summary(v: &[u32]) -> String {
    if v.is_empty() {
        return "none".into();
    }
    let series: Series = v.iter().map(|&x| x as f64).collect();
    let s = series.summary();
    format!(
        "{:7} rays  mean {:6.1}  p50 {:4}  p90 {:4}  p99 {:4}  max {:4}",
        s.n,
        s.mean,
        s.p50,
        series.percentile(0.9),
        s.p99,
        s.max
    )
}

/// Trace every `STRIDE`th pixel of `camera` at `size` and print the
/// iteration statistics, then those of the lighting rays under
/// `settings` (sun direction, bounce distance).
pub(crate) fn print(world: &World, camera: &Camera, size: UVec2, settings: &RenderSettings) {
    // On the engine's work pool (C11; this tool waits for it).
    lithium_core::work::engine().install(lithium_core::work::Priority::Background, || {
        print_here(world, camera, size, settings)
    });
}

/// [`print`], on the pool.
fn print_here(world: &World, camera: &Camera, size: UVec2, settings: &RenderSettings) {
    let origin = camera.position.as_vec3();
    let fields = ChunkDistances::build(world);
    let skips = [
        TraceSkips::DEFAULT,
        TraceSkips {
            jumps: Some(&fields),
            ..TraceSkips::NONE
        },
        TraceSkips {
            jumps: Some(&fields),
            ..TraceSkips::DEFAULT
        },
    ];
    let rows: Vec<u32> = (0..size.y).step_by(STRIDE as usize).collect();
    let samples: Vec<Sample> = rows
        .par_iter()
        .flat_map_iter(|&py| {
            (0..size.x).step_by(STRIDE as usize).map(move |px| {
                let ray = Ray::new(origin, camera.pixel_dir(UVec2::new(px, py), size));
                let trace = |s| world.trace_skipping(ray, 0.0, f32::INFINITY, 0, s);
                let r = trace(TraceSkips::NONE);
                Sample {
                    row: py,
                    iterations: r.iterations,
                    level: r.hit.map(|h| h.level),
                    skipping: skips.map(|s| trace(s).iterations),
                }
            })
        })
        .collect();
    let total: u64 = samples.iter().map(|s| s.iterations as u64).sum();
    println!(
        "trace report ({}x{}, every {STRIDE}nd pixel): {} rays, mean {:.1} iterations",
        size.x,
        size.y,
        samples.len(),
        total as f64 / samples.len().max(1) as f64
    );
    let pick = |f: &dyn Fn(&Sample) -> bool| -> Vec<u32> {
        samples
            .iter()
            .filter(|s| f(s))
            .map(|s| s.iterations)
            .collect()
    };
    let sky = pick(&|s| s.level.is_none());
    let sky_sum: u64 = sky.iter().map(|&x| x as u64).sum();
    println!(
        "  sky      {} ({:.0} % of all steps)",
        summary(&sky),
        100.0 * sky_sum as f64 / total.max(1) as f64
    );
    for l in 0..world.levels.len() as u8 {
        let v = pick(&|s| s.level == Some(l));
        if !v.is_empty() {
            println!("  hit L{l}   {}", summary(&v));
        }
    }
    println!("  per band of rows (top first): mean iterations, sky share");
    let band_h = size.y.div_ceil(BANDS as u32);
    for b in 0..BANDS as u32 {
        let in_band: Vec<&Sample> = samples.iter().filter(|s| s.row / band_h == b).collect();
        let n = in_band.len().max(1) as f64;
        let mean = in_band.iter().map(|s| s.iterations as f64).sum::<f64>() / n;
        let sky = in_band.iter().filter(|s| s.level.is_none()).count() as f64 / n;
        println!("    band {b}: {mean:6.1}  sky {:3.0} %", sky * 100.0);
    }
    let mean = |i: usize| {
        samples.iter().map(|s| s.skipping[i] as f64).sum::<f64>() / samples.len().max(1) as f64
    };
    println!(
        "  exact skips (same hits): mean {:.1} with tight brick boxes, {:.1} with Chebyshev jumps, {:.1} with both",
        mean(0),
        mean(1),
        mean(2)
    );
    secondary::print(world, camera, size, settings);
}
