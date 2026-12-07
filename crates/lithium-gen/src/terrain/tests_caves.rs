//! Caves: entrances open on hillsides and show at level 1, and no cave
//! opens beside or under generated water (the water stays at rest).

use glam::{IVec3, Vec2};
use lithium_core::materials::AIR;
use lithium_core::testutil::mat::WATER;

use super::tests::voxels;
use crate::builder::ChunkBuilder;
use crate::pipeline::ColumnScratch;
use crate::preview::{PreviewTile, TILE};

/// Water voxels of the box at `min` (level 0) with air beside them or
/// under them inside the box: water that would drain.
fn leaks(v: &[u8]) -> usize {
    let at = |x: i32, y: i32, z: i32| v[(x + y * 64 + z * 4096) as usize];
    let mut n = 0;
    for z in 0..64 {
        for y in 0..64 {
            for x in 0..64 {
                if at(x, y, z) != WATER {
                    continue;
                }
                for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)] {
                    let (a, b, c) = (x + dx, y + dy, z + dz);
                    if (0..64).contains(&a)
                        && (0..64).contains(&b)
                        && (0..64).contains(&c)
                        && at(a, b, c) == AIR
                    {
                        n += 1;
                    }
                }
            }
        }
    }
    n
}

/// Water near ground that would open to the caves (a coast's, a lake's
/// or a river's steep bank in a cave region, within 2 m on level 2
/// previews within 1.5 km of the origin): no water voxel of the level 0
/// chunks there touches cave air.
#[test]
fn caves_never_open_beside_water() {
    /// Search radius, level 2 columns (2 m).
    const R: usize = 8;
    let g = crate::testutil::world_pipeline(1);
    let f = g.fields();
    let mut s = ColumnScratch::default();
    let mut tile = PreviewTile::default();
    let mut spots: Vec<(Vec2, f32)> = Vec::new();
    'search: for tz in -12..12 {
        for tx in -12..12 {
            g.preview_tile(2, tx, tz, &mut s, &mut tile);
            for z in R..TILE - R {
                for x in R..TILE - R {
                    let w = tile.water[x + z * TILE];
                    if w.is_nan() {
                        continue;
                    }
                    // A dry column within two metres that would open
                    // were it not for the water.
                    let near_open = (z - R..=z + R).any(|nz| {
                        (x - R..=x + R).any(|nx| {
                            let i = nx + nz * TILE;
                            let (cx, cz) = tile.centre(nx, nz);
                            tile.water[i].is_nan()
                                && f.cave_region(cx, cz) > 0.0
                                && super::caves::CaveColumn::of(
                                    f,
                                    cx,
                                    cz,
                                    tile.ground[i],
                                    tile.slope[i],
                                    f.sea_level,
                                )
                                .is_open(&f.cave)
                        })
                    });
                    if near_open {
                        let (cx, cz) = tile.centre(x, z);
                        spots.push((Vec2::new(cx, cz), w));
                        if spots.len() >= 6 {
                            break 'search;
                        }
                        break;
                    }
                }
            }
        }
    }
    assert!(!spots.is_empty(), "water beside opening ground");
    let mut b = ChunkBuilder::new();
    let mut water = 0;
    for (p, level) in spots {
        let c = (p * 16.0 / 64.0).floor().as_ivec2();
        let cy = (level * 16.0 / 64.0).floor() as i32;
        for dz in -1..=1 {
            for dx in -1..=1 {
                for dy in -1..=0 {
                    let min = IVec3::new(c.x + dx, cy + dy, c.y + dz) * 64;
                    let (_, v) = voxels(&g, 0, min, &mut b);
                    water += v.iter().filter(|&&m| m == WATER).count();
                    assert_eq!(leaks(&v), 0, "water drains into a cave in box {min}");
                }
            }
        }
    }
    assert!(water > 10_000, "the boxes hold water: {water}");
}

/// Caves open to the surface (cliffs, and hillsides in entrance
/// regions), and level 1 carves the same entrances so they show past
/// level 0's window.
#[test]
fn entrances_open_and_show_at_level_1() {
    let g = crate::testutil::world_pipeline(1);
    let mut s = ColumnScratch::default();
    let mut tile = PreviewTile::default();
    let mut opening = None;
    'search: for tz in -12..12 {
        for tx in -12..12 {
            g.preview_tile(2, tx, tz, &mut s, &mut tile);
            let Some(open) = tile.layers.get("cave_open") else {
                panic!("the caves stage draws cave_open");
            };
            for z in 0..TILE {
                for x in 0..TILE {
                    if open[x + z * TILE] > 0.5 && tile.water[x + z * TILE].is_nan() {
                        let (wx, wz) = tile.centre(x, z);
                        opening = Some(Vec2::new(wx, wz));
                        break 'search;
                    }
                }
            }
        }
    }
    let p = opening.expect("a cave entrance within 1.5 km of the origin");
    // Air within 2 m under the ground near the opening, at both levels.
    let mut b = ChunkBuilder::new();
    for lod in [0u8, 1] {
        let vs = lithium_core::coords::voxel_size_m(lod);
        let mut air = 0;
        for d in [-1.0f32, 0.0, 1.0] {
            for e in [-1.0f32, 0.0, 1.0] {
                let q = p + Vec2::new(d, e);
                let h = g.height_at(q.x, q.y);
                let v = IVec3::new(
                    (q.x / vs).floor() as i32,
                    ((h - 1.0) / vs).floor() as i32,
                    (q.y / vs).floor() as i32,
                );
                let min = v.div_euclid(IVec3::splat(64)) * 64;
                let (_, vox) = voxels(&g, lod, min, &mut b);
                let l = v - min;
                // The voxels from 2 m under the ground to the ground.
                for k in 0..(2.0 / vs) as i32 {
                    let y = l.y - k + (1.0 / vs) as i32;
                    if (0..64).contains(&y)
                        && vox[(l.x + y * 64 + l.z * 4096) as usize] == AIR
                        && ((min.y + y) as f32 + 0.5) * vs < h
                    {
                        air += 1;
                    }
                }
            }
        }
        assert!(air > 0, "level {lod}: no cave air under the opening at {p}");
    }
}
