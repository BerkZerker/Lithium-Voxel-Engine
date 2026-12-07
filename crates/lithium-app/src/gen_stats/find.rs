//! `gen-stats --find KIND`: the landmarks of one kind nearest to the origin
//! (or `--at`) within half of `--size`, from the generator's own queries
//! (no chunks), each with a camera that frames it, so a feature can be
//! visited, screenshotted and measured.

use glam::Vec2;
use lithium_gen::GeneratorPipeline;

/// What `--find` looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum FindKind {
    /// Cataclysm craters (the relief's `[stage.scars]`).
    Scar,
    /// Table mountains (the biomes' `[stage.tepuis]`).
    Tepui,
    /// Salt flats (the `salt_flat` biome): points of it at least 600 m
    /// apart.
    SaltFlat,
    /// Tower karst (the `karst` biome), the same way.
    Karst,
    /// Glaciers (the `glacier` biome), the same way.
    Glacier,
    /// Basalt column fields (the `basalt` biome where columns stand:
    /// the ground steps over 80 cm within 3 m), the same way.
    Basalt,
    /// Coastal basalt column fields (the `basalt_coast` biome where
    /// columns stand), as `basalt`.
    CoastColumns,
    /// Peat moors (the `moor` biome), as `salt-flat`.
    Moor,
    /// Cenotes (lake sites of a biome with `cenotes_permille`): centre,
    /// radius, water level, rim and a camera over the rim looking down.
    Cenote,
    /// Dry underground rivers (a `channel` cave floor): columns with
    /// cave 13-22 m under the ground, points at least 600 m apart, each
    /// with a camera in the tunnel looking along it.
    Channel,
    /// Sea cliffs: coast where the land (not a landform) stands 12 m
    /// over the sea within 8 m of open water, points at least 600 m
    /// apart.
    SeaCliff,
    /// Frozen lakes (lakes of a biome with `lake_ice`), as `cenote`.
    FrozenLake,
    /// Fjords: drowned troughs (the relief's `[stage.fjords]`) inland
    /// of the coastline, points at least 600 m apart, each with a
    /// camera over the water looking along the trough.
    Fjord,
}

/// The yaw (degrees) that looks from `from` towards `to` (the camera
/// looks along -z at yaw 0).
fn yaw_towards(from: Vec2, to: Vec2) -> f32 {
    let d = to - from;
    let a = f32::atan2(-d.x, -d.y).to_degrees();
    a.rem_euclid(360.0)
}

/// Print the features of `kind` within `size / 2` of `c`, nearest first.
pub(crate) fn report(g: &GeneratorPipeline, kind: FindKind, c: Vec2, size: f32) {
    let f = g.fields();
    match kind {
        FindKind::Scar => {
            let found = f.scars_near(c.x, c.y, 0.5 * size);
            println!(
                "{} craters within {:.0} m of {:.0},{:.0}",
                found.len(),
                0.5 * size,
                c.x,
                c.y
            );
            for (i, s) in found.iter().enumerate() {
                let centre = Vec2::new(s.centre.0, s.centre.1);
                let d = (centre - c).length();
                // A view from beyond the ejecta ring towards the centre.
                let eye = centre + Vec2::new(0.0, 0.55 * s.radius);
                let y = g.height_at(eye.x, eye.y).max(s.level) + 0.25 * s.radius;
                println!(
                    "  {:>2}: centre {:.0},{:.0}  radius {:.0} m  level {:.1} m  distance {:.0} m  bowl ground {:.1} m  --camera={:.0},{:.0},{:.0},{:.0},-20",
                    i + 1,
                    centre.x,
                    centre.y,
                    s.radius,
                    s.level,
                    d,
                    g.height_at(centre.x, centre.y),
                    eye.x,
                    y,
                    eye.y,
                    yaw_towards(eye, centre)
                );
            }
        }
        FindKind::SaltFlat => biome_spots(g, "salt_flat", c, size, |_| true),
        FindKind::Karst => biome_spots(g, "karst", c, size, |_| true),
        FindKind::Glacier => biome_spots(g, "glacier", c, size, |_| true),
        FindKind::Moor => biome_spots(g, "moor", c, size, |_| true),
        FindKind::Channel => channels(g, c, size),
        FindKind::Cenote => lakes(g, c, size, "cenotes", |l| l.cenote),
        FindKind::FrozenLake => lakes(g, c, size, "frozen lakes", |l| l.ice.0 != 0),
        FindKind::Basalt => biome_spots(g, "basalt", c, size, |p| {
            let h = g.height_at(p.x, p.y);
            [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)]
                .iter()
                .any(|&(dx, dz)| (g.height_at(p.x + dx, p.y + dz) - h).abs() > 0.8)
        }),
        FindKind::SeaCliff => sea_cliffs(g, c, size),
        FindKind::CoastColumns => biome_spots(g, "basalt_coast", c, size, |p| {
            let h = g.height_at(p.x, p.y);
            [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)]
                .iter()
                .any(|&(dx, dz)| (g.height_at(p.x + dx, p.y + dz) - h).abs() > 0.8)
        }),
        FindKind::Fjord => fjords(g, c, size),
        FindKind::Tepui => {
            let found = f.tepuis_near(c.x, c.y, 0.5 * size);
            println!(
                "{} tepuis within {:.0} m of {:.0},{:.0}",
                found.len(),
                0.5 * size,
                c.x,
                c.y
            );
            for (i, s) in found.iter().enumerate() {
                let centre = Vec2::new(s.centre.0, s.centre.1);
                // A view from the land beyond the apron, at the top's
                // height, towards the centre.
                let eye = centre + Vec2::new(0.0, 2.6 * s.radius);
                let top = g.height_at(centre.x, centre.y);
                let y = g.height_at(eye.x, eye.y).max(s.level) + 0.5 * (top - s.level) + 10.0;
                println!(
                    "  {:>2}: centre {:.0},{:.0}  radius {:.0} m  level {:.1} m  top {:.1} m  distance {:.0} m  --camera={:.0},{:.0},{:.0},{:.0},-8",
                    i + 1,
                    centre.x,
                    centre.y,
                    s.radius,
                    s.level,
                    top,
                    s.e,
                    eye.x,
                    y,
                    eye.y,
                    yaw_towards(eye, centre)
                );
            }
        }
    }
}

/// Points of biome `name` (the column's nearest biome) on land that
/// `accept` takes, on a 32 m grid within `size / 2` of `c`, nearest
/// first, at least 600 m apart, each
/// with a camera 120 m off looking at it.
fn biome_spots(
    g: &GeneratorPipeline,
    name: &str,
    c: Vec2,
    size: f32,
    accept: impl Fn(Vec2) -> bool,
) {
    let t = g.terrain();
    let Some(table) = t.biomes.as_deref() else {
        println!("no biomes stage");
        return;
    };
    let Some(b) = table.index_of(name) else {
        println!("no biome {name:?}");
        return;
    };
    let step = 32.0;
    let n = (0.5 * size / step) as i32;
    let mut found = Vec::new();
    for k in -n..=n {
        for i in -n..=n {
            let p = c + Vec2::new(i as f32, k as f32) * step;
            let h = g.height_at(p.x, p.y);
            if h > t.fields.sea_level + 1.0
                && table.at(&t.fields, p.x, p.y, h).a as usize == b
                && accept(p)
            {
                found.push(p);
            }
        }
    }
    found.sort_by(|a, b| (*a - c).length().total_cmp(&(*b - c).length()));
    let mut spots: Vec<Vec2> = Vec::new();
    for p in found {
        if spots.iter().all(|s| (*s - p).length() >= 600.0) {
            spots.push(p);
        }
    }
    println!(
        "{} {name} spots within {:.0} m of {:.0},{:.0}",
        spots.len(),
        0.5 * size,
        c.x,
        c.y
    );
    for (i, p) in spots.iter().take(12).enumerate() {
        let eye = *p + Vec2::new(0.0, 120.0);
        let y = g.height_at(eye.x, eye.y).max(g.height_at(p.x, p.y)) + 25.0;
        println!(
            "  {:>2}: {:.0},{:.0}  ground {:.1} m  distance {:.0} m  --camera={:.0},{:.0},{:.0},{:.0},-10",
            i + 1,
            p.x,
            p.y,
            g.height_at(p.x, p.y),
            (*p - c).length(),
            eye.x,
            y,
            eye.y,
            yaw_towards(eye, *p)
        );
    }
}

/// Sea cliffs within `size / 2` of `c` on a 16 m grid, nearest first,
/// at least 600 m apart, each with a camera 60 m out over the water
/// looking at it.
fn sea_cliffs(g: &GeneratorPipeline, c: Vec2, size: f32) {
    let f = g.fields();
    let sea = f.sea_level;
    // Not a landform's (a karst tower standing in the sea).
    let landform = |p: Vec2| {
        f.landforms.as_ref().is_some_and(|l| {
            let h = l.relief_height(&f.relief, p.x, p.y);
            l.at(p.x, p.y, h).offset > 1.0
        })
    };
    let step = 16.0;
    let n = (0.5 * size / step) as i32;
    let dirs = [Vec2::X, Vec2::NEG_X, Vec2::Y, Vec2::NEG_Y];
    let mut found = Vec::new();
    for k in -n..=n {
        for i in -n..=n {
            let p = c + Vec2::new(i as f32, k as f32) * step;
            if g.height_at(p.x, p.y) < sea + 12.0 || landform(p) {
                continue;
            }
            // Open sea out to 60 m, not a lake, river or inlet.
            if let Some(d) = dirs.iter().find(|d| {
                [8.0, 30.0, 60.0].iter().all(|&r| {
                    let q = p + **d * r;
                    g.height_at(q.x, q.y) < sea - 0.5
                })
            }) {
                found.push((p, *d));
            }
        }
    }
    found.sort_by(|a, b| (a.0 - c).length().total_cmp(&(b.0 - c).length()));
    let mut spots: Vec<(Vec2, Vec2)> = Vec::new();
    for f in found {
        if spots.iter().all(|s| (s.0 - f.0).length() >= 600.0) {
            spots.push(f);
        }
    }
    println!(
        "{} sea cliffs within {:.0} m of {:.0},{:.0}",
        spots.len(),
        0.5 * size,
        c.x,
        c.y
    );
    for (i, (p, d)) in spots.iter().take(12).enumerate() {
        let eye = *p + *d * 60.0;
        println!(
            "  {:>2}: {:.0},{:.0}  top {:.1} m  distance {:.0} m  --camera={:.0},{:.0},{:.0},{:.0},-5",
            i + 1,
            p.x,
            p.y,
            g.height_at(p.x, p.y),
            (*p - c).length(),
            eye.x,
            sea + 6.0,
            eye.y,
            yaw_towards(eye, *p)
        );
    }
}

/// Points where a cave runs 13-22 m under the ground (the channel
/// floors' band; the other deep floors start deeper) within `size / 2` of `c` on
/// a 16 m grid, nearest first, at least 600 m apart, each with a camera
/// at the tunnel's middle looking along it.
fn channels(g: &GeneratorPipeline, c: Vec2, size: f32) {
    let t = g.terrain();
    let (deep, cp) = (&t.deep, &t.fields.cave);
    let n_layers = deep.layers.len();
    let cave = |p: Vec2, h: f32, y: f32| {
        let mut r = [0.0; lithium_gen::terrain::deep_caves::MAX_LAYERS];
        deep.regions(p.x, p.y, &mut r);
        deep.value(cp, &r[..n_layers], p.x, y, p.y, h) < 1.0
    };
    let step = 16.0;
    let n = (0.5 * size / step) as i32;
    let mut found = Vec::new();
    for k in -n..=n {
        for i in -n..=n {
            let p = c + Vec2::new(i as f32, k as f32) * step;
            let h = g.height_at(p.x, p.y);
            let d = (26..=44)
                .map(|k| k as f32 * 0.5)
                .find(|&d| cave(p, h, h - d));
            if let Some(d) = d {
                found.push((p, h - d));
            }
        }
    }
    found.sort_by(|a, b| (a.0 - c).length().total_cmp(&(b.0 - c).length()));
    let mut spots: Vec<(Vec2, f32)> = Vec::new();
    for f in found {
        if spots.iter().all(|s| (s.0 - f.0).length() >= 600.0) {
            spots.push(f);
        }
    }
    println!(
        "{} channel points within {:.0} m of {:.0},{:.0}",
        spots.len(),
        0.5 * size,
        c.x,
        c.y
    );
    for (i, &(p, roof)) in spots.iter().take(12).enumerate() {
        // The middle: 1.5 m under the first cave voxel from the top; the
        // way along: the yaw whose point 8 m on is cave too.
        let y = roof - 1.5;
        let yaw = (0..16)
            .map(|k| k as f32 * 22.5)
            .find(|&a| {
                let r = a.to_radians();
                let q = p + Vec2::new(-r.sin(), -r.cos()) * 8.0;
                cave(q, g.height_at(q.x, q.y), y)
            })
            .unwrap_or(0.0);
        println!(
            "  {:>2}: {:.0},{:.0}  ground {:.1} m  tunnel {:.1} m  distance {:.0} m  --camera={:.0},{:.1},{:.0},{:.0},0",
            i + 1,
            p.x,
            p.y,
            g.height_at(p.x, p.y),
            y,
            (p - c).length(),
            p.x,
            y,
            p.y,
            yaw
        );
    }
}

/// The lakes `keep` picks (`what`: cenotes, frozen lakes) within
/// `size / 2` of `c`, nearest first, each with a camera beyond the rim
/// looking down.
fn lakes(
    g: &GeneratorPipeline,
    c: Vec2,
    size: f32,
    what: &str,
    keep: impl Fn(&lithium_gen::terrain::water::Lake) -> bool,
) {
    let t = g.terrain();
    let mut lakes = Vec::new();
    lithium_gen::terrain::water::lakes_in_box(
        g.fields(),
        g.water(),
        &t.collapse,
        t.seed,
        c - Vec2::splat(0.5 * size),
        c + Vec2::splat(0.5 * size),
        &mut lakes,
    );
    lakes.retain(keep);
    lakes.sort_by(|a, b| (a.centre - c).length().total_cmp(&(b.centre - c).length()));
    println!(
        "{} {what} within {:.0} m of {:.0},{:.0}",
        lakes.len(),
        0.5 * size,
        c.x,
        c.y
    );
    for (i, l) in lakes.iter().take(12).enumerate() {
        let eye = l.centre + Vec2::new(0.0, 1.6 * l.radius);
        let rim = g.height_at(eye.x, eye.y);
        println!(
            "  {:>2}: centre {:.0},{:.0}  radius {:.1} m  water {:.1} m  rim {:.1} m  distance {:.0} m  --camera={:.0},{:.0},{:.0},{:.0},-40",
            i + 1,
            l.centre.x,
            l.centre.y,
            l.radius,
            l.level,
            g.height_at(l.centre.x + 1.4 * l.radius, l.centre.y),
            (l.centre - c).length(),
            eye.x,
            rim + 6.0,
            eye.y,
            yaw_towards(eye, l.centre)
        );
    }
}

/// Fjords: points on a drowned trough's floor (fjord weight over 0.8, 5
/// m under the sea) well inland of the coastline (land share over 0.9).
fn fjords(g: &GeneratorPipeline, c: Vec2, size: f32) {
    let f = g.fields();
    let sea = f.sea_level;
    let step = 24.0;
    let n = (0.5 * size / step) as i32;
    let mut found = Vec::new();
    for k in -n..=n {
        for i in -n..=n {
            let p = c + Vec2::new(i as f32, k as f32) * step;
            let r = f.relief.sample(p.x, p.y);
            if r.fjord > 0.8 && r.land > 0.9 && g.height_at(p.x, p.y) < sea - 5.0 {
                found.push(p);
            }
        }
    }
    found.sort_by(|a, b| (*a - c).length().total_cmp(&(*b - c).length()));
    let mut spots: Vec<Vec2> = Vec::new();
    for p in found {
        if spots.iter().all(|s| (*s - p).length() >= 600.0) {
            spots.push(p);
        }
    }
    println!(
        "{} fjords within {:.0} m of {:.0},{:.0}",
        spots.len(),
        0.5 * size,
        c.x,
        c.y
    );
    for (i, p) in spots.iter().take(12).enumerate() {
        // Look up the trough, inland: the direction whose water runs
        // farthest towards rising land.
        let land = |q: Vec2| f.relief.sample(q.x, q.y).land;
        let run = |d: Vec2| {
            if land(*p + d * 100.0) < land(*p) {
                return 0;
            }
            (1..=40)
                .take_while(|&s| {
                    let q = *p + d * (s as f32 * 10.0);
                    g.height_at(q.x, q.y) < sea
                })
                .count()
        };
        let d = (0..16)
            .map(|k| {
                let a = k as f32 * std::f32::consts::TAU / 16.0;
                Vec2::new(a.cos(), a.sin())
            })
            .max_by_key(|d| run(*d))
            .unwrap_or(Vec2::X);
        let eye = *p - d * 40.0;
        let y = (sea + 25.0).max(g.height_at(eye.x, eye.y) + 10.0);
        println!(
            "  {:>2}: {:.0},{:.0}  floor {:.1} m  distance {:.0} m  --camera={:.0},{:.0},{:.0},{:.0},-8",
            i + 1,
            p.x,
            p.y,
            g.height_at(p.x, p.y),
            (*p - c).length(),
            eye.x,
            y,
            eye.y,
            yaw_towards(eye, *p)
        );
    }
}
