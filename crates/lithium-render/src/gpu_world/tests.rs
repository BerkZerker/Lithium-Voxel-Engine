//! Uniform layouts and the solid top row scan.

use glam::IVec3;

use super::*;

#[test]
fn uniform_layouts() {
    assert_eq!(std::mem::offset_of!(LevelInfo, base_rel_m), 32);
    assert_eq!(std::mem::offset_of!(LevelInfo, origin_mod), 64);
    assert_eq!(std::mem::offset_of!(WorldUniform, level_count), 640);
    assert_eq!(std::mem::offset_of!(WorldUniform, object_count), 652);
    assert_eq!(std::mem::offset_of!(WorldUniform, object_grid), 832);
    assert_eq!(std::mem::offset_of!(WorldUniform, mover_grid), 880);
    assert_eq!(std::mem::offset_of!(WorldUniform, rq_offset), 928);
    assert_eq!(std::mem::offset_of!(GpuObject, aabb_min), 192);
    assert_eq!(std::mem::offset_of!(GpuObject, voxel_origin), 256);
}

#[test]
fn solid_top_row_scans_the_window_toroidally() {
    let mut l = Level::new(0, glam::UVec3::new(4, 6, 4), 60.0, IVec3::new(0, 7, 0));
    // Window rows y = 4..10; unloaded counts as solid.
    assert_eq!(solid_top_row(&l), Some(10));
    l.table.fill(ChunkRef::EMPTY);
    assert_eq!(solid_top_row(&l), None);
    let c = IVec3::new(1, 6, 2);
    let slot = l.slot_of(c);
    l.table[slot] = ChunkRef::uniform(3);
    assert_eq!(solid_top_row(&l), Some(7));
    let slot = l.slot_of(IVec3::new(3, 8, 0));
    l.table[slot] = ChunkRef::UNLOADED;
    assert_eq!(solid_top_row(&l), Some(9));
}
