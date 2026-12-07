//! `gen-stats --albedo-scan`: the colour step at the LOD hand-overs without
//! a GPU. Casts one CPU ray per pixel of a small frame from a camera
//! through the generated levels. For each hand-over at distance `d` (a
//! level's trace distance) it draws the ring `d..d + 15 m` twice, by the
//! coarser level as the renderer does and by the finer one (its trace
//! distance pushed out by the ring), and compares the mean linear albedo of
//! the ground cover (every world hit but trees): the same ground, so only
//! the level differs. A coarse level that drops the grass blades' colour
//! shows as a step.

use glam::{UVec2, Vec3};
use lithium_core::World;
use lithium_core::materials::{FLAG_FOLIAGE, FLAG_TREE};
use lithium_core::raycast::Ray;
use lithium_render::Camera;

use crate::cli::CameraArg;

/// Width and height of the scanned frame (16:9, one ray per pixel).
const SIZE: UVec2 = UVec2::new(640, 360);
/// Width of the ring drawn by both levels, metres.
const RING_M: f32 = 15.0;
/// Farthest hit counted, metres.
const MAX_T: f32 = 600.0;

/// One ring drawn by one level: albedo sum, hits, foliage hits and hits
/// per material.
struct Ring {
    rgb: Vec3,
    n: u32,
    foliage: u32,
    materials: [u32; 256],
}

impl Default for Ring {
    fn default() -> Self {
        Self {
            rgb: Vec3::ZERO,
            n: 0,
            foliage: 0,
            materials: [0; 256],
        }
    }
}

impl Ring {
    fn add(&mut self, c: Vec3, foliage: bool, material: u8) {
        self.rgb += c;
        self.n += 1;
        self.foliage += foliage as u32;
        self.materials[material as usize] += 1;
    }

    fn mean(&self) -> Vec3 {
        self.rgb / self.n.max(1) as f32
    }

    /// The most frequent materials as "name share%".
    fn top(&self, world: &World) -> String {
        let mut top: Vec<(u32, usize)> = self
            .materials
            .iter()
            .enumerate()
            .filter(|&(_, &c)| c > 0)
            .map(|(m, &c)| (c, m))
            .collect();
        top.sort_unstable_by(|a, b| b.cmp(a));
        let names: Vec<String> = top
            .iter()
            .take(5)
            .map(|&(c, m)| {
                let name = world.materials.name(m as u8).unwrap_or("?");
                format!("{name} {:.0}%", 100.0 * c as f32 / self.n.max(1) as f32)
            })
            .collect();
        names.join(", ")
    }
}

/// Luminance of a linear colour (Rec. 709).
fn luma(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// Scan `world` (its windows generated around `cam`) and print, per level
/// hand-over, the ring past it as the finer and as the coarser level draw
/// it: mean albedo, the coarse level's luminance and green difference,
/// the foliage share and the commonest materials.
pub(super) fn scan(world: &World, cam: &CameraArg, fov_deg: f32) {
    let mut camera = Camera::new(
        cam.position,
        cam.yaw_deg.to_radians(),
        cam.pitch_deg.to_radians(),
    );
    camera.fov_x = fov_deg.to_radians();
    let origin = cam.position.as_vec3();
    let base: Vec<f32> = world.levels.iter().map(|l| l.max_trace_distance).collect();
    let edges: Vec<f32> = base.iter().copied().filter(|d| d.is_finite()).collect();
    let mut fine: Vec<Ring> = edges.iter().map(|_| Ring::default()).collect();
    let mut coarse: Vec<Ring> = edges.iter().map(|_| Ring::default()).collect();
    let mut pushed = base.clone();
    let count = |hit: Option<lithium_core::raycast::Hit>, d: f32, ring: &mut Ring| {
        let Some(hit) = hit else {
            return;
        };
        let m = world.materials.get(hit.material);
        if (d..d + RING_M).contains(&hit.t) && m.flags & FLAG_TREE == 0 && hit.object.is_none() {
            ring.add(
                Vec3::from(m.albedo),
                m.flags & FLAG_FOLIAGE != 0,
                hit.material,
            );
        }
    };
    for y in 0..SIZE.y {
        for x in 0..SIZE.x {
            let ray = Ray::new(origin, camera.pixel_dir(UVec2::new(x, y), SIZE));
            let hit = world.raycast(ray, MAX_T);
            for (i, &d) in edges.iter().enumerate() {
                count(hit, d, &mut coarse[i]);
                pushed[i] = d + RING_M;
                let h = world.raycast_with_distances(ray, MAX_T, &pushed);
                pushed[i] = d;
                count(h, d, &mut fine[i]);
            }
        }
    }
    println!(
        "albedo scan: camera {:.1},{:.1},{:.1} yaw {:.0} pitch {:.0}, {}x{} rays, ring {RING_M} m past each hand-over, hits but trees, linear albedo",
        cam.position.x, cam.position.y, cam.position.z, cam.yaw_deg, cam.pitch_deg, SIZE.x, SIZE.y
    );
    println!(
        "{:>9} {:>6} {:>22} {:>6} {:>22} {:>7} {:>7} {:>11}",
        "hand-over",
        "n fine",
        "albedo fine",
        "n crs",
        "albedo coarse",
        "luma",
        "green",
        "foliage f/c"
    );
    for (i, &d) in edges.iter().enumerate() {
        let (a, b) = (fine[i].mean(), coarse[i].mean());
        let rel = |p: f32, q: f32| 100.0 * (q - p) / p.max(1e-6);
        let pct = |r: &Ring| 100.0 * r.foliage as f32 / r.n.max(1) as f32;
        println!(
            "{:>7.0} m {:>6} {:>6.3},{:>6.3},{:>6.3} {:>6} {:>6.3},{:>6.3},{:>6.3} {:>+6.1}% {:>+6.1}% {:>4.0}/{:<4.0}%",
            d,
            fine[i].n,
            a.x,
            a.y,
            a.z,
            coarse[i].n,
            b.x,
            b.y,
            b.z,
            rel(luma(a), luma(b)),
            rel(a.y, b.y),
            pct(&fine[i]),
            pct(&coarse[i]),
        );
        println!("    fine:   {}", fine[i].top(world));
        println!("    coarse: {}", coarse[i].top(world));
    }
}
