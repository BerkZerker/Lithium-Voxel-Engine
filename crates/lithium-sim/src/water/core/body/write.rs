//! A body's level into the world's voxels: the region voxels whose layer
//! the level crossed, written through the water's change source (the
//! journal shows them to rules but not to the water again); a level redraw
//! through [`ChangeSource::WaterLevel`], which disturbs no voxel.

use std::collections::BTreeMap;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::ChangeSource;
use lithium_core::materials::AIR;

use super::flood::{BKey, Cells, unbkey};

/// Per brick: voxels to fill with water and voxels to clear to air.
pub(crate) type Writes = BTreeMap<BKey, ([u64; 8], [u64; 8])>;

/// Apply `writes` in key order. Only air becomes water and only water
/// becomes air (a solid placed since is left alone); `owned` follows what
/// was written. The bricks written go to `changed`. Returns the voxels
/// filled and cleared.
pub(crate) fn apply(
    world: &mut World,
    water: u8,
    writes: &Writes,
    owned: &mut Cells,
    changed: &mut Vec<IVec3>,
) -> (u64, u64) {
    write_as(world, water, writes, owned, changed, ChangeSource::Water)
}

/// [`apply`] for a body's level redraw: its region's voxels to the level
/// its volume stands at. Rules see the bricks written but no voxel
/// disturbed.
pub(crate) fn redraw(
    world: &mut World,
    water: u8,
    writes: &Writes,
    owned: &mut Cells,
    changed: &mut Vec<IVec3>,
) -> (u64, u64) {
    write_as(
        world,
        water,
        writes,
        owned,
        changed,
        ChangeSource::WaterLevel,
    )
}

fn write_as(
    world: &mut World,
    water: u8,
    writes: &Writes,
    owned: &mut Cells,
    changed: &mut Vec<IVec3>,
    source: ChangeSource,
) -> (u64, u64) {
    let prev = world.changes.set_source(source);
    let (mut placed, mut cleared) = (0u64, 0u64);
    for (k, (fill, clear)) in writes {
        if *fill == [0; 8] && *clear == [0; 8] {
            continue;
        }
        let gb = unbkey(*k);
        let bi = lithium_core::consts::brick_index_v((gb & 7).as_uvec3());
        let mut done = ([0u64; 8], [0u64; 8]);
        let r = world.edit_brick(0, gb >> 3, bi, |b| {
            for z in 0..8 {
                let mut bits = fill[z];
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if b.voxels[z * 64 + i] == AIR {
                        b.set_index(z * 64 + i, water);
                        done.0[z] |= 1 << i;
                    }
                }
                let mut bits = clear[z];
                while bits != 0 {
                    let i = bits.trailing_zeros() as usize;
                    bits &= bits - 1;
                    if b.voxels[z * 64 + i] == water {
                        b.set_index(z * 64 + i, AIR);
                        done.1[z] |= 1 << i;
                    }
                }
            }
        });
        if !matches!(r, Ok(true)) {
            continue;
        }
        changed.push(gb);
        let slot = owned.entry(*k).or_insert([0; 8]);
        for (z, w) in slot.iter_mut().enumerate() {
            *w = (*w | done.0[z]) & !done.1[z];
            placed += done.0[z].count_ones() as u64;
            cleared += done.1[z].count_ones() as u64;
        }
        if *slot == [0; 8] {
            owned.remove(k);
        }
    }
    world.changes.set_source(prev);
    (placed, cleared)
}
