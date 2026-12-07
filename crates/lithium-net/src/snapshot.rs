//! A join snapshot (networking.md §8): the world as a save file in
//! memory, written at a checkpoint, and what every peer does at that
//! checkpoint so they stay equal (settle moving water). Runs on the
//! caller's thread.

use lithium_core::{SaveError, SaveMeta, SaveSection, Session, World};
use lithium_entity::EntitySystem;
use lithium_sim::Simulation;

use crate::identity::NetIdentity;

/// Write `world` (with `session`'s simulation records and players) as a
/// save file's bytes, stamped with `identity` and `seed`, its camera at
/// `camera`. Settles moving water first (the save's own rule), so the
/// caller is at a checkpoint whose message tells every client to settle.
pub fn write_snapshot(
    world: &mut World,
    session: &mut Session,
    seed: u64,
    identity: &NetIdentity,
    camera: glam::DVec3,
) -> Result<Vec<u8>, SaveError> {
    let sim = session
        .ticks_as_mut::<Simulation>()
        .map(|s| s.save_data(world));
    let sections: Vec<SaveSection> = session
        .entities_as_mut::<EntitySystem>()
        .map(|e| e.save_section(world))
        .into_iter()
        .collect();
    let meta = SaveMeta {
        seed,
        camera_position: camera,
        yaw: 0.0,
        pitch: 0.0,
    };
    let (bytes, stats) =
        world.save_to_bytes(&meta, &identity.save_identity(), sim.as_ref(), &sections)?;
    log::info!(
        "net: snapshot at step {}: {} chunks, {} objects, {} bytes",
        world.clock.step,
        stats.chunks,
        stats.objects,
        bytes.len()
    );
    Ok(bytes)
}

/// What every peer does at a checkpoint with a join or a save, before it
/// is written: the save's water settle, exactly once
/// (`Simulation::save_data_once`: the saves and snapshots written at this
/// step reuse it), so the joiner, the server and every client go on from
/// the same state.
pub fn settle(world: &mut World, session: &mut Session) {
    if let Some(s) = session.ticks_as_mut::<Simulation>() {
        s.save_data_once(world);
    }
}
