//! Phase: destruction with pieces. Masonry walls break into whole bricks,
//! a brick joined by mortar stays, loose rock splits along its fracture
//! cells, and a world without pieces or fracture material destroys
//! exactly as before.

use glam::{IVec3, Vec3};

use super::debris::DebrisKind;
use super::fracture::{cell_at, cell_voxels};
use super::tests::{empty_world, paint, random_command, random_world};
use super::{DestroyPlan, MAX_DEBRIS_OBJECTS};
use crate::attr::StructureByte;
use crate::materials::MaterialRegistry;
use crate::testutil::mat::*;
use crate::testutil::{PALETTE_TOML, Rng};
use crate::{EditHistory, World};

/// Fracture cell edge of the test stone, metres.
const CELL_M: f32 = 0.3;
/// Fracture seed of the test worlds.
const FSEED: u32 = 0xB3F0;

/// A masonry brick material appended to the test palette (ids kept).
const BRICK_TOML: &str = r#"
[[material]]
name = "brick"
albedo = [0.6, 0.25, 0.15]
roughness = 0.9
[material.physics]
drain = 3.0
density = 1900.0
debris = "rigid"
"#;

/// The test palette with Voronoi fracture in its stone and a masonry
/// brick material at the end.
fn masonry_palette() -> MaterialRegistry {
    let (head, tail) = PALETTE_TOML
        .split_once("name = \"stone\"")
        .expect("the palette has stone");
    let tail = tail.replacen(
        "conducts = true\n",
        &format!("conducts = true\nfracture_cell_m = {CELL_M}\nfracture_weak = 0.5\n"),
        1,
    );
    let text = format!("{head}name = \"stone\"{tail}{BRICK_TOML}");
    MaterialRegistry::from_toml(&text).expect("the masonry palette parses")
}

fn brick_id(w: &World) -> u8 {
    w.materials
        .id_of("brick")
        .expect("the masonry palette has brick")
}

/// Give `w` the masonry palette (fracture in its stone) and a fracture
/// seed.
pub(super) fn with_fracture(w: &mut World) {
    w.materials = masonry_palette();
    w.config.fracture_seed = FSEED;
}

/// Colour the solid voxels of the cube of `half` voxels around the origin
/// in blocks of 4x2x4 voxels: a quarter natural (colour 0), the rest a
/// hashed colour, so neighbouring blocks form seams.
pub(super) fn colour_blocks(w: &mut World, half: i32, seed: u32) {
    for z in -half..half {
        for y in -half..half {
            for x in -half..half {
                let v = IVec3::new(x, y, z);
                if w.get_voxel(0, v) == 0 {
                    continue;
                }
                let b = v.div_euclid(IVec3::new(4, 2, 4));
                let h = crate::hash::hash3(seed, b.x, b.y, b.z);
                let colour = if h.is_multiple_of(4) {
                    0
                } else {
                    1 + (h >> 3) % 7
                };
                let byte = StructureByte::new(0, colour as u8, h & 1 << 9 != 0).unwrap();
                w.set_structure(v, byte).unwrap();
            }
        }
    }
}

/// A masonry brick of a laid wall: its min corner and colour.
#[derive(Debug, Clone, Copy)]
pub(super) struct Laid {
    pub lo: IVec3,
    pub colour: u8,
}

/// Masonry brick size (8x4x4 voxels).
const BRICK: IVec3 = IVec3::new(8, 4, 4);

/// Lay a mortared wall of `n` bricks per course and `courses` courses,
/// one brick (4 voxels) thick, min corner `lo`: 8x4x4 bricks of `brick`
/// in running bond with 1-voxel `MORTAR` joints (odd courses shifted by
/// half a brick, mortar filling their ends). Brick voxels get piece
/// colours (1..=7, cycling) and the built bit; mortar gets the built bit
/// only. Returns the bricks.
pub(super) fn lay_wall(w: &mut World, lo: IVec3, n: i32, courses: i32, brick: u8) -> Vec<Laid> {
    let size = IVec3::new(n * 9 - 1, courses * 5 - 1, BRICK.z);
    paint(w, lo, lo + size, |_| MORTAR);
    let mut laid = Vec::new();
    for c in 0..courses {
        let shift = (c % 2) * 4;
        for k in 0..n {
            let b = lo + IVec3::new(shift + k * 9, c * 5, 0);
            if b.x + BRICK.x > lo.x + size.x {
                break;
            }
            let colour = ((k + c * 3) % 7 + 1) as u8;
            paint(w, b, b + BRICK, |_| brick);
            laid.push(Laid { lo: b, colour });
        }
    }
    for z in lo.z..lo.z + size.z {
        for y in lo.y..lo.y + size.y {
            for x in lo.x..lo.x + size.x {
                let v = IVec3::new(x, y, z);
                let colour = laid
                    .iter()
                    .find(|l| v.cmpge(l.lo).all() && v.cmplt(l.lo + BRICK).all())
                    .map_or(0, |l| l.colour);
                let byte = StructureByte::new(0, colour, true).unwrap();
                w.set_structure(v, byte).unwrap();
            }
        }
    }
    laid
}

/// A wall of 5 bricks by 6 courses on a narrow dirt pillar over a stone
/// floor; with `post`, a stone post at its left end mortared to it.
/// Returns the world, the bricks and the pillar's middle.
fn wall_on_pillar(post: bool) -> (World, Vec<Laid>, IVec3) {
    let mut w = empty_world();
    with_fracture(&mut w);
    let brick = brick_id(&w);
    paint(
        &mut w,
        IVec3::new(-40, -48, -16),
        IVec3::new(40, -40, 20),
        |_| STONE,
    );
    paint(
        &mut w,
        IVec3::new(-2, -40, 0),
        IVec3::new(2, -20, 4),
        |_| DIRT,
    );
    let laid = lay_wall(&mut w, IVec3::new(-22, -20, 0), 5, 6, brick);
    if post {
        // A mortar joint down the wall's left end, then the post.
        paint(
            &mut w,
            IVec3::new(-23, -20, 0),
            IVec3::new(-22, 9, 4),
            |_| MORTAR,
        );
        paint(
            &mut w,
            IVec3::new(-27, -40, 0),
            IVec3::new(-23, 9, 4),
            |_| STONE,
        );
    }
    (w, laid, IVec3::new(0, -32, 1))
}

/// An explosive at `at` with serials.
fn blast(w: &mut World, at: IVec3, force: f32) -> DestroyPlan {
    let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
    let cmd = crate::testutil::tools::blast()
        .command(at, Vec3::ZERO, force, 7)
        .with_serial(serial);
    w.plan_destroy(&cmd).unwrap()
}

/// Which laid brick holds `v`.
fn brick_of(laid: &[Laid], v: IVec3) -> Option<usize> {
    laid.iter()
        .position(|l| v.cmpge(l.lo).all() && v.cmplt(l.lo + BRICK).all())
}

#[test]
fn a_wall_blasted_at_its_base_frees_whole_bricks() {
    let (mut w, laid, pillar) = wall_on_pillar(false);
    let brick = brick_id(&w);
    let plan = blast(&mut w, pillar, 1.0);
    let mut whole = 0;
    for p in &plan.debris {
        // Every object is (part of) one brick, never mortar or two bricks.
        let b = brick_of(&laid, p.voxels[0].0).expect("debris is brick");
        assert!(
            p.voxels
                .iter()
                .all(|&(v, m)| m == brick && brick_of(&laid, v) == Some(b)),
            "one piece per object"
        );
        whole += (p.voxels.len() == 128) as u32;
    }
    assert!(whole >= 20, "whole bricks freed: {whole} of {}", laid.len());
    assert!(
        plan.remnants.iter().filter(|r| r.1 == MORTAR).count() > 500,
        "the loose mortar falls as particles"
    );
    let report = EditHistory::default().destroy(&mut w, plan).unwrap();
    assert!(report.objects >= 20);
}

#[test]
fn a_brick_joined_by_mortar_stays() {
    let (mut w, laid, pillar) = wall_on_pillar(true);
    let plan = blast(&mut w, pillar, 1.0);
    assert!(
        plan.debris.iter().all(|p| p.voxels.len() < 128),
        "nothing whole falls: {:?}",
        plan.report
    );
    EditHistory::default().destroy(&mut w, plan).unwrap();
    // The upper courses still stand, every voxel in place.
    let brick = brick_id(&w);
    for l in laid.iter().filter(|l| l.lo.y >= -10) {
        for z in 0..4 {
            for y in 0..4 {
                for x in 0..8 {
                    assert_eq!(w.get_voxel(0, l.lo + IVec3::new(x, y, z)), brick);
                }
            }
        }
    }
}

#[test]
fn loose_rock_breaks_along_its_fracture_cells() {
    let mut w = empty_world();
    with_fracture(&mut w);
    paint(
        &mut w,
        IVec3::new(-40, -48, -40),
        IVec3::new(40, -40, 40),
        |_| STONE,
    );
    paint(
        &mut w,
        IVec3::new(-2, -40, -2),
        IVec3::new(2, -20, 2),
        |_| DIRT,
    );
    paint(
        &mut w,
        IVec3::new(-20, -20, -20),
        IVec3::new(20, -14, 20),
        |_| STONE,
    );
    let plan = blast(&mut w, IVec3::new(0, -30, 0), 1.0);
    let s = cell_voxels(CELL_M);
    let mut floating = 0;
    for p in &plan.debris {
        let cell = cell_at(FSEED, s, p.voxels[0].0).cell;
        assert!(
            p.voxels
                .iter()
                .all(|&(v, _)| cell_at(FSEED, s, v).cell == cell),
            "a {:?} piece crosses a cell wall",
            p.kind
        );
        floating += (p.kind == DebrisKind::Floating) as u32;
    }
    assert!(floating > 20, "the slab broke into cells: {floating}");
}

#[test]
fn rubble_chunks_of_fracture_rock_are_cells() {
    let mut w = empty_world();
    with_fracture(&mut w);
    paint(
        &mut w,
        IVec3::new(-48, -48, -48),
        IVec3::new(48, 0, 48),
        |_| STONE,
    );
    let plan = blast(&mut w, IVec3::new(0, -1, 0), 4.0);
    let s = cell_voxels(CELL_M);
    let chunks: Vec<_> = plan
        .debris
        .iter()
        .filter(|p| p.kind == DebrisKind::Chunk)
        .collect();
    assert!(!chunks.is_empty(), "{:?}", plan.report);
    for p in chunks {
        let cell = cell_at(FSEED, s, p.voxels[0].0).cell;
        assert!(
            p.voxels
                .iter()
                .all(|&(v, _)| cell_at(FSEED, s, v).cell == cell)
        );
    }
}

/// FNV-1a over a plan's writes, wear, debris and remnants.
fn plan_hash(plan: &DestroyPlan) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |x: i64| {
        for b in x.to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
    };
    for (gb, b) in &plan.writes.bricks {
        eat(gb.x as i64);
        eat(gb.y as i64);
        eat(gb.z as i64);
        for &m in b.voxels.iter() {
            eat(m as i64);
        }
    }
    for &(v, m, w) in &plan.wear {
        eat(((v.x as i64) << 40) ^ ((v.y as i64) << 20) ^ v.z as i64);
        eat(m as i64);
        eat(w as i64);
    }
    for (v, m) in &plan.remnants {
        eat(((v.x as i64) << 40) ^ ((v.y as i64) << 20) ^ v.z as i64);
        eat(*m as i64);
    }
    for p in &plan.debris {
        eat(p.kind as i64);
        eat(p.velocity.x as i64 ^ (p.angular_velocity.y as i64) << 32);
        for (v, m) in &p.voxels {
            eat(((v.x as i64) << 40) ^ ((v.y as i64) << 20) ^ v.z as i64);
            eat(*m as i64);
        }
    }
    h
}

/// Plans of random worlds (no pieces, no fracture material) hash as they
/// did before (recorded at a628e23c, when every tool's broken volume
/// became chunks: the chunk path is unchanged; recorded again at, when
/// damage became wear and the random worlds lost their damage variants).
#[test]
fn worlds_without_pieces_destroy_as_before() {
    let mut all = 0u64;
    for seed in 1..=6u64 {
        let mut w = random_world(seed, 24);
        let mut rng = Rng(seed * 31 + 5);
        for _ in 0..4 {
            let serial = w.allocate_object_serials(MAX_DEBRIS_OBJECTS);
            let mut cmd = random_command(&w, &mut rng, 3.0).with_serial(serial);
            cmd.tool.broken = super::BrokenAs::Chunks;
            let plan = w.plan_destroy(&cmd).unwrap();
            all = all.rotate_left(7) ^ plan_hash(&plan);
            EditHistory::default().destroy(&mut w, plan).unwrap();
        }
    }
    assert_eq!(all, GOLDEN);
}

const GOLDEN: u64 = 0xe9ed_d93a_c0c5_dc6b;

/// Debris prepared by the job makes the same objects as packing them at
/// apply (structure pages, shape, state).
#[test]
fn prepared_debris_makes_the_same_objects() {
    let (mut a, _, pillar) = wall_on_pillar(false);
    let mut b = a.clone();
    let plan = blast(&mut a, pillar, 1.0);
    assert!(plan.prepared.iter().all(Option::is_some));
    let mut unprepared = blast(&mut b, pillar, 1.0);
    unprepared.prepared.clear();
    EditHistory::default().destroy(&mut a, plan).unwrap();
    EditHistory::default().destroy(&mut b, unprepared).unwrap();
    assert!(a.objects.len() >= 20);
    assert_eq!(a.state_hash(), b.state_hash());
}
