//! The upscaler bench's scenes: views that stress upscalers on voxel
//! content (thin grass, hard voxel edges against the sky, water, motion,
//! a torch-lit cave). Most are poses relative to the run's start camera
//! (the reference seed's spawn offscreen), so they exist in any world;
//! the lake and the cave are fixed cameras of the reference world
//! (replace them with `name@x,y,z,yaw,pitch` when the generator moves
//! them).

use anyhow::{Result, bail};
use glam::{DVec3, Vec3};
use lithium_render::Camera;

/// One scene.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BenchScene {
    /// Name (file names, the table).
    pub(crate) name: String,
    /// The camera it starts from.
    pub(crate) camera: Camera,
    /// Flies at this velocity (m/s) while measured.
    pub(crate) fly: Option<Vec3>,
    /// The held torch is lit.
    pub(crate) torch: bool,
}

/// The default scenes, in order.
pub(crate) const DEFAULT_SCENES: [&str; 6] = [
    "grass_close",
    "grass_far",
    "edges_sky",
    "flight",
    "lake",
    "cave_torch",
];

/// Pit lake benchmark camera (`lakeF`).
const LAKE: (DVec3, f32, f32) = (DVec3::new(-146.0, 15.0, -314.4), 90.0, -18.0);
/// Torch cave benchmark camera.
const CAVE: (DVec3, f32, f32) = (DVec3::new(-106.47, -28.22, 57.28), 292.0, 0.0);

fn posed(start: &Camera, pitch_deg: f32) -> Camera {
    let mut c = *start;
    c.pitch = pitch_deg.to_radians();
    c
}

fn fixed(start: &Camera, (p, yaw, pitch): (DVec3, f32, f32)) -> Camera {
    let mut c = *start;
    c.position = p;
    c.yaw = yaw.to_radians();
    c.pitch = pitch.to_radians();
    c
}

/// Scene `name` relative to `start`.
fn named(name: &str, start: &Camera) -> Option<BenchScene> {
    let s = |camera, fly, torch| BenchScene {
        name: name.to_owned(),
        camera,
        fly,
        torch,
    };
    Some(match name {
        // Grass and voxel detail filling the lower view, a few metres off.
        "grass_close" => s(posed(start, -35.0), None, false),
        // The terrain to the horizon: sub-pixel voxels and grass.
        "grass_far" => s(posed(start, -4.0), None, false),
        // Tree crowns and voxel edges against the sky.
        "edges_sky" => s(posed(start, 12.0), None, false),
        // Flying forward at 12 m/s, level: motion and disocclusion.
        "flight" => {
            let f = start.forward();
            let dir = Vec3::new(f.x, 0.0, f.z).normalize_or(Vec3::NEG_Z);
            s(posed(start, -6.0), Some(dir * 12.0), false)
        }
        "lake" => s(fixed(start, LAKE), None, false),
        "cave_torch" => s(fixed(start, CAVE), None, true),
        _ => return None,
    })
}

/// The scenes `names` asks for (empty: [`DEFAULT_SCENES`]); `name@x,y,z,
/// yaw,pitch` adds a still camera of that name.
pub(crate) fn resolve(names: &[String], start: &Camera) -> Result<Vec<BenchScene>> {
    let names: Vec<String> = if names.is_empty() {
        DEFAULT_SCENES.iter().map(|s| (*s).to_owned()).collect()
    } else {
        names.to_vec()
    };
    names
        .iter()
        .map(|n| {
            if let Some((name, cam)) = n.split_once('@') {
                let v: Vec<f64> = cam
                    .split(',')
                    .map(|x| x.trim().parse::<f64>())
                    .collect::<Result<_, _>>()?;
                if v.len() != 5 {
                    bail!("{n}: expected name@x,y,z,yaw,pitch");
                }
                let pose = (DVec3::new(v[0], v[1], v[2]), v[3] as f32, v[4] as f32);
                return Ok(BenchScene {
                    name: name.to_owned(),
                    camera: fixed(start, pose),
                    fly: None,
                    torch: false,
                });
            }
            named(n, start).ok_or_else(|| {
                anyhow::anyhow!("unknown scene {n} (known: {})", DEFAULT_SCENES.join(", "))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenes_resolve() {
        let start = Camera::new(DVec3::new(1.0, 2.0, 3.0), 0.0, 0.0);
        let all = resolve(&[], &start).unwrap();
        assert_eq!(all.len(), DEFAULT_SCENES.len());
        assert!(all.iter().any(|s| s.fly.is_some()));
        let custom = resolve(&["mine@1,2,3,90,-10".to_owned()], &start).unwrap();
        assert_eq!(custom[0].camera.position, DVec3::new(1.0, 2.0, 3.0));
        assert!(resolve(&["nope".to_owned()], &start).is_err());
    }
}
