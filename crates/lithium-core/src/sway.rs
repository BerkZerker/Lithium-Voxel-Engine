//! Foliage motion (`docs/systems/wind.md` §6, `wind-math.md` §8-§10):
//! what every tracer draws, the GPU by rewriting its mirror, the CPU
//! picking by reading it on the fly.
//!
//! Grass blades, flowers and saplings (materials flagged
//! [`FLAG_BLADE`]) and trees (flagged [`FLAG_TREE`]) are drawn displaced
//! by the wind without any voxel changing: a voxel `s` of a sway class
//! of level 0 or 1 is shown at `s + u_class(s)`, where the displacement
//! `u` is horizontal, a whole number of voxels, and a pure function of
//! `s`'s brick column, height and this frame's [`SwayParams`]:
//!
//! `u_class(s) = clamp(round(A_class * profile_class(h)), ±min(max, h))`,
//!
//! with `A` the class's amplitude vector at the centre of `s`'s brick
//! column (the wind's gust and turbulence octaves, each class's swing,
//! and the strongest local emitters, `gusts.rs`) and `h` the height of
//! `s` above the brick column's ground (the highest of its four corner
//! columns' grounds; a column's ground is its highest voxel that is not
//! of a sway class, [`World::sway_ground`](crate::World::sway_ground)).
//! The cap `h` keeps a blade's foot on its ground: every voxel is within
//! a voxel of the one below. A tracer at voxel `p` finds what moved there
//! by trying the nine brick columns around `p` ([`SOURCE_ORDER`]), so a
//! blade moves as a whole with its own column even where the neighbouring
//! column moves differently (no gap, no double). One amplitude and one
//! ground per brick column ([`SwayColumn`]) make the per-voxel work a few
//! integer operations: an exact per-voxel bilinear field measured over 4
//! ms of GPU time at 1080p. The ground is the highest
//! corner's, so a blade's foot never moves (on a slope the downhill
//! blades of a brick column bend a little less). A voxel that is not of a
//! sway class is drawn where it is; a sway voxel whose own displacement
//! is not zero has moved away.
//! [`World::swayed_voxel`](crate::World::swayed_voxel) is the definition;
//! the CPU raycast ([`crate::raycast::TraceSkips::sway`]) and the GPU
//! (the mirror rewritten by `sway_rewrite.wgsl`, the field from
//! `sway_field.wgsl`) implement it with the same integer
//! arithmetic, so picking and the GPU-versus-CPU trace test stay exact.
//!
//! Everything here is presentation: nothing is written, saved or hashed,
//! and the inputs are integers (the wind's octave offsets and the swing
//! phase quantised once per frame on the CPU).

use glam::{IVec2, IVec3};

use crate::materials::{FLAG_BLADE, FLAG_FLUTTER, FLAG_FLUTTER_B, FLAG_TREE};

mod ground;
mod gusts;
pub mod noise;
mod params;
mod settings;

pub use gusts::{
    GUST_BLAST, GUST_DIRECTIONAL, GUST_VORTEX, MAX_SWAY_EMITTER_RADIUS, MAX_SWAY_EMITTERS,
    SwayEmitter,
};
pub use params::SwayParams;
pub use settings::{SwayClassSettings, SwayCurve, SwayFileError, SwaySettings};

/// Levels whose foliage sways: 0 and 1 (grass exists only there; farther
/// trees stay still, a voxel there is at least 25 cm).
pub const SWAY_LEVELS: usize = 2;

/// Every material flag that makes a voxel move (and not count as ground).
pub const SWAY_FLAGS: u32 = FLAG_BLADE | FLAG_TREE;

/// How far below the window's bottom a column without ground has its
/// ground, in level voxels: far enough that every voxel above it has the
/// full profile. WGSL twin: `SWAY_GROUND_NONE` in `common.wgsl` (local
/// coordinates, `-4096`).
pub const GROUND_NONE_DEPTH: i32 = 4096;

/// Largest displacement per axis, level 0 voxels (the receive masks dilate
/// by one brick, so it must stay below a brick).
pub const MAX_DISPLACEMENT: i32 = 7;

/// The dead band of the held amplitudes, Q4 level 0 voxels (a quarter of
/// a voxel at a full bend): a frame's field moves each amplitude only as
/// far as needed to stay within this of the fresh one
/// ([`hold_amplitudes`]), so a voxel at a rounding edge changes its
/// offset once the wind is this far past the edge and does not flip back
/// until it is this far back. WGSL twin: `SWAY_HOLD_Q4` in `common.wgsl`.
pub const HOLD_Q4: i32 = 4;

/// Last frame's held amplitudes `prev` moved towards this frame's fresh
/// ones `fresh` (both [`pack_amplitudes`]), each by as little as keeps it
/// within [`HOLD_Q4`] of the fresh one (a play, or backlash, operator):
/// the hysteresis of the sway (preventing single-voxel oscillation at
/// rounding boundaries). The GPU's field pass applies it per brick
/// column wherever last frame's field covers the column (else the fresh
/// amplitudes stand); the CPU raycast and [`World::swayed_voxel`](crate::World::swayed_voxel)
/// use the fresh field (`wind-math.md` §8, "Hysteresis"). WGSL twin:
/// `sway_hold` in `sway_field.wgsl`.
pub fn hold_amplitudes(prev: u32, fresh: u32) -> u32 {
    pack_amplitudes(std::array::from_fn(|k| {
        let f = unpack_amplitude(fresh, k);
        unpack_amplitude(prev, k).clamp(f - HOLD_Q4, f + HOLD_Q4)
    }))
}

/// The order in which a swayed lookup tries the brick columns a source
/// can lie in (index `(dx + 1) + (dz + 1) * 3` around the voxel's own):
/// its own first, then the neighbours by index ([`World::swayed_voxel`](crate::World::swayed_voxel)).
/// A displacement stays below a brick ([`MAX_DISPLACEMENT`]), so these
/// nine hold every source. WGSL twin: the candidate loop of `rewrite` in
/// `sway_rewrite.wgsl`.
pub const SOURCE_ORDER: [usize; 9] = [4, 0, 1, 2, 3, 5, 6, 7, 8];

/// A sway class: how a material moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwayClass {
    /// Grass blades, flowers, saplings ([`FLAG_BLADE`]): bend over the
    /// first metre above the ground, flutter with the turbulence.
    Blade,
    /// Trunks and branches ([`FLAG_TREE`]): bend over several metres,
    /// lean with the gusts and swing slowly.
    Tree,
    /// Leaves ([`FLAG_TREE`] and [`FLAG_FLUTTER`]): the tree's bend plus
    /// a flutter of a voxel in their brick column's phase.
    Flutter,
    /// Leaves in the opposite flutter phase ([`FLAG_FLUTTER_B`]).
    FlutterB,
}

impl SwayClass {
    /// Every class, in the order every tracer tests them.
    pub const ALL: [SwayClass; 4] = [
        SwayClass::Blade,
        SwayClass::Tree,
        SwayClass::Flutter,
        SwayClass::FlutterB,
    ];

    /// The class of a material with `flags` (`GpuMaterial::flags`).
    #[inline]
    pub fn of_flags(flags: u32) -> Option<Self> {
        if flags & FLAG_BLADE != 0 {
            Some(Self::Blade)
        } else if flags & FLAG_TREE == 0 {
            None
        } else if flags & FLAG_FLUTTER_B != 0 {
            Some(Self::FlutterB)
        } else if flags & FLAG_FLUTTER != 0 {
            Some(Self::Flutter)
        } else {
            Some(Self::Tree)
        }
    }
}

/// The sway field of one level brick column: the packed amplitudes at
/// its centre column ([`SwayParams::amplitudes`]) and its ground, the
/// highest of its four corner columns' grounds ([`World::sway_ground`](crate::World::sway_ground),
/// level voxels). What `sway_field.wgsl` writes per brick column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwayColumn {
    /// Packed amplitudes (blade x, z, tree x, z).
    pub amps: u32,
    /// Ground, level voxels.
    pub ground: i32,
    /// The leaf flutter of the column ([`SwayParams::flutter`]; 0 off
    /// level 0).
    pub flutter: i32,
}

/// Pack four amplitudes (each clamped to `-127..=127`) into one byte
/// each, the first in the low byte.
pub fn pack_amplitudes(a: [i32; 4]) -> u32 {
    a.iter().enumerate().fold(0u32, |w, (i, &v)| {
        w | ((v.clamp(-127, 127) as u8 as u32) << (8 * i))
    })
}

/// Byte `k` (0-3) of packed amplitudes, sign-extended.
pub fn unpack_amplitude(w: u32, k: usize) -> i32 {
    amplitude_byte(w, 8 * k as u32)
}

#[inline]
fn amplitude_byte(w: u32, shift: u32) -> i32 {
    ((w >> shift) as u8 as i8) as i32
}

/// The voxel a swayed hit at `p` shows: `p` minus the displacement.
#[inline]
pub fn source_of(p: IVec3, u: IVec2) -> IVec3 {
    p - IVec3::new(u.x, 0, u.y)
}

#[cfg(test)]
mod tests;
