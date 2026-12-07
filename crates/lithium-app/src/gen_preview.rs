//! `--gen-preview PATH`: the generator seen from above, for tuning the
//! world without rendering (on `lithium_gen`'s preview tiles since stage
//! 5). Writes, `--gen-preview-m` metres square around the camera's position
//! (the origin by default):
//!
//! - `PATH`: a height map (hillshade over a hypsometric tint, water in
//!   blue);
//! - `<stem>_biomes.png`: each column's biome (its ground under its
//!   grass), hillshaded;
//! - `<stem>_materials.png`: each column's surface material (its albedo),
//!   hillshaded;
//! - `<stem>_caves.png` when the pipeline has caves: the share of the
//!   near-surface band the caves carve (dark red to yellow) and the
//!   entrances (white) over a grey hillshade;
//!
//! and prints the relief's range, the land, water and biome shares.
//! Columns are a level's (`GeneratorPipeline::preview_tile`, the columns
//! chunk generation builds): the finest level with at most 1024 columns
//! across. `--gen-preview-stage NAME` previews the pipeline cut after
//! that stage.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use glam::Vec3;
use lithium_core::work::Priority;
use lithium_gen::{ColumnScratch, GeneratorPipeline, PreviewTile};
use rayon::prelude::*;

use crate::cli::RenderArgs;

/// Most columns across a preview.
const MAX_COLUMNS: f32 = 1024.0;

/// The previewed columns: `n` x `n`, row-major, from global level column
/// `origin`.
struct Grid {
    n: usize,
    vs: f32,
    ground: Vec<f32>,
    water: Vec<f32>,
    surface: Vec<u8>,
    biome: Vec<u8>,
    cave: Option<(Vec<f32>, Vec<f32>)>,
}

/// Run the preview for `args` (see the module docs).
pub(crate) fn run(args: &RenderArgs, path: &Path) -> Result<()> {
    let pack = lithium_content::ContentPack::find(args.content.as_deref())?;
    let mut generator = crate::scene::generator(args, &pack)?;
    if let Some(stage) = &args.gen_preview_stage {
        generator = generator.through(stage).with_context(|| {
            format!(
                "--gen-preview-stage {stage}: stages are {:?}",
                generator.stage_names()
            )
        })?;
    }
    let centre = args.camera.map_or(Vec3::ZERO, |c| c.position.as_vec3());
    let size_m = args.gen_preview_m.max(4.0);
    let t = std::time::Instant::now();
    let grid = sample(&generator, centre, size_m);
    log::info!(
        "gen-preview: {n}x{n} columns of level {lod} ({vs} m) over {size_m} m in {:.2} s",
        t.elapsed().as_secs_f64(),
        n = grid.n,
        vs = grid.vs,
        lod = lod_for(size_m)
    );
    let (n, step) = (grid.n, grid.vs);
    let table = generator.terrain().biomes.clone();
    // The colour of each biome on the map: its ground under its grass.
    let biome_rgb: Vec<[f32; 3]> = table.as_deref().map_or_else(Vec::new, |t| {
        t.biomes
            .iter()
            .map(|b| {
                let g = pack.materials.get(b.ground).albedo;
                let blade = pack.materials.get(b.ramp[1]).albedo;
                let k = b.grass;
                std::array::from_fn(|c| g[c] + (blade[c] - g[c]) * k)
            })
            .collect()
    });
    let mut height_img = image::RgbImage::new(n as u32, n as u32);
    let mut biome_img = image::RgbImage::new(n as u32, n as u32);
    let mut mat_img = image::RgbImage::new(n as u32, n as u32);
    let mut cave_img = grid
        .cave
        .as_ref()
        .map(|_| image::RgbImage::new(n as u32, n as u32));
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut land, mut wet) = (0usize, 0usize);
    let mut shares = vec![0usize; biome_rgb.len()];
    let top = |i: usize| {
        let w = grid.water[i];
        if w.is_nan() {
            grid.ground[i]
        } else {
            w.max(grid.ground[i])
        }
    };
    for pz in 0..n {
        for px in 0..n {
            let i = pz * n + px;
            let ground = grid.ground[i];
            lo = lo.min(ground);
            hi = hi.max(ground);
            let at = |dx: isize, dz: isize| {
                let x = (px as isize + dx).clamp(0, n as isize - 1) as usize;
                let z = (pz as isize + dz).clamp(0, n as isize - 1) as usize;
                top(z * n + x)
            };
            // Hillshade: light from the north-west, 45 degrees up.
            let gx = (at(1, 0) - at(-1, 0)) / (2.0 * step);
            let gz = (at(0, 1) - at(0, -1)) / (2.0 * step);
            let nrm = Vec3::new(-gx, 1.0, -gz).normalize();
            let shade = 0.35 + 0.65 * nrm.dot(Vec3::new(-0.5, 0.707, -0.5).normalize()).max(0.0);
            let water = (!grid.water[i].is_nan()).then_some(grid.water[i]);
            let tint = if let Some(w) = water {
                wet += 1;
                let d = (w - ground).min(20.0) / 20.0;
                [0.20 - 0.12 * d, 0.45 - 0.2 * d, 0.70 - 0.2 * d]
            } else {
                land += 1;
                hypsometric(ground)
            };
            let (x, z) = (px as u32, pz as u32);
            height_img.put_pixel(x, z, rgb(tint, shade));
            let b = grid.biome[i] as usize;
            let colour = if water.is_some() {
                tint.map(|v| v * v)
            } else if biome_rgb.is_empty() {
                [0.5, 0.6, 0.3]
            } else {
                let b = b.min(biome_rgb.len() - 1);
                shares[b] += 1;
                biome_rgb[b]
            };
            biome_img.put_pixel(x, z, rgb_linear(colour, shade));
            let albedo = if water.is_some() {
                tint.map(|v| v * v)
            } else {
                pack.materials.get(grid.surface[i]).albedo
            };
            mat_img.put_pixel(x, z, rgb_linear(albedo, shade));
            if let (Some(img), Some((share, open))) = (cave_img.as_mut(), grid.cave.as_ref()) {
                let c = if open[i] > 0.5 {
                    [1.0, 1.0, 1.0]
                } else if share[i] > 0.0 {
                    let s = share[i].clamp(0.0, 1.0).sqrt();
                    [0.35 + 0.65 * s, 0.05 + 0.75 * s * s, 0.05]
                } else if water.is_some() {
                    [0.10, 0.15, 0.30]
                } else {
                    [0.25, 0.25, 0.25]
                };
                img.put_pixel(x, z, rgb(c, shade.max(0.6)));
            }
        }
    }
    // A red cross on the preview's centre (the spawn or the camera).
    let mut images = vec![
        (path.to_path_buf(), height_img),
        (sibling(path, "_biomes"), biome_img),
        (sibling(path, "_materials"), mat_img),
    ];
    if let Some(img) = cave_img {
        images.push((sibling(path, "_caves"), img));
    }
    for (p, img) in &mut images {
        let c = n as u32 / 2;
        for d in 0..9u32 {
            let o = (c + d).saturating_sub(4);
            for (x, z) in [(o, c), (c, o)] {
                if x < n as u32 && z < n as u32 {
                    img.put_pixel(x, z, image::Rgb([230, 20, 20]));
                }
            }
        }
        img.save(&*p)
            .with_context(|| format!("writing {}", p.display()))?;
    }
    let total = (n * n) as f64;
    // The water's surface at the centre too: useful when placing a camera
    // over water.
    let water = generator
        .surface_at(centre.x, centre.z)
        .water
        .map_or_else(|| "none".to_string(), |w| format!("{w:.2} m"));
    println!(
        "gen-preview: {size_m} m around ({:.0}, {:.0}), seed {}: ground {lo:.1} .. {hi:.1} m, \
         at the centre {:.2} m (water {water}); land {:.1} %, water {:.1} %",
        centre.x,
        centre.z,
        args.world_seed(),
        generator.height_at(centre.x, centre.z),
        100.0 * land as f64 / total,
        100.0 * wet as f64 / total
    );
    if let Some(t) = table.as_deref() {
        let dry_land = shares.iter().sum::<usize>().max(1) as f64;
        let list: Vec<String> = t
            .biomes
            .iter()
            .zip(&shares)
            .map(|(b, n)| format!("{} {:.1} %", b.name, 100.0 * *n as f64 / dry_land))
            .collect();
        println!("gen-preview: biomes of the land: {}", list.join(", "));
    }
    let names: Vec<String> = images
        .iter()
        .map(|(p, _)| p.display().to_string())
        .collect();
    println!("gen-preview: wrote {}", names.join(", "));
    Ok(())
}

/// The finest level whose columns cover `size_m` in at most
/// [`MAX_COLUMNS`] across.
fn lod_for(size_m: f32) -> u8 {
    let vs = size_m / MAX_COLUMNS;
    (vs * 16.0).log2().ceil().clamp(0.0, 7.0) as u8
}

/// Preview the columns of the square of side `size_m` around `centre`.
fn sample(g: &GeneratorPipeline, centre: Vec3, size_m: f32) -> Grid {
    let lod = lod_for(size_m);
    let vs = lithium_core::coords::voxel_size_m(lod);
    let n = (size_m / vs).round().max(1.0) as usize;
    let c0x = ((centre.x - 0.5 * size_m) / vs).floor() as i32;
    let c0z = ((centre.z - 0.5 * size_m) / vs).floor() as i32;
    let (t0x, t0z) = (c0x.div_euclid(64), c0z.div_euclid(64));
    let (t1x, t1z) = (
        (c0x + n as i32 - 1).div_euclid(64),
        (c0z + n as i32 - 1).div_euclid(64),
    );
    let tiles: Vec<(i32, i32)> = (t0z..=t1z)
        .flat_map(|z| (t0x..=t1x).map(move |x| (x, z)))
        .collect();
    // On the engine's work pool (C11; this tool waits for it).
    let done: Vec<PreviewTile> = lithium_core::work::engine().install(Priority::Background, || {
        tiles
            .par_iter()
            .map_init(ColumnScratch::default, |s, &(tx, tz)| {
                let mut t = PreviewTile::default();
                g.preview_tile(lod, tx, tz, s, &mut t);
                t
            })
            .collect()
    });
    let mut grid = Grid {
        n,
        vs,
        ground: vec![0.0; n * n],
        water: vec![f32::NAN; n * n],
        surface: vec![0; n * n],
        biome: vec![0; n * n],
        cave: done
            .first()
            .and_then(|t| t.layers.get("cave"))
            .map(|_| (vec![0.0; n * n], vec![0.0; n * n])),
    };
    for (t, &(tx, tz)) in done.iter().zip(&tiles) {
        for z in 0..64 {
            for x in 0..64 {
                let (gx, gz) = (tx * 64 + x - c0x, tz * 64 + z - c0z);
                if gx < 0 || gz < 0 || gx >= n as i32 || gz >= n as i32 {
                    continue;
                }
                let (i, j) = ((gz as usize) * n + gx as usize, (x + z * 64) as usize);
                grid.ground[i] = t.ground[j];
                grid.water[i] = t.water[j];
                grid.surface[i] = t.surface[j];
                grid.biome[i] = t.biome[j];
                if let Some((share, open)) = grid.cave.as_mut() {
                    share[i] = t.layers.get("cave").map_or(0.0, |l| l[j]);
                    open[i] = t.layers.get("cave_open").map_or(0.0, |l| l[j]);
                }
            }
        }
    }
    grid
}

/// A map colour (linear RGB) for ground at `h` metres: green lowland,
/// olive and brown hills, grey rock, white peaks.
fn hypsometric(h: f32) -> [f32; 3] {
    const STOPS: [(f32, [f32; 3]); 6] = [
        (-2.0, [0.30, 0.40, 0.22]),
        (6.0, [0.16, 0.36, 0.10]),
        (20.0, [0.42, 0.45, 0.18]),
        (45.0, [0.45, 0.33, 0.20]),
        (80.0, [0.50, 0.50, 0.52]),
        (130.0, [0.95, 0.95, 0.97]),
    ];
    let mut prev = STOPS[0];
    for s in STOPS {
        if h <= s.0 {
            let t = ((h - prev.0) / (s.0 - prev.0).max(1e-3)).clamp(0.0, 1.0);
            return std::array::from_fn(|c| prev.1[c] + (s.1[c] - prev.1[c]) * t);
        }
        prev = s;
    }
    prev.1
}

/// An sRGB-ish map colour times `shade`.
fn rgb(c: [f32; 3], shade: f32) -> image::Rgb<u8> {
    image::Rgb(c.map(|v| ((v * shade).clamp(0.0, 1.0) * 255.0).round() as u8))
}

/// A linear albedo, shaded, encoded for display (a plain gamma 2.2).
fn rgb_linear(c: [f32; 3], shade: f32) -> image::Rgb<u8> {
    image::Rgb(c.map(|v| {
        let lin = (v * shade).clamp(0.0, 1.0);
        (lin.powf(1.0 / 2.2) * 255.0).round() as u8
    }))
}

/// `path` with `suffix` added to its file stem.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let stem = path
        .file_stem()
        .map_or_else(|| "preview".into(), |s| s.to_string_lossy().into_owned());
    let ext = path
        .extension()
        .map_or_else(|| "png".into(), |e| e.to_string_lossy().into_owned());
    path.with_file_name(format!("{stem}{suffix}.{ext}"))
}
