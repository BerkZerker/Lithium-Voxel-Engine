//! What the walker stands on (split from `engine_events.rs`): the
//! material under the feet, read at the centre and four points around
//! them, so a foot half on a stone and half on dirt sounds like the
//! larger share and a tree's leaf canopy sounds like leaves.

use glam::Vec3;
use lithium_core::World;
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::materials::FLAG_FOLIAGE;

use crate::frame::AudioFrame;

/// Half the width of the sampled footprint, metres.
const FOOT_M: f32 = 0.18;
/// How far below the feet the ground is looked for, voxels.
const REACH: u32 = 4;
/// The centre probe counts this many votes, the others one.
const CENTRE_VOTES: u32 = 2;

/// The ground under a foot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ground {
    /// The material it sounds as (0: nothing found).
    pub material: u8,
    /// Foliage brushes the feet (grass blades, flowers).
    pub foliage: bool,
}

/// The ground at `feet` (engine frame metres).
pub(crate) fn probe(world: &World, frame: AudioFrame, feet: Vec3) -> Ground {
    let vpm = VOXELS_PER_METER as f32;
    let at = |p: Vec3| world.get_voxel(0, frame.voxel(p));
    let is_foliage = |m: u8| world.materials.get(m).flags & FLAG_FOLIAGE != 0;
    let mut votes: [(u8, u32); 5] = [(0, 0); 5];
    let mut leaf = 0u8;
    let offsets = [
        (Vec3::ZERO, CENTRE_VOTES),
        (Vec3::new(FOOT_M, 0.0, 0.0), 1),
        (Vec3::new(-FOOT_M, 0.0, 0.0), 1),
        (Vec3::new(0.0, 0.0, FOOT_M), 1),
        (Vec3::new(0.0, 0.0, -FOOT_M), 1),
    ];
    for (off, weight) in offsets {
        for k in 1..=REACH {
            let m = at(feet + off - Vec3::Y * (k as f32 / vpm));
            if m == 0 {
                continue;
            }
            if is_foliage(m) {
                if leaf == 0 {
                    leaf = m;
                }
                continue;
            }
            match votes.iter_mut().find(|(v, w)| *w > 0 && *v == m) {
                Some((_, w)) => *w += weight,
                None => {
                    if let Some(slot) = votes.iter_mut().find(|(_, w)| *w == 0) {
                        *slot = (m, weight);
                    }
                }
            }
            break;
        }
    }
    // The most votes; the earlier-found (centre first) wins a tie.
    let material = votes
        .iter()
        .fold(
            (0u8, 0u32),
            |best, &(m, w)| if w > best.1 { (m, w) } else { best },
        )
        .0;
    let foliage = [0.05f32, 0.25].iter().any(|&h| {
        let m = at(feet + Vec3::Y * h);
        m != 0 && is_foliage(m)
    });
    Ground {
        material: if material != 0 { material } else { leaf },
        foliage,
    }
}
