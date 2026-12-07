//! What the particle pass draws (`docs/systems/destruction.md`, "Falling
//! remnants"): one list of presentation-only points per frame, built by
//! `lithium_sim::particles` (falling remnants, leaves, dust, steam) and
//! drawn by the spray pass (`spray.wgsl`). Nothing here is saved,
//! hashed or read by a world rule.
//!
//! Positions are anchored: a frame's points are in level 0 voxels from
//! [`presentation_anchor`] of the camera, so they keep their precision
//! far from the origin (within 512 m of it the anchor is zero).

use glam::{DVec3, IVec3, Quat, Vec3};

/// The level 0 voxel a frame's [`ParticlePoint`]s are measured from: the
/// anchor lattice point nearest the camera
/// ([`crate::coords::lattice_anchor`]). Every producer and the particle
/// pass use the same one.
pub fn presentation_anchor(camera: DVec3) -> IVec3 {
    crate::coords::lattice_anchor(camera)
}

/// How a point is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ParticleShape {
    /// A cube of edge [`ParticlePoint::size`] turned by
    /// [`ParticlePoint::rotation`] (a falling voxel, dust, steam).
    #[default]
    Cube,
    /// A flat square plate, a quarter as thick as it is wide, turned by
    /// [`ParticlePoint::rotation`] (a falling leaf).
    Plate,
}

/// One point of the particle pass.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParticlePoint {
    /// Centre, level 0 voxels from the frame's [`presentation_anchor`].
    pub pos: Vec3,
    /// Edge length, voxels (1/32 to 8).
    pub size: f32,
    /// How it is drawn.
    pub shape: ParticleShape,
    /// Linear albedo.
    pub color: [f32; 3],
    /// Orientation.
    pub rotation: Quat,
}

impl Default for ParticlePoint {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            size: 1.0,
            shape: ParticleShape::Cube,
            color: [1.0; 3],
            rotation: Quat::IDENTITY,
        }
    }
}

/// What a [`SprayEvent`] is (water core; water.md "Spray, white rings,
/// finer edges and waves").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SprayKind {
    /// A fall stream's arc while water is on it (continuous): spray
    /// along the arc, a sheet of voxel spray.
    #[default]
    Arc,
    /// Where a fall stream's water lands (continuous).
    Landing,
    /// An impact: an impulse, or a landing that woke a body (a burst,
    /// once).
    Impact,
    /// A fast or steep moving surface (continuous).
    Fast,
    /// A white ripple ring on the surface (once): sub-voxel motion, a
    /// snap into a body, a small impact.
    Ripple,
}

impl SprayKind {
    /// Whether it throws spray every frame while it lasts (else once,
    /// the frame its tick is first drawn).
    pub fn continuous(self) -> bool {
        matches!(self, Self::Arc | Self::Landing | Self::Fast)
    }
}

/// One presentation event of the water: drives GPU visual spray and
/// white ripple rings. Presentation only: built from the water's state
/// after a tick, in its key order, never read back; the spray it throws
/// never creates water. Times are water seconds (the
/// water's clock, `time_scale` water seconds per world second).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SprayEvent {
    /// What it is.
    pub kind: SprayKind,
    /// Global level 0 voxels: an arc's exit point, else the centre.
    pub pos: DVec3,
    /// m/s: an arc's exit velocity, a landing's arrival velocity, a fast
    /// surface's flow, an impact's speed straight up.
    pub vel: Vec3,
    /// Voxels across: an arc's or a landing's width, an impact's radius,
    /// a fast cell's edge.
    pub width: f32,
    /// An arc: the water on it spans water seconds `start..end` after
    /// its exit (the newest pour to the oldest); else 0.
    pub start: f32,
    /// See [`SprayEvent::start`].
    pub end: f32,
    /// How much: voxels of water a water second (continuous kinds),
    /// voxels of water struck (an impact), 0..1 (a ring's strength).
    pub amount: f32,
}

/// Most [`SprayEvent`]s one water tick hands the renderer.
pub const MAX_SPRAY_EVENTS: usize = 2048;
