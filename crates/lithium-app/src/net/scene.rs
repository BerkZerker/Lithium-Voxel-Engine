//! The scene as a server's [`NetHost`] and a client's [`NetPeer`]
//! (networking.md §3): its world and session, its identity, where joiners
//! appear, saves at checkpoints, and a join snapshot loaded like F9.

use std::time::Duration;

use glam::{DVec3, Vec2};
use lithium_core::{Session, World};
use lithium_gen::GENERATOR_VERSION;
use lithium_net::{NetHost, NetIdentity, NetPeer, NetWorld};

use crate::scene::Scene;

impl Scene {
    /// This game's identity for a world of `seed`.
    pub(crate) fn net_identity(&self, seed: u64) -> NetIdentity {
        let hash = if seed == self.seed {
            self.generator.stable_hash()
        } else {
            self.generator.with_seed(seed).stable_hash()
        };
        NetIdentity::of(
            &self.world,
            &self.session,
            GENERATOR_VERSION,
            hash,
            &self.pack.id.name,
            &self.pack.id.version,
        )
    }
}

impl NetWorld for Scene {
    fn parts(&mut self) -> (&mut World, &mut Session) {
        (&mut self.world, &mut self.session)
    }
}

impl NetHost for Scene {
    fn identity(&self) -> NetIdentity {
        self.net_identity(self.seed)
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn spawn_point(&mut self) -> DVec3 {
        // On the ground two metres beside the host's camera.
        let p = self.camera.position + DVec3::new(2.0, 0.0, 0.0);
        self.generator
            .safe_landing(
                Vec2::new(p.x as f32, p.z as f32),
                crate::scene::spawn_ceiling(&self.settings.sky),
            )
            .map_or(p, |v| v.as_dvec3())
    }

    fn save_due(&self, _step: u64) -> bool {
        self.net_save.is_some()
    }

    fn at_checkpoint(&mut self, _step: u64) -> bool {
        let Some(path) = self.net_save.take() else {
            return false;
        };
        match self.save_to(&path) {
            Ok(s) => {
                log::info!("net: saved {} chunks to {}", s.chunks, path.display());
                true
            }
            Err(e) => {
                log::error!("net: saving {}: {e:#}", path.display());
                false
            }
        }
    }
}

impl NetPeer for Scene {
    fn identity_for(&mut self, seed: u64) -> Result<NetIdentity, String> {
        Ok(self.net_identity(seed))
    }

    fn load_snapshot(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.load_bytes(bytes, "the server's world")
            .map_err(|e| format!("{e:#}"))?;
        lithium_net::into_replay(&mut self.session);
        // Level 0 in around the joined player before the stream's first
        // commands (a loading screen, like F9's first frames).
        self.stream_in(Duration::from_secs(20));
        Ok(())
    }
}
