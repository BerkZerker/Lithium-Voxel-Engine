//! `gen-stats --structures`: the locator of the `structures` stage.
//! Builds every structure of a square around the origin (or `--at`)
//! through the generator's own cache, no chunks, and prints each one's
//! set, size class, place, floor, size, age, the Scar's influence at its
//! start and parts, with a camera
//! that frames it for `--offscreen --camera`, then the count per set.
//! A buried structure is framed by its entrance (a footprint that
//! changes the ground), or from inside when it has none.

use glam::{Vec2, Vec3};
use lithium_gen::GeneratorPipeline;
use lithium_gen::terrain::structures::layout::Adapt;
use lithium_gen::terrain::structures::place::Structure;

/// Print the structures of the square of side `size` around `c`.
pub(crate) fn report(g: &GeneratorPipeline, c: Vec2, size: f32) {
    let t = g.terrain();
    let Some(set) = t.structures.as_deref() else {
        println!("no structures stage in this pack's generator");
        return;
    };
    let h = 0.5 * size;
    let mut found = Vec::new();
    set.structures_in_box(
        t,
        Vec3::new(c.x - h, f32::NEG_INFINITY, c.y - h),
        Vec3::new(c.x + h, f32::INFINITY, c.y + h),
        0.0,
        &mut found,
    );
    let names = set.set_names();
    let mut counts = vec![0usize; names.len()];
    println!(
        "{:<16} {:>9} {:>9} {:>7} {:>13} {:>4} {:>4} {:>5}  camera (X,Y,Z,YAW,PITCH)",
        "set", "x", "z", "floor", "size m", "age", "scar", "parts"
    );
    for s in &found {
        let in_square = (s.start - c).abs().max_element() <= h;
        if !in_square {
            continue;
        }
        counts[s.set as usize] += 1;
        let size = s.hi - s.lo;
        let floor = s.footprints.first().map_or(s.lo.y, |f| f.floor);
        let (eye, yaw, pitch) = camera(g, s, floor);
        println!(
            "{:<16} {:>9.1} {:>9.1} {:>7.1} {:>4.0}x{:>3.0}x{:>4.0} {:>4.2} {:>4.2} {:>5}  {:.1},{:.1},{:.1},{:.1},{:.1}",
            names[s.set as usize],
            s.start.x,
            s.start.y,
            floor,
            size.x,
            size.y,
            size.z,
            s.decay.age,
            g.scar_influence(s.start.x, s.start.y),
            s.prims.len(),
            eye.x,
            eye.y,
            eye.z,
            yaw,
            pitch
        );
    }
    let km2 = (size * size / 1e6).max(1e-6);
    for (n, k) in names.iter().zip(&counts) {
        println!(
            "{n}: {k} in {:.1} km2 ({:.2} per km2)",
            km2,
            *k as f32 / km2
        );
    }
}

/// A camera for `s`: its whole box above ground; for a buried one its
/// entrance, or from inside along its longer axis.
fn camera(g: &GeneratorPipeline, s: &Structure, floor: f32) -> (Vec3, f32, f32) {
    let buried = floor < g.height_at(s.start.x, s.start.y) - 4.0
        && s.footprints.first().is_some_and(|f| f.adapt == Adapt::None);
    if !buried {
        return frame(g, s.lo, s.hi, floor);
    }
    if let Some(f) = s.footprints.iter().find(|f| f.adapt != Adapt::None) {
        let lo = Vec3::new(f.lo.x, f.floor, f.lo.y);
        let hi = Vec3::new(f.hi.x, f.floor + 4.0, f.hi.y);
        return frame(g, lo, hi, f.floor);
    }
    let size = s.hi - s.lo;
    let yaw = if size.x >= size.z { 90.0 } else { 0.0 };
    (Vec3::new(s.start.x, floor + 3.0, s.start.y), yaw, -5.0)
}

/// A camera that sees the box `lo..hi` (floor `floor`): from the side
/// across its longer axis first, then the other directions, the first
/// whose sight line clears the ground; `(eye, yaw, pitch)` in degrees.
fn frame(g: &GeneratorPipeline, lo: Vec3, hi: Vec3, floor: f32) -> (Vec3, f32, f32) {
    let size = hi - lo;
    let centre = 0.5 * (lo + hi);
    let r = 0.5 * size.x.max(size.z).max(6.0);
    let target = Vec3::new(centre.x, floor + 0.35 * (hi.y - floor).max(2.0), centre.z);
    let across = if size.x >= size.z { Vec2::Y } else { Vec2::X };
    let diag = |a: Vec2, b: Vec2| (a + b).normalize();
    let dirs = [
        -across,
        across,
        diag(-across, across.perp()),
        diag(-across, -across.perp()),
        diag(across, across.perp()),
        diag(across, -across.perp()),
        across.perp(),
        -across.perp(),
    ];
    let mut pick = None;
    for d in dirs {
        let dist = 1.25 * r + 6.0;
        let at = Vec2::new(target.x, target.z) + d * dist;
        let eye = Vec3::new(
            at.x,
            (target.y + 0.4 * r + 2.0).max(g.height_at(at.x, at.y) + 2.0),
            at.y,
        );
        let clear = (1..12).all(|i| {
            let p = eye + (target - eye) * (i as f32 / 12.0);
            g.height_at(p.x, p.z) < p.y - 0.5
        });
        if clear {
            pick = Some(eye);
            break;
        }
        pick.get_or_insert(eye);
    }
    let eye = pick.unwrap_or(target + Vec3::new(0.0, r, -r));
    let d = target - eye;
    let yaw = (-d.x).atan2(-d.z).to_degrees();
    let pitch = d.y.atan2(Vec2::new(d.x, d.z).length()).to_degrees();
    (eye, yaw, pitch)
}
