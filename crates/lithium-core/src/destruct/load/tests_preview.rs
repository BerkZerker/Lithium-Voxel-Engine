//! The placement preview warns when a placement would fall under the
//! limits, and its forecast is what the placement then drops.

use glam::IVec3;

use super::tests::{command, world};
use crate::EditHistory;

#[test]
fn the_preview_forecasts_what_falls() {
    for (bricks, falls) in [(3, 0), (5, 2), (7, 4)] {
        let mut w = world();
        let mut h = EditHistory::default();
        let pillar = command(&mut w, "wall", IVec3::ZERO, [1, 1, 0]);
        assert_eq!(w.place_preview(&pillar, &[]).unwrap().falls, Some(0));
        h.place(&mut w, &pillar, &[]).unwrap();
        // Stone holds two bricks out past the one on the pillar.
        let beam = command(&mut w, "wall", IVec3::new(0, 5, 0), [bricks, 1, 0]);
        let preview = w.place_preview(&beam, &[]).unwrap();
        assert_eq!(preview.falls, Some(falls), "{bricks} bricks");
        // The dry run wrote nothing.
        assert!(w.objects.is_empty());
        assert_eq!(w.get_voxel(0, IVec3::new(4, 7, 1)), 0);
        h.place(&mut w, &beam, &[]).unwrap();
        assert_eq!(w.objects.len() as u32, falls, "{bricks} bricks placed");
    }
}

#[test]
fn a_floating_placement_falls_whole() {
    // Nothing under it: every piece of a floor in the air falls.
    let mut w = world();
    let floor = command(&mut w, "floor", IVec3::new(0, 40, 0), [8, 3, 0]);
    let preview = w.place_preview(&floor, &[]).unwrap();
    assert_eq!(preview.falls, Some(preview.pieces));
    // On the ground it stands.
    let floor = command(&mut w, "floor", IVec3::new(0, 0, 0), [8, 3, 0]);
    assert_eq!(w.place_preview(&floor, &[]).unwrap().falls, Some(0));
}
