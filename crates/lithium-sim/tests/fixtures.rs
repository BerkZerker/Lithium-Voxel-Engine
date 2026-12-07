//! Fixtures (torches) pop off when a rule takes their support: a torch on
//! a plank block that burns out is removed with it, a torch on stone
//! beside it stays, and the result is the same on every thread count.

mod common;

use glam::{IVec3, UVec3};
use lithium_core::materials::*;
use lithium_core::testutil::mat::*;
use lithium_core::torch::{TorchPart, TorchSettings, torch_boxes};
use lithium_core::{CommandKind, Edit, FixedEdit, World};
use lithium_sim::SimConfig;

use common::*;

/// Top of the stone ground.
const GROUND: i32 = 31;
/// The plank block under the first torch (`lo..hi`).
const BLOCK: (IVec3, IVec3) = (IVec3::new(0, 32, 0), IVec3::new(8, 40, 8));
/// The torch on the stone, beside the block.
const STONE_TORCH: IVec3 = IVec3::new(40, GROUND, 4);

fn torch(w: &mut World, hit: IVec3) {
    for b in torch_boxes(&TorchSettings::default(), hit, IVec3::Y).unwrap() {
        let m = match b.part {
            TorchPart::Stick => TORCH_WOOD,
            TorchPart::Flame => TORCH_FLAME,
            TorchPart::Core => TORCH_FLAME_CORE,
        };
        for z in b.min.z..b.max.z {
            for y in b.min.y..b.max.y {
                for x in b.min.x..b.max.x {
                    w.set_voxel(0, IVec3::new(x, y, z), m).unwrap();
                }
            }
        }
    }
}

fn torch_voxels(w: &World, near: IVec3) -> usize {
    let (lo, hi) = (near - IVec3::new(8, 2, 8), near + IVec3::new(8, 30, 8));
    count(w, lo, hi, TORCH_WOOD)
        + count(w, lo, hi, TORCH_FLAME)
        + count(w, lo, hi, TORCH_FLAME_CORE)
}

fn burn(threads: usize) -> (World, Vec<u64>) {
    let mut w = empty_world(UVec3::new(4, 3, 4));
    paint(&mut w, |v| if v.y <= GROUND { STONE } else { AIR });
    for z in BLOCK.0.z..BLOCK.1.z {
        for y in BLOCK.0.y..BLOCK.1.y {
            for x in BLOCK.0.x..BLOCK.1.x {
                w.set_voxel(0, IVec3::new(x, y, z), PLANK).unwrap();
            }
        }
    }
    torch(&mut w, IVec3::new(3, BLOCK.1.y - 1, 3));
    torch(&mut w, STONE_TORCH);
    let mut s = sim(&mut w, SimConfig::default(), threads);
    let e = Edit::Box {
        min: BLOCK.0.as_dvec3() / 16.0,
        max: BLOCK.1.as_dvec3() / 16.0,
        material: EMBER,
    };
    w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
        .unwrap();
    assert!(torch_voxels(&w, IVec3::new(3, BLOCK.1.y, 3)) > 40);
    let hashes = run(&mut w, &mut s, 90);
    (w, hashes)
}

#[test]
fn a_torch_pops_when_the_block_under_it_burns_out() {
    let (w, _) = burn(1);
    assert_eq!(count(&w, BLOCK.0, BLOCK.1, EMBER), 0, "the block burnt out");
    assert_eq!(torch_voxels(&w, IVec3::new(3, BLOCK.1.y, 3)), 0);
    assert!(
        torch_voxels(&w, STONE_TORCH) > 40,
        "the stone holds its torch"
    );
}

#[test]
fn the_pop_is_the_same_on_every_thread_count() {
    let (a, ha) = burn(1);
    let (b, hb) = burn(4);
    assert_eq!(ha, hb);
    assert_eq!(a.state_hash(), b.state_hash());
}
