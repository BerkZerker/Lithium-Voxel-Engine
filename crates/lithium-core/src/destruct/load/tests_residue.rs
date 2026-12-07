//! Residue of a piece (a burnt plank's embers and charcoal) grounds
//! nothing in the load check, while a brush's solid still does.

use glam::IVec3;

use super::tests::world;
use crate::World;
use crate::attr::StructureByte;
use crate::testutil::mat::{CHARCOAL, PLANK, STONE};

/// Voxels `lo..hi` of `material` with structure byte `byte`.
fn fill(w: &mut World, material: u8, lo: IVec3, hi: IVec3, byte: StructureByte) {
    for z in lo.z..hi.z {
        for y in lo.y..hi.y {
            for x in lo.x..hi.x {
                let v = IVec3::new(x, y, z);
                w.set_voxel(0, v, material).expect("loaded");
                w.set_structure(v, byte).expect("solid");
            }
        }
    }
}

fn piece(colour: u8) -> StructureByte {
    StructureByte::new(0, colour, true).expect("valid")
}

/// Two posts of `post` material and byte at x 0..2 and 10..12 (8 high on
/// the ground at y = 0) and a stone beam of three pieces across their
/// tops; returns how many beam pieces the check drops.
fn beam_on_posts(post: u8, byte: StructureByte) -> u32 {
    let mut w = world();
    for x in [0, 10] {
        fill(
            &mut w,
            post,
            IVec3::new(x, 0, 0),
            IVec3::new(x + 2, 8, 2),
            byte,
        );
    }
    for (i, c) in [2u8, 3, 4].into_iter().enumerate() {
        let x = 4 * i as i32;
        fill(
            &mut w,
            STONE,
            IVec3::new(x, 8, 0),
            IVec3::new(x + 4, 10, 2),
            piece(c),
        );
    }
    let check = w
        .load_check_for([IVec3::ZERO, IVec3::new(1, 1, 0)])
        .expect("pieces");
    w.plan_load(&check).dropped
}

#[test]
fn a_beam_on_plank_posts_stands() {
    assert_eq!(beam_on_posts(PLANK, piece(1)), 0);
}

#[test]
fn a_beam_on_charcoal_residue_falls() {
    assert_eq!(beam_on_posts(CHARCOAL, StructureByte::RESIDUE_BYTE), 3);
}

#[test]
fn a_beam_on_a_brushs_charcoal_stands() {
    let brush = StructureByte(StructureByte::BUILT);
    assert_eq!(beam_on_posts(CHARCOAL, brush), 0, "a brush's solid grounds");
}

#[test]
fn a_burnt_piece_voxel_becomes_residue() {
    let mut w = world();
    let v = IVec3::new(3, 2, 3);
    fill(
        &mut w,
        PLANK,
        v,
        v + 1,
        StructureByte::new(2, 1, true).expect("valid"),
    );
    assert!(
        w.write_removes_support(v, CHARCOAL),
        "a piece turns residue"
    );
    w.set_voxel(0, v, CHARCOAL).expect("loaded");
    assert_eq!(w.structure(v), StructureByte::RESIDUE_BYTE);
    assert!(StructureByte::RESIDUE_BYTE.grain_axis().is_none());
    // Residue stays residue; a brush's solid keeps only its built bit.
    w.set_voxel(0, v, STONE).expect("loaded");
    assert_eq!(w.structure(v), StructureByte::RESIDUE_BYTE);
    let u = v + IVec3::X;
    fill(&mut w, PLANK, u, u + 1, StructureByte(StructureByte::BUILT));
    assert!(!w.write_removes_support(u, CHARCOAL));
    w.set_voxel(0, u, CHARCOAL).expect("loaded");
    assert_eq!(w.structure(u), StructureByte(StructureByte::BUILT));
}
