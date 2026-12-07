//! The liquid's flow where objects sample it (objects-physics.md "Flow"):
//! [`crate::object::buoyancy::WaterForces`] drags a submerged object
//! relative to the local flow, which it asks the world's [`FlowSampler`]
//! ([`World::flow`]). Core cannot see the water simulation, so the
//! simulation crate installs its own sampler (the velocity of its moving
//! water); the default, [`SurfaceFlow`], reads the river flow the
//! simulation writes into [`crate::water::WaterLevels`] (rivers drift
//! what floats on them even where no water moves as particles). A game
//! replaces it for currents of its own (a whirlpool, a conveyor of
//! water).
//!
//! Objects are state-synchronised: a sampler returns floats and needs
//! only agree on one build, but it must read only the world and its own
//! tick-derived state, never wall clock.

use glam::{DVec3, IVec3, Vec2, Vec3};

use crate::consts::VOXELS_PER_METER;
use crate::world::World;

/// The velocity of the liquid at a point (see the module docs).
pub trait FlowSampler: Send + Sync + std::fmt::Debug {
    /// Short name (overlay, logs).
    fn name(&self) -> &str;
    /// The liquid's velocity at `p` (world metres), m/s; `None` where it
    /// is still or unknown.
    fn velocity(&self, world: &World, p: DVec3) -> Option<Vec3>;

    /// The liquid (material id) moving through level 0 voxel `v` that the
    /// world's voxels do not hold: a simulation that keeps its moving
    /// water out of the world (Lithium's fast water) answers here, so
    /// buoyancy and swimming still find it. The default knows none.
    fn moving_liquid(&self, world: &World, v: IVec3) -> Option<u8> {
        let _ = (world, v);
        None
    }

    /// Whether [`FlowSampler::moving_liquid`] may name a liquid for any
    /// level 0 voxel of the box `lo..=hi`: `false` lets buoyancy pass
    /// over a dry object without sampling it voxel by voxel (thousands of
    /// flying debris pieces). The default is `true`, so a sampler that
    /// answers `moving_liquid` stays correct without overriding this.
    fn may_hold_moving_liquid(&self, world: &World, lo: IVec3, hi: IVec3) -> bool {
        let _ = (world, lo, hi);
        true
    }
}

/// The flowing material at level 0 voxel `v`: the world's, else, where
/// the world holds air, the moving liquid its [`FlowSampler`] knows there
/// ([`FlowSampler::moving_liquid`]).
pub fn liquid_at(world: &World, v: IVec3) -> Option<u8> {
    match world.get_voxel(0, v) {
        0 => world.flow.moving_liquid(world, v),
        m if world.materials.flows(m) => Some(m),
        _ => None,
    }
}

/// River flow speed unit of the flow code, m/s (`speed` byte; cm/s / 2).
pub const FLOW_SPEED_UNIT_M_S: f32 = 0.02;
/// Voxels above a submerged point [`SurfaceFlow`] looks for the surface.
pub const SURFACE_REACH: i32 = 24;

/// The horizontal velocity (m/s, x and z) of flow code `code` (`angle |
/// speed << 8`, 0 none; [`crate::water::WaterLevels::flow`]).
pub fn decode_flow(code: u16) -> Vec2 {
    if code == 0 {
        return Vec2::ZERO;
    }
    let a = (code & 0xFF) as f32 / 256.0 * std::f32::consts::TAU;
    let s = (code >> 8) as f32 * FLOW_SPEED_UNIT_M_S;
    Vec2::new(libm::cosf(a), libm::sinf(a)) * s
}

/// The default sampler: the river flow of the liquid column at `p` (the
/// flow code of its surface voxel, found by walking up through liquid).
#[derive(Debug, Clone, Copy, Default)]
pub struct SurfaceFlow;

impl FlowSampler for SurfaceFlow {
    fn name(&self) -> &str {
        "surface flow"
    }

    fn velocity(&self, world: &World, p: DVec3) -> Option<Vec3> {
        surface_flow(world, (p * VOXELS_PER_METER as f64).floor().as_ivec3())
    }

    fn may_hold_moving_liquid(&self, _world: &World, _lo: IVec3, _hi: IVec3) -> bool {
        false
    }
}

/// The river flow of the liquid column through level 0 voxel `v`.
pub fn surface_flow(world: &World, v: IVec3) -> Option<Vec3> {
    for dy in 0..SURFACE_REACH {
        let u = v + IVec3::Y * dy;
        let m = world.get_voxel(0, u);
        if m == 0 || !world.materials.flows(m) {
            return None;
        }
        let code = world.water_levels.flow(u);
        if code != 0 {
            let f = decode_flow(code);
            return Some(Vec3::new(f.x, 0.0, f.y));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_codes_decode_to_their_direction_and_speed() {
        assert_eq!(decode_flow(0), Vec2::ZERO);
        // Angle 0 (+x), 0.4 m/s.
        let f = decode_flow(20 << 8);
        assert!((f - Vec2::new(0.4, 0.0)).length() < 1e-5, "{f}");
        // A quarter turn (+z).
        let f = decode_flow(64 | 60 << 8);
        assert!((f - Vec2::new(0.0, 1.2)).length() < 1e-5, "{f}");
    }
}
