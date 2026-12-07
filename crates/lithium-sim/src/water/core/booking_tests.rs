//! The writes of a tick before the water's are booked before a body reads
//! the world: the rules run first in a simulation tick, after its journal
//! was taken, so a rule that froze a body's water to ice left the body
//! owning voxels that were no longer water, and its refresh, meeting one as
//! a part to split off, split it for ever (the default pack in rain: its
//! partial top layer, written whole on a cold lake, froze).

use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;

use glam::IVec3;
use lithium_core::World;
use lithium_core::journal::ChangeSource;
use lithium_core::materials::AIR;

use super::WaterCore;
use super::tests::{F, T, stone, v, water};

/// Write `m` at level 0 voxel `p` as a rule does (the journal's
/// simulation source), booking the water it takes as a reaction.
fn rule_write(w: &mut World, core: &mut WaterCore, p: IVec3, m: u8) {
    if w.get_voxel(0, p) == water() {
        core.ledger_mut().reactions += F;
    }
    let prev = w.changes.set_source(ChangeSource::Simulation);
    let gb: IVec3 = p >> 3;
    let bi = lithium_core::consts::brick_index_v((gb & 7).as_uvec3());
    let l: IVec3 = p & 7;
    let i = (l.x + 8 * l.y + 64 * l.z) as usize;
    w.edit_brick(0, gb >> 3, bi, |b| b.set_index(i, m))
        .expect("a loaded brick");
    w.changes.set_source(prev);
}

/// Run `scene` on its own thread; past `secs` the test binary aborts, so
/// a refresh that never ends fails the run instead of growing its memory
/// without end.
fn bounded(secs: u64, scene: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        scene();
        let _ = tx.send(());
    });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(()) => {}
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Past the test harness's capture, which an abort loses.
            let _ = writeln!(
                std::io::stderr(),
                "the scene did not finish in {secs} s (refresh did not converge)"
            );
            std::process::abort();
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the scene failed"),
    }
}

#[test]
fn a_rule_freezing_a_lakes_top_in_the_tick_is_booked_before_the_refresh() {
    bounded(120, || {
        let mut t = T::new(
            &[
                (v(-40, -12, -40), v(40, 0, 40), AIR),
                (v(-40, -12, -40), v(40, -4, 40), water()),
            ],
            2,
        );
        t.tick();
        t.tick();
        let at = v(3, -5, 7);
        let id = t.core.body_at(at).expect("the lake").id();
        let volume = t.core.body(id).expect("the lake").volume();
        // One tick: rain on the lake moves its level out of its layer (a
        // refresh), and a rule freezes a voxel of its top layer first.
        t.tick_after(|w, core| {
            assert!(core.add_fill(id, 64 * F), "rain on the lake");
            core.ledger_mut().commands -= 64 * F;
            rule_write(w, core, at, stone());
        });
        let b = t.core.body(id).expect("the lake stays");
        assert!(!b.owns(at), "the frozen voxel left the lake");
        assert_eq!(b.volume(), volume + 63 * F, "the frozen voxel's fill left");
        assert_eq!(t.core.bodies().count(), 1, "nothing split off");
        for _ in 0..4 {
            t.tick();
        }
    });
}

/// What a test compares of a body: level, volume, voxels, hypsometry and
/// outlets.
fn state_of(core: &WaterCore, id: u32) -> (i64, i64, u64, Vec<u64>, usize) {
    let b = core.body(id).expect("the body");
    (
        b.level(),
        b.volume(),
        b.voxels(),
        b.hypsometry().to_vec(),
        b.outlets().len(),
    )
}

#[test]
fn ice_skinning_a_lake_leaves_it_in_place_as_a_refresh_would() {
    // A rule freezing the lake's surface voxels books them without a
    // refresh, and the lake is what a full refresh finds.
    let mut t = T::new(
        &[
            (v(-40, -12, -40), v(40, 0, 40), AIR),
            (v(-40, -12, -40), v(40, -4, 40), water()),
        ],
        2,
    );
    t.tick();
    t.tick();
    let id = t.core.body_at(v(0, -8, 0)).expect("the lake").id();
    let (_, volume, voxels, _, _) = state_of(&t.core, id);
    let mut ice = Vec::new();
    for i in 0..8 {
        for j in 0..8 {
            ice.push(v(-30 + 7 * i, -5, -30 + 7 * j));
        }
    }
    let n = ice.len() as i64;
    t.tick_after(|w, core| {
        for &p in &ice {
            rule_write(w, core, p, stone());
        }
    });
    assert_eq!(t.core.bodies.refreshed, 0, "no refresh for the skin");
    let now = state_of(&t.core, id);
    assert_eq!(now.1, volume - n * F, "the ice's fill left");
    assert_eq!(now.2, voxels - n as u64, "the ice's voxels left");
    assert_eq!(t.core.bodies().count(), 1, "nothing split off");
    assert!(ice.iter().all(|p| !t.core.body(id).expect("lake").owns(*p)));
    // A full refresh (as before a save) finds the same lake.
    t.core.bodies.refresh_patched();
    t.tick();
    assert!(t.core.bodies.refreshed > 0, "the full refresh ran");
    assert_eq!(state_of(&t.core, id), now, "as a full refresh finds it");
    // Rain then moves its level as before.
    t.tick_after(|_, core| {
        assert!(core.add_fill(id, 3 * F), "rain on the lake");
        core.ledger_mut().commands -= 3 * F;
    });
    t.tick();
    assert_eq!(state_of(&t.core, id).1, volume - (n - 3) * F);
}

#[test]
fn ice_that_cuts_water_loose_still_refreshes_the_lake() {
    // A frozen voxel whose neighbour has no water under it (a shelf one
    // voxel deep) books as before, and the cut water splits off.
    let mut t = T::new(
        &[
            (v(-40, -12, -40), v(40, 0, 40), AIR),
            (v(-40, -12, -40), v(40, -4, 40), water()),
            // A shelf: stone under the top layer from x 31, stone beside
            // one water voxel on it at (31, -5, 0).
            (v(31, -12, -40), v(40, -5, 40), stone()),
            (v(31, -5, -40), v(40, -4, 40), stone()),
            (v(31, -5, 0), v(32, -4, 1), water()),
        ],
        2,
    );
    t.tick();
    t.tick();
    let id = t.core.body_at(v(0, -8, 0)).expect("the lake").id();
    assert!(t.core.body(id).expect("lake").owns(v(31, -5, 0)));
    let mass = t.voxels();
    // The shelf's water reaches the lake only through (30, -5, 0).
    t.tick_after(|w, core| {
        rule_write(w, core, v(30, -5, 0), stone());
    });
    assert!(t.core.bodies.refreshed > 0, "the lake was refreshed");
    assert!(!t.core.body(id).expect("lake").owns(v(31, -5, 0)));
    assert_eq!(t.voxels(), mass - 1);
}

#[test]
fn a_lake_at_a_layers_boundary_evaporates_without_a_refresh() {
    // A generated lake (a large body) stands at a layer's boundary;
    // evaporation takes its full top layer to partial with the same voxels
    // wet, a relevel; rain filling it back to the boundary is a refresh, as
    // before.
    let mut t = T::new(
        &[
            (v(-64, -12, -64), v(64, 0, 64), AIR),
            (v(-64, -12, -64), v(64, -4, 64), water()),
        ],
        2,
    );
    t.tick();
    t.tick();
    let id = t.core.body_at(v(0, -8, 0)).expect("the lake").id();
    let (level, volume, voxels, _, _) = state_of(&t.core, id);
    assert_eq!(level.rem_euclid(F), 0, "the lake stands at a boundary");
    let before = t.core.bodies.refreshed;
    t.tick_after(|_, core| {
        assert!(core.add_fill(id, -3 * F), "evaporation from the lake");
        core.ledger_mut().commands += 3 * F;
    });
    t.tick();
    assert_eq!(t.core.bodies.refreshed, before, "no refresh to drain");
    let now = state_of(&t.core, id);
    assert!(now.0 < level, "the level fell into the top layer");
    assert_eq!((now.1, now.2), (volume - 3 * F, voxels), "the same voxels");
    t.core.bodies.refresh_patched();
    t.tick();
    assert!(
        t.core.bodies.refreshed > before,
        "the save's full refresh ran"
    );
    assert_eq!(state_of(&t.core, id), now, "as a full refresh finds it");
    t.tick_after(|_, core| {
        assert!(core.add_fill(id, 3 * F), "rain on the lake");
        core.ledger_mut().commands -= 3 * F;
    });
    t.tick();
    assert_eq!(state_of(&t.core, id).0, level, "back at the boundary");
}
