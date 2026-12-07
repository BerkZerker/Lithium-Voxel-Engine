//! Tests of the sway state's bookkeeping.

use super::rest::SWAY_FROZEN;
use super::*;
use lithium_core::refs::BrickRef;

/// Material 1 is a tree's: a brick of it is of a sway class.
fn masks() -> SwayMasks {
    let mut palette = vec![GpuMaterial::zeroed(); 2];
    palette[1].flags = FLAG_TREE;
    let mut m = SwayMasks::new(16, 1 << 20, 16);
    m.set_palette(&palette);
    m
}

fn tree_brick() -> Brick {
    let mut b = Brick::default();
    b.set(1, 2, 3, 1);
    b
}

#[test]
fn an_uploaded_sway_brick_drops_the_rest_copy_of_the_slot_before() {
    let mut m = masks();
    let (b, mats) = (tree_brick(), BrickMaterials::UNKNOWN);
    m.bricks(5, &[b], &[mats], &[]);
    assert_eq!(m.rest.get(5), SWAY_FROZEN, "frozen until placed");
    // Placed in level 0 or 1: a rest copy is taken (and packed).
    assert!(m.rest.take(5));
    assert!(m.rest.get(5) < SWAY_FROZEN);
    // The slot comes back with another brick (a coarse tree's): the old
    // copy must not be its rest content.
    m.bricks(5, &[b], &[mats], &[]);
    assert_eq!(m.rest.get(5), SWAY_FROZEN);
}

#[test]
fn a_reused_slot_loses_the_owner_that_no_longer_holds_it() {
    let mut m = masks();
    let (b, mats) = (tree_brick(), BrickMaterials::UNKNOWN);
    m.bricks(7, &[b], &[mats], &[]);
    let mut chunk = ChunkData::default();
    chunk.set_brick(3, BrickRef::pool(7));
    m.chunks(0, &[chunk]);
    assert_eq!(m.brick_owner[7], 3);
    // Still held: the owner stays.
    m.bricks(7, &[b], &[mats], &[chunk]);
    assert_eq!(m.brick_owner[7], 3);
    // Chunk 0 now holds another brick there: slot 7 has no owner until
    // its own chunk is uploaded.
    let mut other = ChunkData::default();
    other.set_brick(3, BrickRef::pool(8));
    m.bricks(7, &[b], &[mats], &[other]);
    assert_eq!(m.brick_owner[7], SWAY_NONE);
}
