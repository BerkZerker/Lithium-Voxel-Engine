//! `--upscale-bench PATH`: every upscaler at its usual render scales
//! against native TAA, on a fixed set of scenes, for GPU time and image
//! error (`docs/systems/upscaling.md`). Offscreen.
//!
//! Per scene: a reference image (the engine's TAA at resolution scale 1,
//! supersampled `ss` times per axis and box-filtered down, after
//! `reference` frames of accumulation from a fresh history), then per
//! combination a fresh history, `warmup` frames and `frames` measured
//! frames (GPU timestamps, averaged), and the last frame compared with
//! the reference (PSNR, SSIM, FLIP: [`metrics`]). Writes `PATH` (JSON),
//! `PATH` with `.md` (the table) and centre crops beside it
//! (`<stem>_crops/`).

pub(crate) mod metrics;
mod report;
mod scenes;

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use glam::UVec2;
use lithium_render::upscale::{UpscaleQuality, Upscaler};
use lithium_render::{RenderTarget, Renderer};

use crate::scene::Scene;
use crate::torch::TorchTool;

pub(crate) use scenes::BenchScene;

/// Seconds of presentation time per frame (the offscreen flight's step).
const DT: f32 = 1.0 / 60.0;

/// `--upscale-bench-opts`: `key=value` pairs, comma separated.
#[derive(Debug, Clone, PartialEq)]
pub struct BenchOptions {
    /// Measured frames per combination.
    pub(crate) frames: u32,
    /// Frames before measuring (the histories converge).
    pub(crate) warmup: u32,
    /// Frames of accumulation for the reference.
    pub(crate) reference: u32,
    /// Supersampling of the reference per axis (1 or 2).
    pub(crate) ss: u32,
    /// Scenes by name (`scenes::DEFAULT_SCENES`), or custom ones
    /// `name@x,y,z,yaw,pitch`; empty: every default scene.
    pub(crate) scenes: Vec<String>,
    /// Upscalers by `--upscaler` name; empty: every one that runs here.
    pub(crate) upscalers: Vec<Upscaler>,
}

impl Default for BenchOptions {
    fn default() -> Self {
        Self {
            frames: 64,
            warmup: 32,
            reference: 64,
            ss: 2,
            scenes: Vec::new(),
            upscalers: Vec::new(),
        }
    }
}

/// Parse `--upscale-bench-opts`: `frames=64,warmup=32,reference=64,ss=2,
/// scenes=grass_close+lake,upscalers=fsr3+dlss` (lists joined by `+`).
pub(crate) fn parse_options(s: &str) -> Result<BenchOptions, String> {
    let mut o = BenchOptions::default();
    for kv in s.split(',').filter(|p| !p.is_empty()) {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("{kv}: expected key=value"))?;
        let num = |v: &str| v.parse::<u32>().map_err(|e| format!("{k}={v}: {e}"));
        match k {
            "frames" => o.frames = num(v)?.max(1),
            "warmup" => o.warmup = num(v)?,
            "reference" => o.reference = num(v)?.max(1),
            "ss" => o.ss = num(v)?.clamp(1, 4),
            "scenes" => o.scenes = v.split('+').map(str::to_owned).collect(),
            "upscalers" => {
                o.upscalers = v
                    .split('+')
                    .map(|n| Upscaler::parse(n).ok_or_else(|| format!("unknown upscaler {n}")))
                    .collect::<Result<_, _>>()?;
            }
            _ => {
                return Err(format!(
                    "unknown option {k} (frames, warmup, reference, ss, scenes, upscalers)"
                ));
            }
        }
    }
    Ok(o)
}

/// One measured combination.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Combo {
    /// The upscaler.
    pub(crate) upscaler: Upscaler,
    /// Its render scale.
    pub(crate) scale: f32,
    /// "native 75 %", "quality", ...
    pub(crate) mode: String,
}

/// The combinations to measure: native TAA at 100, 75, 67 and 50 %, and
/// every other upscaler that runs here at 75 % (the target bar: beating
/// TAAU 100 % on both image error and GPU time) and at its quality,
/// balanced and performance scales.
fn combos(renderer: &mut Renderer, wanted: &[Upscaler]) -> Vec<Combo> {
    let mut v: Vec<Combo> = [1.0, 0.75, 2.0 / 3.0, 0.5]
        .into_iter()
        .map(|s: f32| Combo {
            upscaler: Upscaler::Taau,
            scale: s,
            mode: format!("{:.0} %", s * 100.0),
        })
        .collect();
    for u in Upscaler::BUILTIN.into_iter().skip(1) {
        if !wanted.is_empty() && !wanted.contains(&u) {
            continue;
        }
        let a = renderer.upscaler_availability(u);
        if !a.ready() {
            log::info!("upscale bench: {} skipped: {}", u.label(), a.reason());
            continue;
        }
        v.push(Combo {
            upscaler: u,
            scale: 0.75,
            mode: "75 %".to_owned(),
        });
        for q in [
            UpscaleQuality::Quality,
            UpscaleQuality::Balanced,
            UpscaleQuality::Performance,
        ] {
            v.push(Combo {
                upscaler: u,
                scale: q.scale(),
                mode: q.name().to_owned(),
            });
        }
    }
    v
}

/// One result row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    /// Scene name.
    pub(crate) scene: String,
    /// The combination.
    pub(crate) combo: Combo,
    /// Internal size it rendered at.
    pub(crate) internal: UVec2,
    /// Mean GPU ms per frame (all timed passes).
    pub(crate) gpu_ms: Option<f64>,
    /// Mean GPU ms of the upscaler stage (the `taa` pass).
    pub(crate) upscale_ms: Option<f64>,
    /// The error against the reference.
    pub(crate) error: metrics::ImageError,
}

/// Render frames of `bs` at the scene's current settings: `n` frames
/// from its start (flying it if it flies); returns the mean GPU ms of the
/// last `measured` frames (total, upscaler pass).
fn render(
    scene: &mut Scene,
    renderer: &mut Renderer,
    torch: &TorchTool,
    bs: &BenchScene,
    n: u32,
    measured: u32,
) -> (Option<f64>, Option<f64>) {
    scene.camera = bs.camera;
    let (mut total, mut stage, mut timed) = (0.0f64, 0.0f64, 0u32);
    let time = scene.world.clock.seconds();
    for i in 0..n {
        if let Some(v) = bs.fly {
            scene.fly(v, DT);
            scene
                .streamer
                .update(&mut scene.world, scene.camera.position);
        }
        crate::water::present(scene, renderer, DT, time, None);
        renderer.set_torches(torch.lights(scene, &scene.camera));
        renderer.render_frame(
            &mut scene.world,
            &scene.camera,
            &scene.settings,
            RenderTarget::Offscreen,
        );
        if i + measured >= n {
            renderer.wait_idle();
            renderer.poll_timings();
            let last = renderer.stats().gpu_last;
            if let Some(ms) = last.total_ms {
                total += ms as f64;
                stage += last.pass_ms[lithium_render::timing::pass::TAA].unwrap_or(0.0) as f64;
                timed += 1;
            }
        }
    }
    renderer.wait_idle();
    if timed == 0 {
        (None, None)
    } else {
        (Some(total / timed as f64), Some(stage / timed as f64))
    }
}

/// The reference image of `bs` at `size`: TAA at scale 1, `ss` times
/// the size, box-filtered down.
fn reference(
    scene: &mut Scene,
    renderer: &mut Renderer,
    torch: &TorchTool,
    bs: &BenchScene,
    o: &BenchOptions,
    size: UVec2,
) -> Result<Vec<u8>> {
    scene.settings.upscaler = Upscaler::Taau;
    scene.settings.resolution_scale = 1.0;
    renderer.resize(size * o.ss);
    renderer.reset_history();
    // A flight's reference is its last pose, held still.
    let mut still = bs.clone();
    if bs.fly.is_some() {
        scene.camera = bs.camera;
        for _ in 0..o.warmup + o.frames {
            scene.fly(bs.fly.unwrap_or_default(), DT);
        }
        still.camera = scene.camera;
        still.fly = None;
        scene.stream_in(std::time::Duration::from_secs(120));
    }
    render(scene, renderer, torch, &still, o.reference, 0);
    let big = renderer.read_back_rgba().context("reading the reference")?;
    renderer.resize(size);
    Ok(downsample(&big, size, o.ss))
}

/// Box-filter an RGBA8 image of `size * ss` down to `size` (in linear
/// light: the sRGB values are decoded, averaged and encoded).
fn downsample(big: &[u8], size: UVec2, ss: u32) -> Vec<u8> {
    if ss == 1 {
        return big.to_vec();
    }
    let (w, h, s) = (size.x as usize, size.y as usize, ss as usize);
    let bw = w * s;
    let to_lin = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let to_srgb = |c: f32| {
        let v = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (v.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let mut acc = [0.0f32; 3];
            for dy in 0..s {
                for dx in 0..s {
                    let i = ((y * s + dy) * bw + x * s + dx) * 4;
                    for (c, a) in acc.iter_mut().enumerate() {
                        *a += to_lin(big[i + c]);
                    }
                }
            }
            for (c, a) in acc.iter().enumerate() {
                out[(y * w + x) * 4 + c] = to_srgb(a / (s * s) as f32);
            }
        }
    }
    out
}

/// A centre crop of at most 256x256 of an RGBA8 image, as PNG.
fn write_crop(path: &Path, img: &[u8], size: UVec2) -> Result<()> {
    let c = UVec2::new(size.x.min(256), size.y.min(256));
    let o = (size - c) / 2;
    let mut crop = Vec::with_capacity((c.x * c.y * 4) as usize);
    for y in 0..c.y {
        let row = ((o.y + y) * size.x + o.x) as usize * 4;
        crop.extend_from_slice(&img[row..row + c.x as usize * 4]);
    }
    lithium_render::readback::write_png(path, c, &crop)
        .with_context(|| format!("writing {}", path.display()))
}

/// Run the bench and write its results to `path`.
pub(crate) fn run(
    scene: &mut Scene,
    renderer: &mut Renderer,
    torch_settings: &lithium_core::torch::TorchSettings,
    path: &Path,
    o: &BenchOptions,
) -> Result<()> {
    let size = renderer.output_size();
    let start = scene.camera;
    let scenes = scenes::resolve(&o.scenes, &start)?;
    let combos = combos(renderer, &o.upscalers);
    let stem = path.with_extension("");
    let crops = stem.with_file_name(format!(
        "{}_crops",
        stem.file_name()
            .map_or("bench".into(), |s| s.to_string_lossy())
    ));
    std::fs::create_dir_all(&crops).with_context(|| format!("creating {}", crops.display()))?;
    // No crosshair: it is no part of the image under test.
    scene.settings.crosshair = false;
    let base = scene.settings.clone();
    let mut rows = Vec::new();
    for bs in &scenes {
        log::info!("upscale bench: scene {}", bs.name);
        scene.camera = bs.camera;
        scene.stream_in(std::time::Duration::from_secs(120));
        let torch = TorchTool::new(torch_settings, bs.torch);
        let reference = reference(scene, renderer, &torch, bs, o, size)?;
        write_crop(
            &crops.join(format!("{}_reference.png", bs.name)),
            &reference,
            size,
        )?;
        for c in &combos {
            scene.settings = base.clone();
            scene.settings.upscaler = c.upscaler;
            scene.settings.resolution_scale = c.scale;
            scene.camera = bs.camera;
            if bs.fly.is_some() {
                scene.stream_in(std::time::Duration::from_secs(120));
            }
            renderer.reset_history();
            renderer.reset_timings();
            let (gpu_ms, upscale_ms) =
                render(scene, renderer, &torch, bs, o.warmup + o.frames, o.frames);
            let img = renderer.read_back_rgba().context("reading the frame")?;
            let error = metrics::compare(&reference, &img, size.x as usize, size.y as usize);
            let mut name = String::new();
            let _ = write!(
                name,
                "{}_{}_{}.png",
                bs.name,
                c.upscaler.name(),
                c.mode.replace(' ', "").replace('%', "pct")
            );
            write_crop(&crops.join(name), &img, size)?;
            let row = Row {
                scene: bs.name.clone(),
                combo: c.clone(),
                internal: renderer.stats().internal_size,
                gpu_ms,
                upscale_ms,
                error,
            };
            log::info!("upscale bench: {}", report::line(&row));
            rows.push(row);
        }
    }
    scene.settings = base;
    let info = report::Header {
        adapter: renderer.ctx().adapter_summary(),
        size,
        options: o.clone(),
    };
    let md = report::markdown(&info, &rows);
    println!("{md}");
    std::fs::write(path.with_extension("md"), &md)
        .with_context(|| format!("writing {}", path.with_extension("md").display()))?;
    std::fs::write(path, report::json(&info, &rows))
        .with_context(|| format!("writing {}", path.display()))?;
    log::info!(
        "upscale bench: {} rows written to {} (crops in {})",
        rows.len(),
        path.display(),
        crops.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse() {
        let o =
            parse_options("frames=4,warmup=2,ss=1,scenes=grass_close+lake,upscalers=fsr3").unwrap();
        assert_eq!(o.frames, 4);
        assert_eq!(o.warmup, 2);
        assert_eq!(o.ss, 1);
        assert_eq!(o.scenes, ["grass_close", "lake"]);
        assert_eq!(o.upscalers, [Upscaler::Fsr3]);
        assert!(parse_options("nope=1").is_err());
        assert_eq!(parse_options("").unwrap(), BenchOptions::default());
    }

    #[test]
    fn downsample_averages_in_linear_light() {
        // Black and white average to linear 0.5: sRGB 188.
        let big = [0, 0, 0, 255, 255, 255, 255, 255].repeat(2);
        let out = downsample(&big, UVec2::ONE, 2);
        assert_eq!(out[0], 188);
    }
}
