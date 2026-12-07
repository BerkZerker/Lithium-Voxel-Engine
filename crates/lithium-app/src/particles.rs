//! The particle system in the app (`docs/systems/destruction.md`, "Falling
//! remnants"): `--particles`, and each frame the glue between the world,
//! `lithium_sim::particles` and the renderer's particle pass (the water's
//! spray is the GPU's; `--water-spray`). Landed remnants that stamp a voxel
//! become one `CommandKind::Deposit` per frame, issued through the command
//! path (so recordings replay them).

use anyhow::Result;
use clap::Args;
use lithium_core::CommandKind;
use lithium_sim::particles::Particles;

// The spray pass draws every voxel particle (its share of the points).
const _: () = assert!(
    lithium_render::passes::spray::PARTICLE_POINTS
        == lithium_sim::particles::MAX_PARTICLES as usize
);

/// Particle flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Args)]
pub struct ParticleArgs {
    /// Particles: on (falling remnants, leaves, dust) or off
    /// (none are made and remnants vanish where they broke off; the frame
    /// equals one without particles).
    #[arg(long, default_value = "on", value_parser = crate::wind::parse_on_off, action = clap::ArgAction::Set)]
    pub particles: bool,
}

/// The scene's particles (`None` with `--particles off`).
#[derive(Debug, Default)]
pub(crate) struct SceneParticles {
    pub store: Option<Particles>,
    /// A client of a server: landed remnants are not issued (the
    /// server's own landings are, readiness §11.4).
    pub remote: bool,
}

impl SceneParticles {
    /// The pack's particles for `world`, attached to its observer, or
    /// none when `on` is false.
    pub(crate) fn new(
        on: bool,
        pack: &lithium_content::ContentPack,
        world: &mut lithium_core::World,
    ) -> Result<Self> {
        let store = if on {
            let p = Particles::new(pack.particles.clone(), &world.materials)?;
            p.attach(world);
            Some(p)
        } else {
            None
        };
        Ok(Self {
            store,
            remote: false,
        })
    }
}

/// One frame of particles: take what `world` recorded, fly everything
/// `dt` seconds around `camera` (metres), write the points into `out` and
/// issue the landed remnants' deposit.
pub(crate) fn present(
    sp: &mut SceneParticles,
    world: &mut lithium_core::World,
    camera: glam::DVec3,
    dt: f32,
    time_s: f64,
    out: &mut Vec<lithium_core::particle::ParticlePoint>,
) {
    let Some(p) = sp.store.as_mut() else {
        out.clear();
        return;
    };
    p.take_sources(world);
    p.step(world, camera, time_s, dt);
    p.points(out);
    if let Some(d) = p.take_deposit()
        && !sp.remote
        && let Err(e) = world.issue(CommandKind::Deposit(d))
    {
        log::debug!("particles: deposit refused: {e}");
    }
}
