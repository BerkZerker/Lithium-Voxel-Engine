//! `gen-stats --canopy`: how closed the woods are. Grows every tree of a
//! square around the origin (or `--at`) through the generator's own
//! queries, no chunks, and prints the share of the ground under a crown
//! (leaf plates, ellipsoids, cones, caps; seen from above) inside closed
//! stands, in the open woods and where trees are sparse, then the tree
//! heights (p10, p50, p90) of the first two and of every species.

use glam::{Vec2, Vec3, Vec3Swizzles};
use lithium_gen::GeneratorPipeline;
use lithium_gen::terrain::strata::ground;
use lithium_gen::terrain::trees::Tree;

/// Cover grid cell, metres.
const CELL: f32 = 0.5;
/// Classification step, metres.
const STEP: f32 = 4.0;
/// Where the chance of a tree cell is under this the ground is "sparse".
const SPARSE: f32 = 0.2;

/// Stamp the disc of radius `r` around `(cx, cz)` into the cover grid.
fn disc(cover: &mut [bool], n: usize, lo: Vec2, c: Vec2, r: f32) {
    let (a, b) = ((c - r - lo) / CELL, (c + r - lo) / CELL);
    for z in (a.y.floor().max(0.0) as usize)..=(b.y.floor().max(0.0) as usize).min(n - 1) {
        for x in (a.x.floor().max(0.0) as usize)..=(b.x.floor().max(0.0) as usize).min(n - 1) {
            let p = lo + (Vec2::new(x as f32, z as f32) + 0.5) * CELL;
            if (p - c).length_squared() <= r * r {
                cover[z * n + x] = true;
            }
        }
    }
}

/// Stamp the rectangle `[a, b]` into the cover grid.
fn rect(cover: &mut [bool], n: usize, lo: Vec2, a: Vec2, b: Vec2) {
    let (a, b) = ((a - lo) / CELL, (b - lo) / CELL);
    for z in (a.y.floor().max(0.0) as usize)..=(b.y.floor().max(0.0) as usize).min(n - 1) {
        for x in (a.x.floor().max(0.0) as usize)..=(b.x.floor().max(0.0) as usize).min(n - 1) {
            cover[z * n + x] = true;
        }
    }
}

fn stamp(cover: &mut [bool], n: usize, lo: Vec2, t: &Tree) {
    for l in &t.leaves {
        let (a, b) = l.aabb(0.0);
        rect(cover, n, lo, a.xz(), b.xz());
    }
    for b in &t.blobs {
        disc(cover, n, lo, b.c.xz(), b.r.x.max(b.r.z));
    }
    if let Some(c) = &t.cone {
        disc(cover, n, lo, t.base.xz(), c.radius);
    }
    for d in &t.domes {
        disc(cover, n, lo, d.c.xz(), d.r);
    }
}

fn percentiles(v: &mut [f32]) -> String {
    if v.is_empty() {
        return "none".into();
    }
    v.sort_by(f32::total_cmp);
    let at = |p: f32| v[((v.len() - 1) as f32 * p) as usize];
    format!(
        "p10 {:.1} p50 {:.1} p90 {:.1} m ({} trees)",
        at(0.1),
        at(0.5),
        at(0.9),
        v.len()
    )
}

pub(super) fn report(g: &GeneratorPipeline, centre: Vec2, size_m: f32) {
    let t = g.terrain();
    let n = (size_m / CELL) as usize;
    let lo = centre - size_m / 2.0;
    // Grow in 256 m strips so the cache and the lists stay small.
    let mut cover = vec![false; n * n];
    let mut all: Vec<(Vec2, f32, u8)> = Vec::new();
    let mut strip = Vec::new();
    let mut z0 = 0.0;
    while z0 < size_m {
        let z1 = (z0 + 256.0).min(size_m);
        let a = Vec3::new(lo.x, -200.0, lo.y + z0);
        let b = Vec3::new(lo.x + size_m, 400.0, lo.y + z1);
        g.trees_in_box(a, b, &mut strip);
        for tree in &strip {
            if !tree.shrub && (z0..z1).contains(&(tree.base.z - lo.y)) {
                stamp(&mut cover, n, lo, tree);
                let top = tree.aabb().1.y - tree.base.y - 0.6;
                all.push((tree.base.xz(), top, tree.species));
            }
        }
        z0 = z1;
    }
    let names: Vec<&str> = t
        .trees
        .as_deref()
        .map(|s| s.species.iter().map(|s| s.name.as_str()).collect())
        .unwrap_or_default();
    // Classify the ground every STEP metres and total the cover per class.
    let steps = (size_m / STEP) as usize;
    let per = (STEP / CELL) as usize;
    let mut sums = [(0u64, 0u64); 3];
    let mut class = vec![3u8; steps * steps];
    for sz in 0..steps {
        for sx in 0..steps {
            let p = lo + (Vec2::new(sx as f32, sz as f32) + 0.5) * STEP;
            let (y, slope, surface) = ground(&t.fields, &t.strata, p.x, p.y);
            if slope > 0.6 || !t.strata.is_soil(surface) || g.water_at(p.x, p.y).is_some() {
                class[sz * steps + sx] = 3;
                continue;
            }
            let (open, closed, stand) = t.tree_chance_at(p.x, p.y, y);
            let chance = open + (closed - open) * stand;
            let c = if stand > 0.5 {
                0
            } else if chance >= SPARSE {
                1
            } else {
                2
            };
            class[sz * steps + sx] = c;
            let s = &mut sums[c as usize];
            for z in 0..per {
                for x in 0..per {
                    s.0 += cover[(sz * per + z) * n + sx * per + x] as u64;
                    s.1 += 1;
                }
            }
        }
    }
    let ground_total = (steps * steps * per * per) as f64;
    let unplantable = class.iter().filter(|&&c| c == 3).count() * per * per;
    println!(
        "canopy over {size_m} m around {centre} ({:.1} % of the ground is water, rock or steep and left out):",
        100.0 * unplantable as f64 / ground_total
    );
    for (name, (c, total)) in ["closed stands", "open woods", "sparse"].iter().zip(sums) {
        println!(
            "  {name:<14} {:>5.1} % under a crown, {:>5.1} % of the ground",
            100.0 * c as f64 / total.max(1) as f64,
            100.0 * total as f64 / ground_total
        );
    }
    let class_at = |p: Vec2| {
        let q = ((p - lo) / STEP).floor();
        class[(q.y as usize).min(steps - 1) * steps + (q.x as usize).min(steps - 1)]
    };
    for (k, name) in ["closed stands", "open woods"].iter().enumerate() {
        let mut v: Vec<f32> = all
            .iter()
            .filter(|(p, _, _)| class_at(*p) == k as u8)
            .map(|a| a.1)
            .collect();
        println!("  height in {name}: {}", percentiles(&mut v));
    }
    for (i, name) in names.iter().enumerate() {
        let mut v: Vec<f32> = all
            .iter()
            .filter(|a| a.2 as usize == i)
            .map(|a| a.1)
            .collect();
        if v.len() > 20 {
            let p = percentiles(&mut v);
            let (p10, p90) = (v[(v.len() - 1) / 10], v[(v.len() - 1) * 9 / 10]);
            println!("  {name:<12} {p}, p90/p10 {:.1}", p90 / p10.max(0.01));
        }
    }
}
