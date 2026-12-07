//! `gen-stats --relief`: how hilly the world is. Samples the ground every 4
//! m over a square (default 4 km) through the generator's own queries, no
//! chunks, and prints the land and lowland shares (lowland: off the
//! relief's mountain mask), the height's standard deviation per scale band
//! (over land, the lowland and ground under 20 m), the local relief of 128
//! m blocks and the biome and landform shares.

use glam::Vec2;
use lithium_gen::GeneratorPipeline;
use rayon::prelude::*;

/// Sample spacing, metres.
const STEP: f32 = 4.0;
/// Box blur radii in samples bounding the scale bands: 4-20 m, 20-68 m,
/// 68-260 m (a box of radius r spans 8r + 4 m).
const RADII: [usize; 4] = [0, 2, 8, 32];
/// Side of a local relief block, samples (128 m).
const BLOCK: usize = 32;
/// Ground under this is low, metres.
const LOW_M: f32 = 20.0;
/// Land where the relief's mountain mask is under this is lowland (off
/// the mountains, whatever its height).
const LOWLAND_MOUNTAIN: f32 = 0.1;

/// One sample: ground height, whether water covers it and whether it
/// lies off the mountains.
#[derive(Clone, Copy)]
struct Sample {
    h: f32,
    wet: bool,
    low: bool,
}

/// Summed-area table of the heights, for box blurs.
struct Integral {
    n: usize,
    s: Vec<f64>,
}

impl Integral {
    fn new(n: usize, h: impl Fn(usize, usize) -> f32) -> Self {
        let w = n + 1;
        let mut s = vec![0f64; w * w];
        for z in 0..n {
            for x in 0..n {
                s[(z + 1) * w + x + 1] =
                    h(x, z) as f64 + s[z * w + x + 1] + s[(z + 1) * w + x] - s[z * w + x];
            }
        }
        Self { n, s }
    }

    /// Mean over the box of radius `r` samples around `(x, z)`.
    fn blur(&self, x: usize, z: usize, r: usize) -> f64 {
        let w = self.n + 1;
        let (xa, xb) = (x.saturating_sub(r), (x + r + 1).min(self.n));
        let (za, zb) = (z.saturating_sub(r), (z + r + 1).min(self.n));
        (self.s[zb * w + xb] - self.s[za * w + xb] - self.s[zb * w + xa] + self.s[za * w + xa])
            / ((xb - xa) * (zb - za)) as f64
    }
}

fn pct(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return f32::NAN;
    }
    v.sort_by(f32::total_cmp);
    v[((v.len() - 1) as f32 * p) as usize]
}

/// Sample `size_m` square metres centred on `centre` and print the
/// report, with the spawn the app picks under `ceiling`.
pub(super) fn report(
    g: &GeneratorPipeline,
    seed: u64,
    centre: Vec2,
    size_m: f32,
    ceiling: Option<f32>,
) {
    let n = (size_m / STEP) as usize;
    let x0 = centre - Vec2::splat(size_m * 0.5);
    let grid: Vec<Sample> = (0..n * n)
        .into_par_iter()
        .map(|i| {
            let p = x0 + (Vec2::new((i % n) as f32, (i / n) as f32) + 0.5) * STEP;
            let at = g.surface_at(p.x, p.y);
            Sample {
                h: at.ground,
                wet: at.water.is_some_and(|w| w > at.ground),
                low: g.terrain().fields.relief.sample(p.x, p.y).mountain < LOWLAND_MOUNTAIN,
            }
        })
        .collect();
    let at = |x: usize, z: usize| grid[z * n + x];
    let land: Vec<f32> = grid.iter().filter(|s| !s.wet).map(|s| s.h).collect();
    let share =
        |t: f32| 100.0 * land.iter().filter(|&&h| h < t).count() as f32 / land.len().max(1) as f32;
    println!(
        "relief: seed {seed}, {size_m:.0} m square at {:.0},{:.0}, {} samples every {STEP} m",
        centre.x,
        centre.y,
        n * n
    );
    println!(
        "  land {:.1} %; of land under 6 m {:.1} %, under 20 m {:.1} %, over 45 m {:.1} %, over 100 m {:.1} %; lowland (off the mountains) {:.1} %",
        100.0 * land.len() as f32 / grid.len() as f32,
        share(6.0),
        share(LOW_M),
        100.0 - share(45.0),
        100.0 - share(100.0),
        100.0 * grid.iter().filter(|s| !s.wet && s.low).count() as f32 / land.len().max(1) as f32
    );
    // Height std per scale band: the difference of two box blurs, away
    // from the square's edge.
    let ii = Integral::new(n, |x, z| at(x, z).h);
    let margin = RADII[RADII.len() - 1];
    // Over land, over the lowland (off the mountains) and over ground under
    // 20 m (the lowland metric).
    let over: [(&str, &dyn Fn(Sample) -> bool); 3] = [
        ("land", &|_| true),
        ("lowland", &|s| s.low),
        ("ground under 20 m", &|s| s.h < LOW_M),
    ];
    for (name, keep) in over {
        let mut out = Vec::new();
        for w in RADII.windows(2) {
            let (mut s1, mut s2, mut c) = (0f64, 0f64, 0f64);
            for z in (margin..n.saturating_sub(margin)).step_by(3) {
                for x in (margin..n.saturating_sub(margin)).step_by(3) {
                    let s = at(x, z);
                    if s.wet || !keep(s) {
                        continue;
                    }
                    let d = ii.blur(x, z, w[0]) - ii.blur(x, z, w[1]);
                    s1 += d;
                    s2 += d * d;
                    c += 1.0;
                }
            }
            let m = s1 / c.max(1.0);
            out.push(format!("{:.2}", (s2 / c.max(1.0) - m * m).max(0.0).sqrt()));
        }
        println!(
            "  height std by band 4-20 / 20-68 / 68-260 m over {name}: {} m",
            out.join(" / ")
        );
    }
    // Local relief: highest minus lowest dry ground per 128 m block (at
    // least 80 % dry).
    let (mut rel, mut low_rel) = (Vec::new(), Vec::new());
    let mut low_classes = [0usize; 4];
    let mut classes = [0usize; 4];
    for bz in 0..n / BLOCK {
        for bx in 0..n / BLOCK {
            let (mut lo, mut hi, mut dry, mut lowland) = (f32::INFINITY, f32::NEG_INFINITY, 0, 0);
            for z in bz * BLOCK..(bz + 1) * BLOCK {
                for x in bx * BLOCK..(bx + 1) * BLOCK {
                    let s = at(x, z);
                    if !s.wet {
                        dry += 1;
                        lowland += s.low as usize;
                        lo = lo.min(s.h);
                        hi = hi.max(s.h);
                    }
                }
            }
            if dry * 10 < BLOCK * BLOCK * 8 {
                continue;
            }
            let r = hi - lo;
            rel.push(r);
            let class = match r {
                r if r < 2.0 => 0,
                r if r < 8.0 => 1,
                r if r < 30.0 => 2,
                _ => 3,
            };
            classes[class] += 1;
            if lowland == dry {
                low_rel.push(r);
                low_classes[class] += 1;
            }
        }
    }
    let k = rel.len().max(1) as f32;
    println!(
        "  128 m blocks ({}): flat <2 m {:.1} %, gentle 2-8 m {:.1} %, hilly 8-30 m {:.1} %, steep >30 m {:.1} %; relief p50 {:.1} p90 {:.1} m",
        rel.len(),
        100.0 * classes[0] as f32 / k,
        100.0 * classes[1] as f32 / k,
        100.0 * classes[2] as f32 / k,
        100.0 * classes[3] as f32 / k,
        pct(&mut rel, 0.5),
        pct(&mut rel, 0.9)
    );
    let kl = low_rel.len().max(1) as f32;
    println!(
        "  lowland blocks ({}): flat {:.1} %, gentle {:.1} %, hilly {:.1} %, steep {:.1} %; relief p10 {:.1} p50 {:.1} p90 {:.1} m",
        low_rel.len(),
        100.0 * low_classes[0] as f32 / kl,
        100.0 * low_classes[1] as f32 / kl,
        100.0 * low_classes[2] as f32 / kl,
        100.0 * low_classes[3] as f32 / kl,
        pct(&mut low_rel, 0.1),
        pct(&mut low_rel, 0.5),
        pct(&mut low_rel, 0.9)
    );
    shares(g, &grid, n, x0);
    let (start, spawn) = (g.spawn_start(), g.spawn_point(ceiling));
    println!(
        "  spawn: start {:.0},{:.0}, landing {:.1},{:.1},{:.1}",
        start.x, start.y, spawn.x, spawn.y, spawn.z
    );
}

/// Biome and region landform shares of the dry samples (every fourth
/// sample per axis).
fn shares(g: &GeneratorPipeline, grid: &[Sample], n: usize, x0: Vec2) {
    let t = g.terrain();
    let Some(table) = t.biomes.as_deref() else {
        return;
    };
    let names = g.region_landforms();
    let mut forms = vec![0u32; names.len()];
    let mut biomes = vec![0u32; table.biomes.len()];
    let mut total = 0u32;
    for z in (0..n).step_by(4) {
        for x in (0..n).step_by(4) {
            let s = grid[z * n + x];
            if s.wet {
                continue;
            }
            let p = x0 + (Vec2::new(x as f32, z as f32) + 0.5) * STEP;
            biomes[table.at(&t.fields, p.x, p.y, s.h).a as usize] += 1;
            if let Some(f) = g.region_landform_at(p.x, p.y) {
                forms[f] += 1;
            }
            total += 1;
        }
    }
    let list: Vec<String> = table
        .biomes
        .iter()
        .zip(&biomes)
        .filter(|&(_, &c)| c > 0)
        .map(|(b, &c)| format!("{} {:.1}", b.name, 100.0 * c as f32 / total.max(1) as f32))
        .collect();
    println!("  biomes (% of land): {}", list.join(", "));
    if !names.is_empty() {
        let list: Vec<String> = names
            .iter()
            .zip(&forms)
            .map(|(n, &c)| format!("{n} {:.1}", 100.0 * c as f32 / total.max(1) as f32))
            .collect();
        println!("  landforms (% of land): {}", list.join(", "));
    }
}
