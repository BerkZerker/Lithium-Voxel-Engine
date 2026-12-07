//! `lithium gen-stats`: generate the default window and report memory.

use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Args;
use lithium_core::stats::MIB;
use lithium_core::work::Priority;
use lithium_core::{Brick, MaterialRegistry, World};

use crate::cli::CameraArg;
use crate::scene::world_config;
use crate::worldgen::generate_level;

mod albedo;
mod canopy;
mod find;
mod relief;
mod structures;

/// Arguments for `gen-stats`.
#[derive(Debug, Args)]
pub(crate) struct GenStatsArgs {
    /// World seed (default: the reference seed, docs/WORLD_SEED.md).
    #[arg(long, default_value_t = lithium_gen::REFERENCE_SEED)]
    pub seed: u64,
    /// Number of clipmap levels (1..=8).
    #[arg(long, default_value_t = 4)]
    pub levels: usize,
    /// Side of every level's cube window in chunks.
    #[arg(long, default_value_t = lithium_core::DEFAULT_WINDOW)]
    pub lod_window: u32,
    /// Simulation reach in metres: level 0's window widened past its traced
    /// cube for the simulation; 0 for none.
    #[arg(long, default_value_t = lithium_core::config::DEFAULT_SIM_REACH_M)]
    pub sim_distance: u32,
    /// Override the brick pool capacity (default from WorldConfig).
    #[arg(long)]
    pub brick_capacity: Option<u32>,
    /// Content pack directory (its generator.toml and materials; default
    /// as for the renderer).
    #[arg(long)]
    pub content: Option<std::path::PathBuf>,
    /// Also classify each level's pool bricks by content.
    #[arg(long)]
    pub breakdown: bool,
    /// Instead: generate every chunk of each level window on one thread,
    /// without inserting, and print the time per generator stage and
    /// phase (bounds, features, columns, fill) per chunk.
    #[arg(long)]
    pub stages: bool,
    /// With `--stages`: also hash every chunk generated (its packed
    /// voxels, in window order) and print each level's hash, to check a
    /// generator change leaves the world as it was.
    #[arg(long)]
    pub hash: bool,
    /// Centre the level windows on `X,Z` (metres, at the ground there)
    /// or `X,Y,Z` instead of the origin: a forest's, a mountain's or a
    /// cave's pool use.
    #[arg(long, value_parser = parse_at)]
    pub at: Option<glam::Vec3>,
    /// Also cast a 640x360 frame of CPU rays from camera `X,Y,Z,YAW,PITCH`
    /// (the windows centred on it) and print the mean ground albedo on each
    /// side of every level hand-over (the LOD colour step).
    #[arg(long, value_parser = crate::cli::parse_camera)]
    pub albedo_scan: Option<CameraArg>,
    /// Instead: sample the ground every 4 m over a square around the origin
    /// (or `--at`) and print how hilly it is: land and lowland shares,
    /// height std per scale band (over land, the lowland and ground under
    /// 20 m), 128 m block relief, biome and landform shares.
    #[arg(long)]
    pub relief: bool,
    /// Instead: grow every tree of a square of `--size` around the origin
    /// (or `--at`) and print the share of the ground under a crown in
    /// closed stands, open woods and sparse ground, and the tree heights.
    #[arg(long)]
    pub canopy: bool,
    /// Instead: build every structure of the `structures` stage in a
    /// square of `--size` around the origin (or `--at`) and list each
    /// one's set, place, floor, size, age and a camera framing it.
    #[arg(long)]
    pub structures: bool,
    /// Instead: list the landmarks of this kind (`scar`) within half of
    /// `--size` of the origin (or `--at`), nearest first, each with a
    /// `--camera` that frames it.
    #[arg(long, value_enum)]
    pub find: Option<find::FindKind>,
    /// Side of the `--relief`, `--canopy`, `--structures` and `--find` square, metres.
    #[arg(long, default_value_t = 4096.0)]
    pub size: f32,
}

/// `--stages`: per-stage generation times, single-threaded.
fn run_stages(world: &World, generator: &lithium_gen::GeneratorPipeline, hash: bool) {
    use lithium_core::PackedChunk;
    use lithium_core::hash::StableHasher;
    use lithium_core::state_hash::packed_hash;
    use lithium_gen::{ChunkBuilder, ChunkKind, StageTimes};
    let mut total = StageTimes::default();
    let mut b = ChunkBuilder::new();
    let mut packed = PackedChunk::empty();
    if hash {
        println!("pipeline hash {:016x}", generator.stable_hash());
    }
    let t0 = Instant::now();
    for (li, level) in world.levels.iter().enumerate() {
        let lod = level.lod;
        let mut times = StageTimes::default();
        let mut h = StableHasher::new();
        let t = Instant::now();
        for c in level.window_coords() {
            let kind = generator.generate_timed(lod, c, &mut b, &mut times);
            if hash {
                // Not in the stage times: what generate_packed_into stores.
                match kind {
                    ChunkKind::Empty => packed.clear(),
                    ChunkKind::Uniform(m) => {
                        packed.clear();
                        packed.data = lithium_core::ChunkData::uniform_of(m);
                    }
                    ChunkKind::Mixed => b.pack_into(&mut packed),
                }
                h.write_u64(packed_hash(&packed));
            }
        }
        let wall = t.elapsed().as_secs_f64();
        print_stage_times(&format!("level {li}"), &times, wall);
        if hash {
            println!("  level {li} hash {:016x}", h.finish());
        }
        total.merge(&times);
    }
    print_stage_times("all levels", &total, t0.elapsed().as_secs_f64());
}

fn print_stage_times(title: &str, t: &lithium_gen::StageTimes, wall_s: f64) {
    let n = t.chunks.max(1) as f64;
    println!(
        "{title}: {} chunks ({} filled) in {wall_s:.2} s: {:.3} ms per chunk, {:.3} ms per filled chunk",
        t.chunks,
        t.filled,
        wall_s * 1e3 / n,
        wall_s * 1e3 / t.filled.max(1) as f64
    );
    println!(
        "  {:<10} {:>9} {:>9} {:>9} {:>9} {:>9}   (us per chunk)",
        "stage", "bounds", "features", "columns", "fill", "total"
    );
    for (name, ns) in t.stages.iter().zip(&t.ns) {
        let us = |v: u64| v as f64 / 1e3 / n;
        println!(
            "  {:<10} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1}",
            name,
            us(ns[0]),
            us(ns[1]),
            us(ns[2]),
            us(ns[3]),
            us(ns.iter().sum())
        );
    }
}

/// Materials `--breakdown` sorts bricks by, by name in the pack (names it
/// lacks are skipped): mushrooms count with the flora, the bare ground
/// materials as surface.
struct Breakdown {
    flora: [bool; 256],
    surface: [bool; 256],
}

impl Breakdown {
    /// Mushroom materials, counted with grass and flowers.
    const FLORA: [&str; 2] = ["mushroom", "mushroom_stem"];
    /// Bare ground: surface that is not stone-like rock.
    const SURFACE: [&str; 8] = [
        "grass", "sand", "snow", "dirt", "gravel", "moss", "mud", "turf_dry",
    ];

    fn new(materials: &MaterialRegistry) -> Self {
        let table = |names: &[&str]| {
            let mut t = [false; 256];
            for id in names.iter().filter_map(|n| materials.id_of(n)) {
                t[id as usize] = true;
            }
            t
        };
        Self {
            flora: table(&Self::FLORA),
            surface: table(&Self::SURFACE),
        }
    }

    /// What a mixed brick mostly contains: trees (by the `tree` flag),
    /// grass and flowers (`blade`), bare surface, or stone only.
    fn category(&self, b: &Brick, materials: &MaterialRegistry) -> usize {
        use lithium_core::materials::{FLAG_BLADE, FLAG_TREE};
        let mut has = [false; 256];
        for &v in &b.voxels {
            has[v as usize] = true;
        }
        let flagged =
            |flag: u32| (1..256).any(|m| has[m] && materials.get(m as u8).flags & flag != 0);
        let any = |set: &[bool; 256]| (1..256).any(|m| has[m] && set[m]);
        if flagged(FLAG_TREE) {
            0 // trees, shrubs and logs
        } else if flagged(FLAG_BLADE) || any(&self.flora) {
            1 // grass, flowers and mushrooms
        } else if any(&self.surface) {
            2 // surface without flora
        } else {
            3 // stone only: caves and cliffs
        }
    }
}

/// Whether a brick holds grass blades or flowers (which would require a
/// per-voxel wind-weight attribute page).
fn has_blades(b: &Brick, materials: &MaterialRegistry) -> bool {
    b.voxels
        .iter()
        .any(|&v| v != 0 && materials.get(v).flags & lithium_core::materials::FLAG_BLADE != 0)
}

fn print_breakdown(world: &World, li: usize) {
    let mut counts = [0u32; 4];
    let mut blades = 0u64;
    let kinds = Breakdown::new(&world.materials);
    for r in &world.levels[li].table {
        if let Some(ci) = r.index() {
            for bi in world.chunks.get(ci).pool_bricks() {
                let b = world.bricks.get(bi);
                counts[kinds.category(b, &world.materials)] += 1;
                blades += has_blades(b, &world.materials) as u64;
            }
        }
    }
    println!(
        "      bricks by content: trees/shrubs/logs {}, grass/flowers/mushrooms {}, bare surface/rocks {}, stone-only (caves/cliffs/boulders) {}",
        counts[0], counts[1], counts[2], counts[3]
    );
    // Memory estimate for a per-voxel wind weight attribute: one
    // page per blade brick, 8 KiB on the GPU (four u32 layers), 2 KiB on
    // the CPU per layer; a dedicated byte layer would still be 512 B.
    let page = lithium_core::attr::ATTR_PAGE_WORDS as u64 * 4;
    println!(
        "      blade bricks {blades}: a wind_weight attribute would need {blades} pages, {:.0} MB of GPU pages ({:.0} MB as a byte layer)",
        (blades * page) as f64 / MIB,
        (blades * 512) as f64 / MIB
    );
}

/// `X,Z` metres (the height NaN: at the ground) or `X,Y,Z`.
fn parse_at(s: &str) -> Result<glam::Vec3, String> {
    let v: Vec<f32> = s
        .split(',')
        .map(|p| p.trim().parse::<f32>().map_err(|e| format!("{p:?}: {e}")))
        .collect::<Result<_, _>>()?;
    match v[..] {
        [x, z] if x.is_finite() && z.is_finite() => Ok(glam::Vec3::new(x, f32::NAN, z)),
        [x, y, z] if x.is_finite() && y.is_finite() && z.is_finite() => {
            Ok(glam::Vec3::new(x, y, z))
        }
        _ => Err(format!("expected X,Z or X,Y,Z metres, got {s:?}")),
    }
}

/// Generate all level windows centred on the origin (or `--at`) and
/// print statistics.
pub(crate) fn run(args: &GenStatsArgs) -> Result<()> {
    let mut world = World::new(world_config(
        args.levels,
        args.lod_window,
        args.sim_distance,
        args.brick_capacity,
    )?);
    let pack = lithium_content::ContentPack::find(args.content.as_deref())?;
    pack.install(&mut world);
    let generator = pack.pipeline(args.seed, &lithium_gen::GeneratorRegistry::new())?;
    if args.relief {
        let c = args
            .at
            .map_or(glam::Vec2::ZERO, |a| glam::Vec2::new(a.x, a.z));
        lithium_core::work::engine().install(Priority::Background, || {
            let ceiling = crate::scene::spawn_ceiling(&pack.sky);
            relief::report(&generator, args.seed, c, args.size, ceiling)
        });
        return Ok(());
    }
    if let Some(kind) = args.find {
        let c = args
            .at
            .map_or(glam::Vec2::ZERO, |a| glam::Vec2::new(a.x, a.z));
        find::report(&generator, kind, c, args.size);
        return Ok(());
    }
    if args.canopy {
        let c = args
            .at
            .map_or(glam::Vec2::ZERO, |a| glam::Vec2::new(a.x, a.z));
        canopy::report(&generator, c, args.size);
        return Ok(());
    }
    if args.structures {
        let c = args
            .at
            .map_or(glam::Vec2::ZERO, |a| glam::Vec2::new(a.x, a.z));
        structures::report(&generator, c, args.size);
        return Ok(());
    }
    if let Some(cam) = &args.albedo_scan {
        world.recenter_all(cam.position, &mut Vec::new());
    } else if let Some(at) = args.at {
        let y = if at.y.is_nan() {
            generator.height_at(at.x, at.z)
        } else {
            at.y
        };
        world.recenter_all(
            glam::DVec3::new(at.x as f64, y as f64, at.z as f64),
            &mut Vec::new(),
        );
    }
    if args.stages {
        run_stages(&world, &generator, args.hash);
        return Ok(());
    }
    log::info!(
        "gen-stats: seed {}, {} levels, brick pool capacity {} ({:.0} MB), {} threads",
        args.seed,
        args.levels,
        world.bricks.capacity(),
        world.bricks.capacity() as f64 * size_of::<Brick>() as f64 / MIB,
        lithium_core::work::engine().threads(Priority::Background)
    );

    println!(
        "{:>5} {:>7} {:>7} {:>7} {:>7} {:>7} {:>8} {:>9} {:>9} {:>9} {:>9} {:>8}",
        "level",
        "voxel",
        "slots",
        "loaded",
        "empty",
        "uniform",
        "mixed",
        "bricks",
        "unif.brk",
        "MB",
        "gen s",
        "failed"
    );
    let total = Instant::now();
    let mut gen_total = Duration::ZERO;
    for li in 0..world.levels.len() {
        // On the engine's work pool (C11; this tool waits for it).
        let report = lithium_core::work::engine().install(Priority::Background, || {
            generate_level(&mut world, &generator, li)
        });
        let (failed, elapsed) = (report.failed, report.elapsed);
        gen_total += elapsed;
        if let Some(e) = report.first_error {
            log::warn!("level {li}: {failed} chunks failed to insert, first error: {e}");
        }
        let s = world.level_stats(li);
        println!(
            "{:>5} {:>6.2}m {:>7} {:>7} {:>7} {:>7} {:>8} {:>9} {:>9} {:>9.1} {:>9.2} {:>8}",
            li,
            world.levels[li].voxel_size_m(),
            s.slots,
            s.loaded(),
            s.empty_chunks,
            s.uniform_chunks,
            s.mixed_chunks,
            s.pool_bricks,
            s.uniform_bricks,
            s.bytes() as f64 / MIB,
            elapsed.as_secs_f64(),
            failed
        );
        if args.breakdown {
            print_breakdown(&world, li);
        }
    }
    println!(
        "total: bricks {} / {} ({:.1}%), chunks {} / {}, pool memory {:.1} MB, generation + insertion {:.2} s (wall {:.2} s)",
        world.bricks.used(),
        world.bricks.capacity(),
        100.0 * world.bricks.used() as f64 / world.bricks.capacity() as f64,
        world.chunks.used(),
        world.chunks.capacity(),
        world.pool_bytes() as f64 / MIB,
        gen_total.as_secs_f64(),
        total.elapsed().as_secs_f64()
    );
    if let Some(cam) = &args.albedo_scan {
        albedo::scan(&world, cam, pack.look.camera.fov_deg);
    }
    Ok(())
}
