//! Gap (decided): what a material rewrite does to the structure byte,
//! whoever writes it.

use glam::{IVec3, UVec3};

use super::*;
use crate::PackedChunk;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::{ASH, DIRT, EMBER, MORTAR, PLANK, STONE};

/// One level of 4³ chunks: stone below y = 0, air above.
fn world() -> World {
    let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::splat(4),
        max_trace_distance: f32::INFINITY,
    }]));
    let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
    for c in coords {
        let p = if c.y < 0 {
            PackedChunk::uniform(STONE)
        } else {
            PackedChunk::empty()
        };
        w.insert_packed(0, c, &p).unwrap();
    }
    w
}

fn byte(grain: u8, colour: u8, built: bool) -> StructureByte {
    StructureByte::new(grain, colour, built).unwrap()
}

#[test]
fn another_material_keeps_only_built_and_pieces_become_residue() {
    let mut w = world();
    let v = IVec3::new(3, 2, 3);
    w.set_voxel(0, v, PLANK).unwrap();
    w.set_structure(v, byte(3, 5, true)).unwrap();
    // A neighbour in the same storage brick is untouched.
    let n = v + IVec3::X;
    w.set_voxel(0, n, PLANK).unwrap();
    w.set_structure(n, byte(3, 6, true)).unwrap();
    w.set_voxel(0, v, EMBER).unwrap();
    assert_eq!(
        w.structure(v),
        StructureByte::RESIDUE_BYTE,
        "a burning plank"
    );
    w.set_voxel(0, v, ASH).unwrap();
    assert_eq!(w.structure(v), StructureByte::RESIDUE_BYTE, "stays residue");
    assert_eq!(w.structure(n), byte(3, 6, true));
    // Air clears everything.
    w.set_voxel(0, v, 0).unwrap();
    assert_eq!(w.structure(v), StructureByte::NONE);
    // Natural voxels with grain (grown wood) become natural.
    let s = IVec3::new(9, -3, 9);
    w.set_structure(s, byte(2, 0, false)).unwrap();
    w.set_voxel(0, s, DIRT).unwrap();
    assert_eq!(w.structure(s), StructureByte::NONE);
    assert!(
        w.structure_layer.page(s >> 3i32).is_none(),
        "the page is freed"
    );
}

#[test]
fn a_mortar_joint_rewritten_keeps_built() {
    // Mortar is colour 0 but built: another material keeps the bit.
    let mut w = world();
    let v = IVec3::new(5, 1, 5);
    w.set_voxel(0, v, MORTAR).unwrap();
    w.set_structure(v, byte(0, 0, true)).unwrap();
    w.set_voxel(0, v, DIRT).unwrap();
    assert_eq!(w.structure(v), byte(0, 0, true));
}

#[test]
fn grain_of_picks_the_nearest_axis() {
    use glam::IVec3;
    assert_eq!(StructureByte::grain_of(IVec3::ZERO), 0);
    assert_eq!(StructureByte::grain_of(IVec3::new(0, 8, 0)), 2);
    assert_eq!(StructureByte::grain_of(IVec3::new(0, -3, 1)), 2);
    assert_eq!(StructureByte::grain_of(IVec3::new(-8, 0, 1)), 1);
    assert_eq!(StructureByte::grain_of(IVec3::new(5, 5, 0)), 4);
    assert_eq!(StructureByte::grain_of(IVec3::new(4, -4, 4)), 12);
    for g in 1..=StructureByte::GRAIN_AXES {
        let a = StructureByte(g).grain_axis().expect("an axis");
        assert_eq!(StructureByte::grain_of(a * 3), g);
    }
}

/// Skipping rows of 8 voxels that did not change and hold no byte on air
/// gives the voxel-by-voxel rule's bytes, also for pages with bytes on
/// air and rewrites to air.
#[test]
fn a_rewrite_skipping_unchanged_rows_matches_the_voxel_rule() {
    let pick = [0, ASH, DIRT, EMBER, MORTAR, PLANK, STONE];
    let mut rng = crate::testutil::Rng(7);
    let any = |rng: &mut crate::testutil::Rng, n: u64| (rng.next_u64() % n) as usize;
    let key = IVec3::new(1, 2, 3);
    for round in 0..300 {
        let mut old = Brick::EMPTY;
        let mut bytes = [0u8; BRICK_VOXELS];
        for (i, b) in bytes.iter_mut().enumerate() {
            old.set_index(i, pick[any(&mut rng, pick.len() as u64)]);
            if any(&mut rng, 3) != 0 {
                *b = rng.next_u64() as u8;
            }
        }
        let mut new = old;
        // Some rows change, most keep their voxels.
        for row in 0..BRICK_VOXELS / 8 {
            if any(&mut rng, 4) == 0 {
                for i in row * 8..row * 8 + 8 {
                    if any(&mut rng, 2) == 0 {
                        new.set_index(i, pick[any(&mut rng, pick.len() as u64)]);
                    }
                }
            }
        }
        if round == 0 {
            new = Brick::EMPTY;
        }
        let mut layer = StructureLayer::default();
        *layer.layer.page_mut(key) = bytes;
        layer.follow_rewrite(key, &old, &new);
        let mut want = bytes;
        for ((b, &m), &was) in want.iter_mut().zip(&new.voxels).zip(&old.voxels) {
            if m == 0 {
                *b = 0;
            } else if m != was {
                let byte = StructureByte(*b);
                *b = if byte.colour() != 0 || byte.is_residue() {
                    StructureByte::RESIDUE_BYTE.0
                } else {
                    *b & StructureByte::BUILT
                };
            }
        }
        let got = layer.page(key).copied().unwrap_or([0; BRICK_VOXELS]);
        assert_eq!(got, want, "round {round}");
    }
}
