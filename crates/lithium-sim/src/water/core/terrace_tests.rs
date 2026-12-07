//! Terraced pools feeding each other: four stepped pools, each full to
//! its downhill lip, over a lake; a pour into the top pool overflows down
//! the chain. The cascade must come to rest in bounded time with exact
//! mass.

use super::tests::{T, v, water};
use lithium_core::materials::AIR;

/// A trench 32 voxels wide cut into the ground: steps 40 voxels long, 8
/// lower each from 8 under the ground, each with a pool 4 deep behind a
/// 2-voxel lip, over a lake at the foot.
fn terraces() -> T {
    let mut boxes = Vec::new();
    for k in 0..4 {
        let (x0, g) = (-110 + 40 * k, -8 - 8 * k);
        boxes.push((v(x0, g, -16), v(126, 0, 16), AIR));
        boxes.push((v(x0 + 2, g - 4, -16), v(x0 + 38, g, 16), AIR));
        boxes.push((v(x0 + 2, g - 4, -16), v(x0 + 38, g, 16), water()));
    }
    boxes.push((v(50, -60, -16), v(126, 0, 16), AIR));
    boxes.push((v(50, -60, -16), v(126, -50, 16), water()));
    T::new(&boxes, 2)
}

/// Ticks from the pour until the core is at rest and stays so for a
/// second (`None`: not in `max`).
pub(crate) fn ticks_to_rest(t: &mut T, max: u32) -> Option<u32> {
    let mut since = None;
    for i in 0..max {
        t.tick();
        match (t.core.is_at_rest(), since) {
            (true, None) => since = Some(i),
            (true, Some(s)) if i - s >= 20 => return Some(s),
            (false, _) => since = None,
            _ => {}
        }
    }
    None
}

#[test]
fn a_cascade_of_terraced_pools_comes_to_rest() {
    let mut t = terraces();
    for _ in 0..4 {
        t.tick();
    }
    // A pour of 2,048 voxels into the top pool: nearly two of its layers,
    // which overflow down the chain.
    t.edit(v(-100, 4, -8), v(-84, 12, 8), water());
    let rest = ticks_to_rest(&mut t, 4000);
    eprintln!(
        "terraces: rest after {rest:?} ticks; bodies {}, column fill {}",
        t.core.bodies().count(),
        t.core.column_fill()
    );
    let rest = rest.expect("the cascade comes to rest");
    // 3,328 ticks (166 s) before the last film over a lip stayed: every
    // pool drained over its lip for ever slower; 440 after.
    assert!(rest < 600, "at rest within 30 s ({rest} ticks)");
}
