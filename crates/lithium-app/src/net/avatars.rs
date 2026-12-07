//! Remote players' figures (networking.md §10): a simple voxel figure of
//! cubes (legs, body, arms, head) at each other player's feet, turned to
//! its heading, drawn as particle points by the particle pass. Presentation
//! only: not objects, not in the state hash, never traced by the object
//! path, so a world without remote players draws what it drew before.

use glam::{IVec3, Quat, Vec3};
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::particle::{ParticlePoint, ParticleShape};
use lithium_entity::{EntityId, EntitySystem};

/// What a cube of the figure is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// Legs (trousers).
    Leg,
    /// Body and arms (shirt, the player's colour).
    Body,
    /// The head.
    Head,
}

/// One cube: its centre from the feet (metres; x right, y up, z back,
/// the figure facing -z at yaw 0) and its edge (metres, at most 0.5:
/// the particle pass's largest cube).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Cube {
    /// Centre.
    pub at: Vec3,
    /// Edge.
    pub edge: f32,
    /// What it is (its colour).
    pub part: Part,
}

const fn cube(x: f32, y: f32, edge: f32, part: Part) -> Cube {
    Cube {
        at: Vec3::new(x, y, 0.0),
        edge,
        part,
    }
}

/// The figure, about 1.74 m tall: two legs of five cubes, a body of four,
/// two arms of four, a head (23 cubes).
pub(crate) const FIGURE: [Cube; 23] = [
    cube(-0.1, 0.09, 0.18, Part::Leg),
    cube(-0.1, 0.27, 0.18, Part::Leg),
    cube(-0.1, 0.45, 0.18, Part::Leg),
    cube(-0.1, 0.63, 0.18, Part::Leg),
    cube(-0.1, 0.81, 0.18, Part::Leg),
    cube(0.1, 0.09, 0.18, Part::Leg),
    cube(0.1, 0.27, 0.18, Part::Leg),
    cube(0.1, 0.45, 0.18, Part::Leg),
    cube(0.1, 0.63, 0.18, Part::Leg),
    cube(0.1, 0.81, 0.18, Part::Leg),
    cube(-0.125, 1.025, 0.25, Part::Body),
    cube(0.125, 1.025, 0.25, Part::Body),
    cube(-0.125, 1.275, 0.25, Part::Body),
    cube(0.125, 1.275, 0.25, Part::Body),
    cube(-0.33, 0.875, 0.15, Part::Body),
    cube(-0.33, 1.025, 0.15, Part::Body),
    cube(-0.33, 1.175, 0.15, Part::Body),
    cube(-0.33, 1.325, 0.15, Part::Body),
    cube(0.33, 0.875, 0.15, Part::Body),
    cube(0.33, 1.025, 0.15, Part::Body),
    cube(0.33, 1.175, 0.15, Part::Body),
    cube(0.33, 1.325, 0.15, Part::Body),
    cube(0.0, 1.58, 0.32, Part::Head),
];

/// Linear albedo of `part` for player `serial`: the body takes one of a
/// few clear colours by serial, so players tell each other apart.
pub(crate) fn colour(part: Part, serial: u64) -> [f32; 3] {
    const SHIRTS: [[f32; 3]; 6] = [
        [0.55, 0.08, 0.06],
        [0.06, 0.18, 0.55],
        [0.08, 0.40, 0.10],
        [0.60, 0.42, 0.05],
        [0.35, 0.08, 0.45],
        [0.05, 0.38, 0.42],
    ];
    match part {
        Part::Leg => [0.07, 0.07, 0.09],
        Part::Body => SHIRTS[(serial % SHIRTS.len() as u64) as usize],
        Part::Head => [0.62, 0.42, 0.30],
    }
}

/// Append the figures of every player but `own` (its feet interpolated
/// between its last two steps by `alpha`) to `out`, in level 0 voxels
/// from `anchor` (the frame's presentation anchor). Returns how many
/// figures.
pub(crate) fn draw(
    players: &EntitySystem,
    own: Option<EntityId>,
    alpha: f64,
    anchor: IVec3,
    out: &mut Vec<ParticlePoint>,
) -> usize {
    let vpm = VOXELS_PER_METER as f64;
    let mut n = 0;
    for (id, t, p) in players.entities.iter() {
        if Some(id) == own {
            continue;
        }
        n += 1;
        let feet = p.previous.lerp(t.position, alpha.clamp(0.0, 1.0));
        let turn = Quat::from_rotation_y(t.yaw);
        for c in &FIGURE {
            let at = feet + (turn * c.at).as_dvec3();
            out.push(ParticlePoint {
                pos: (at * vpm - anchor.as_dvec3()).as_vec3(),
                size: c.edge * VOXELS_PER_METER as f32,
                shape: ParticleShape::Cube,
                color: colour(c.part, id.0),
                rotation: turn,
            });
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_figure_fits_the_particle_pass_and_stands_on_its_feet() {
        for c in &FIGURE {
            assert!(c.edge <= 0.5, "cube of {} m", c.edge);
            assert!(c.at.y - c.edge * 0.5 >= -1e-6, "below the feet");
        }
        let top = FIGURE
            .iter()
            .map(|c| c.at.y + c.edge * 0.5)
            .fold(0.0f32, f32::max);
        assert!((1.6..1.9).contains(&top), "{top} m tall");
        assert_ne!(colour(Part::Body, 1), colour(Part::Body, 2));
    }
}
