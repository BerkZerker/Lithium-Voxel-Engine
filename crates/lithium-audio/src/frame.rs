//! The engine's frame (`docs/systems/audio.md` "The frame"): every
//! position the engine keeps (emitters, events, rays, the room) is `f32`
//! metres from a lattice point near the listener, never from the world
//! origin, so panning, distances and occlusion rays keep their precision
//! anywhere in the world. Within 512 m of the origin the anchor is zero
//! and frame positions equal world positions.

use glam::{DVec3, IVec3, Vec3};
use lithium_core::consts::{CHUNK_SHIFT, VOXELS_PER_METER};
use lithium_core::coords::{lattice_anchor, offset_from};
use lithium_core::raycast::Ray;

/// Voxels per metre.
const VPM: f32 = VOXELS_PER_METER as f32;

/// Where the engine's positions are measured from (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioFrame {
    /// The lattice voxel ([`lithium_core::coords::lattice_anchor`]).
    pub anchor: IVec3,
}

impl AudioFrame {
    /// The frame for a listener at world point `listener`.
    pub fn at(listener: DVec3) -> Self {
        Self {
            anchor: lattice_anchor(listener),
        }
    }

    /// World point `p` in frame metres.
    #[inline]
    pub fn to_frame(&self, p: DVec3) -> Vec3 {
        offset_from(p, self.anchor)
    }

    /// Frame point `p` in world metres.
    #[inline]
    pub fn to_world(&self, p: Vec3) -> DVec3 {
        self.anchor.as_dvec3() / VOXELS_PER_METER as f64 + p.as_dvec3()
    }

    /// The level 0 voxel holding frame point `p` (world coordinates).
    #[inline]
    pub fn voxel(&self, p: Vec3) -> IVec3 {
        (p * VPM).floor().as_ivec3() + self.anchor
    }

    /// The level 0 chunk at the frame's anchor: a chunk `c` has its
    /// corner at `(c - chunk()) * CHUNK_M` in the frame.
    #[inline]
    pub fn chunk(&self) -> IVec3 {
        self.anchor >> CHUNK_SHIFT as i32
    }

    /// A ray from frame point `origin` along `dir` (normalised).
    #[inline]
    pub fn ray(&self, origin: Vec3, dir: Vec3) -> Ray {
        Ray {
            anchor: self.anchor,
            origin,
            dir: dir.normalize(),
        }
    }

    /// What a frame position gains when the frame moves from `self` to
    /// `to` (whole lattice steps: exact).
    pub fn shift_to(&self, to: AudioFrame) -> Vec3 {
        (self.anchor - to.anchor).as_vec3() / VPM
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_the_origin_the_frame_is_the_world() {
        let p = DVec3::new(311.25, 7.1, -480.5);
        let f = AudioFrame::at(p);
        assert_eq!(f.anchor, IVec3::ZERO);
        assert_eq!(f.to_frame(p), p.as_vec3());
        assert_eq!(f.voxel(p.as_vec3()), (p.as_vec3() * VPM).floor().as_ivec3());
    }

    #[test]
    fn far_out_frame_positions_stay_small_and_exact() {
        let p = DVec3::new(1.0e8, 12.0, -3.3e7);
        let f = AudioFrame::at(p);
        let q = f.to_frame(p);
        assert!(q.abs().max_element() <= 512.0);
        assert!((f.to_world(q) - p).abs().max_element() < 1e-4);
        let g = AudioFrame::at(p + DVec3::new(1024.0, 0.0, 0.0));
        assert_eq!(g.to_frame(p), q + f.shift_to(g));
    }
}
