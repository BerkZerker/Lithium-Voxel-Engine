//! The save metadata and identity the tests that save and load share.

use glam::DVec3;
use lithium_core::{SaveIdentity, SaveMeta};

/// The save metadata of the tests.
pub fn meta() -> SaveMeta {
    SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

/// The save identity of the tests.
pub fn identity() -> SaveIdentity {
    SaveIdentity {
        generator_version: 2,
        terrain_hash: 0xABCD,
        pack_name: "default".into(),
        pack_version: "1".into(),
        ..Default::default()
    }
}
