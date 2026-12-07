//! Piece load check benchmark on a large castle-like structure. Two rings of running-bond curtain walls (example pack
//! brick and mortar) stand on flat stone; then one brick is placed on
//! top of a wall and one explosive goes off in a wall, both through
//! `EditHistory` (the authority's path, which runs the check after
//! each step).
//!
//! `cargo run --release -p lithium-core --example castle_load --
//! [units] [courses] [rings]` prints one JSON line: the pieces and
//! storage bricks the check reads, the time of `World::plan_load` over
//! the whole structure (median of 5), and the time of the placement and
//! the blast steps with their checks.

use std::time::Instant;

use glam::{IVec3, UVec3, Vec3};
use lithium_core::config::{LevelConfig, WorldConfig};
use lithium_core::destruct::{MAX_DEBRIS_OBJECTS, ToolPreset};
use lithium_core::materials::MaterialRegistry;
use lithium_core::place::families::{Bond, Masonry};
use lithium_core::place::{Overlap, PlaceCommand, PlacePose};
use lithium_core::{EditHistory, PackedChunk, World};

/// The example pack's materials (brick, mortar and their limits).
const MATERIALS: &str = include_str!("../../../../content/example/materials.toml");

fn world() -> World {
    let mut config = WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(16, 8, 16),
        max_trace_distance: f32::INFINITY,
    }]);
    config.brick_pool_capacity = 600_000;
    let mut w = World::new(config);
    w.materials = MaterialRegistry::from_toml(MATERIALS).expect("example materials");
    let id = |n: &str| w.materials.id_of(n).expect("material");
    let (stone, brick, mortar) = (id("stone"), id("brick"), id("mortar"));
    w.patterns
        .register(Masonry::new(
            "wall",
            IVec3::new(8, 4, 4),
            1,
            Bond::Running,
            [brick, mortar, 0, 0],
        ))
        .expect("pattern");
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(stone)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).expect("chunk");
    }
    w
}

fn wall(w: &mut World, at: IVec3, yaw: u16, extent: [i32; 3], overlap: Overlap) -> PlaceCommand {
    let pose = PlacePose {
        anchor: at.as_i64vec3() * 256,
        yaw,
    };
    let mut c = w.patterns.command("wall", pose, extent).expect("wall");
    c.serial = w.allocate_placement_serial();
    c.overlap = overlap;
    c
}

/// Rings of four walls each, `units` bricks long and `courses` high,
/// the ring `k` one brick inside ring `k - 1` (the walls touch).
fn castle(w: &mut World, units: i32, courses: i32, rings: i32) {
    let side = 9 * units;
    let lo = IVec3::new(-side / 2, 0, -side / 2);
    let mut h = EditHistory::new(0);
    for k in 0..rings {
        let o = lo + IVec3::new(4 * k, 0, 4 * k);
        let s = side - 8 * k;
        let n = (s + 8) / 9;
        let walls = [
            (o, 0, Overlap::FillAir),
            (o + IVec3::new(0, 0, s - 4), 0, Overlap::FillAir),
            (o + IVec3::new(0, 0, s), 16384, Overlap::FillAir),
            (o + IVec3::new(s - 4, 0, s), 16384, Overlap::FillAir),
        ];
        for (at, yaw, overlap) in walls {
            let c = wall(w, at, yaw, [n, courses, 0], overlap);
            h.place(w, &c, &[]).expect("wall placed");
        }
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |i: usize, d: i32| args.get(i).map_or(d, |s| s.parse().expect("integer"));
    let (units, courses, rings) = (arg(1, 40), arg(2, 25), arg(3, 2));
    let mut w = world();
    let t = Instant::now();
    castle(&mut w, units, courses, rings);
    let build_s = t.elapsed().as_secs_f64();
    let side = 9 * units;
    // The whole structure, from the middle of the south wall.
    let mid = IVec3::new(0, 5 * courses / 2, -side / 2 + 1);
    let check = w
        .load_check_for([mid >> 3])
        .expect("pieces at the south wall");
    let mut plan = w.plan_load(&check);
    let plan_ms = median(
        (0..5)
            .map(|_| {
                let t = Instant::now();
                plan = w.plan_load(&check);
                t.elapsed().as_secs_f64() * 1e3
            })
            .collect(),
    );
    let (pieces, dropped, capped) = (plan.pieces, plan.dropped, plan.capped);
    let structure_pages = w.structure_layer.len();

    // A brick on top of the south wall, through the history.
    let mut h = EditHistory::default();
    let top = IVec3::new(0, 5 * courses, -side / 2);
    let c = wall(&mut w, top, 0, [1, 1, 0], Overlap::FillAir);
    let t = Instant::now();
    h.place(&mut w, &c, &[]).expect("brick placed");
    let place_ms = t.elapsed().as_secs_f64() * 1e3;

    // An explosive in the south wall, 1 m up.
    // A round blast that throws its rubble (force set below, bias 0).
    let mut explosive = ToolPreset::new("blast", 4.0, 0.0);
    explosive.throw = 1.0;
    explosive.broken = lithium_core::destruct::BrokenAs::Chunks;
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = explosive
        .command(IVec3::new(20, 16, -side / 2 + 2), Vec3::Z, 5.4, 7)
        .with_serial(serial);
    let t = Instant::now();
    let blast = w.plan_destroy(&cmd).expect("the blast plans");
    let destroy_plan_ms = t.elapsed().as_secs_f64() * 1e3;
    let keys: Vec<IVec3> = blast.writes.keys().collect();
    let debris = blast.debris.len();
    let objects_before = w.objects.len();
    let t = Instant::now();
    h.destroy(&mut w, blast).expect("the blast applies");
    let destroy_ms = t.elapsed().as_secs_f64() * 1e3;
    let fell = w.objects.len() - objects_before - debris;
    let after = w.load_check_for(keys).expect("pieces near the blast");
    let t = Instant::now();
    let again = w.plan_load(&after);
    let blast_check_ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "{{\"units\":{units},\"courses\":{courses},\"rings\":{rings},\"build_s\":{build_s:.1},\
\"structure_pages\":{structure_pages},\"pieces\":{pieces},\"dropped\":{dropped},\"capped\":{capped},\
\"plan_load_ms\":{plan_ms:.2},\"place_step_ms\":{place_ms:.2},\"destroy_plan_ms\":{destroy_plan_ms:.2},\
\"destroy_step_ms\":{destroy_ms:.2},\"blast_debris\":{debris},\"load_fell\":{fell},\
\"plan_load_after_blast_ms\":{blast_check_ms:.2},\"pieces_after_blast\":{}}}",
        again.pieces
    );
}
