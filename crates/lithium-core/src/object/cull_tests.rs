use super::*;

struct Rng(u32);

impl Rng {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32
    }
}

fn slab(o: Vec3, d: Vec3, a: Vec3, b: Vec3) -> (f32, f32) {
    let inv = 1.0 / d;
    let (t0, t1) = ((a - o) * inv, (b - o) * inv);
    (t0.min(t1).max_element(), t0.max(t1).min_element())
}

fn random_boxes(rng: &mut Rng, n: usize, spread: Vec3) -> Vec<(Vec3, Vec3)> {
    (0..n)
        .map(|_| {
            let c = Vec3::new(rng.f(), rng.f(), rng.f()) * spread;
            let h = Vec3::new(0.1 + rng.f(), 0.1 + rng.f(), 0.1 + rng.f()) * 0.5;
            (c - h, c + h)
        })
        .collect()
}

fn random_ray(rng: &mut Rng, spread: Vec3) -> (Vec3, Vec3) {
    let o = Vec3::new(rng.f(), rng.f(), rng.f()) * spread * 1.4 - spread * 0.2;
    let d = Vec3::new(rng.f() - 0.5, rng.f() - 0.5, rng.f() - 0.5).normalize();
    (o, crate::raycast::safe_dir(d))
}

/// Every object whose box the ray crosses is tested once by the skip
/// rule (again only near a cell face), and none is left out.
#[test]
fn every_box_a_ray_crosses_is_tested() {
    let mut rng = Rng(0x1234_5678);
    for (n, spread) in [
        (40, Vec3::new(30.0, 4.0, 20.0)),
        (1000, Vec3::new(20.0, 6.0, 20.0)),
        (300, Vec3::new(200.0, 3.0, 5.0)),
    ] {
        let boxes = random_boxes(&mut rng, n, spread);
        let mut g = CullGrid::default();
        g.build(&boxes, n * 8);
        assert!(g.cells() <= CULL_MAX_CELLS);
        assert!(g.dims.max_element() <= CULL_MAX_DIM);
        let mut tested = vec![0u32; n];
        let (mut repeats, mut total) = (0usize, 0usize);
        for _ in 0..1000 {
            let (o, d) = random_ray(&mut rng, spread);
            tested.iter_mut().for_each(|t| *t = 0);
            g.walk(o, d, 0.0, 1e4, |k, (from, to), _| {
                let (a, b) = boxes[k as usize];
                let (tn, tf) = slab(o, d, a, b);
                let te = tn.max(0.0);
                if te >= from && te <= to && te <= tf {
                    tested[k as usize] += 1;
                }
                true
            });
            for (k, &(a, b)) in boxes.iter().enumerate() {
                let (tn, tf) = slab(o, d, a, b);
                let crosses = tn.max(0.0) <= tf;
                if crosses {
                    assert!(tested[k] >= 1, "box {k} of {n} not tested");
                }
                // Once per cell face within the skip margin of the box
                // entry: a ray near a cell corner crosses three.
                assert!(tested[k] <= 4, "box {k} tested {} times", tested[k]);
                repeats += tested[k].saturating_sub(1) as usize;
                total += tested[k] as usize;
            }
        }
        assert!(repeats * 50 < total, "{repeats} repeated tests of {total}");
    }
}

/// With the nearest hit lowering `t_best` the walk stops early and still
/// finds the brute-force answer: the lowest (t, index) over all objects
/// (balls inside the boxes).
#[test]
fn the_walk_finds_the_nearest_hit_like_a_loop_over_every_object() {
    let mut rng = Rng(0x0BAD_CAFE);
    let spread = Vec3::new(25.0, 8.0, 25.0);
    let boxes = random_boxes(&mut rng, 600, spread);
    let ball = |k: usize, o: Vec3, d: Vec3| -> Option<f32> {
        let (a, b) = boxes[k];
        let c = (a + b) * 0.5;
        let r = (b - a).min_element() * 0.5;
        let oc = o - c;
        let bq = oc.dot(d);
        let disc = bq * bq - (oc.dot(oc) - r * r);
        if disc < 0.0 {
            return None;
        }
        let t = -bq - disc.sqrt();
        (t >= 0.0).then_some(t)
    };
    let mut g = CullGrid::default();
    g.build(&boxes, boxes.len() * 8);
    let mut hits = 0;
    for _ in 0..3000 {
        let (o, d) = random_ray(&mut rng, spread);
        let brute = (0..boxes.len())
            .filter_map(|k| ball(k, o, d).map(|t| (t, k)))
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut best: Option<(f32, usize)> = None;
        g.walk(o, d, 0.0, 1e4, |k, (from, to), t_best| {
            let k = k as usize;
            let (tn, tf) = slab(o, d, boxes[k].0, boxes[k].1);
            let te = tn.max(0.0);
            if te < from || te > to || te > tf.min(*t_best) {
                return true;
            }
            if let Some(t) = ball(k, o, d)
                && (t < *t_best || (best.is_some_and(|b| t == b.0 && k < b.1)))
            {
                best = Some((t, k));
                *t_best = t;
            }
            true
        });
        assert_eq!(best, brute);
        hits += best.is_some() as u32;
    }
    assert!(hits > 100, "{hits} hits: the rays should meet balls");
}

#[test]
fn no_boxes_no_grid_and_one_box_one_cell() {
    let mut g = CullGrid::default();
    g.build(&[], 8);
    assert_eq!(g.dims, UVec3::ZERO);
    assert!(g.words().is_empty());
    assert_eq!(
        g.walk(Vec3::ZERO, Vec3::ONE, 0.0, 5.0, |_, _, _| panic!(
            "no cells"
        )),
        5.0
    );
    g.build(&[(Vec3::ZERO, Vec3::ONE)], 8);
    assert!(g.dims.cmpge(UVec3::ONE).all());
    assert!((0..g.cells()).all(|c| g.cell(c) == [0]));
}

/// A grid that would list more items than allowed is made coarser, down
/// to one cell listing every object once.
#[test]
fn the_item_budget_coarsens_the_grid() {
    let mut rng = Rng(99);
    let boxes = random_boxes(&mut rng, 200, Vec3::splat(10.0));
    let mut g = CullGrid::default();
    g.build(&boxes, 100_000);
    let free = g.words().len() - g.cells() - 1;
    g.build(&boxes, free / 3);
    let capped = g.words().len() - g.cells() - 1;
    assert!(capped <= free / 3, "{capped} items over {}", free / 3);
    g.build(&boxes, boxes.len());
    assert_eq!(g.words().len() - g.cells() - 1, boxes.len());
}

#[test]
fn a_flat_or_long_row_stays_within_the_caps() {
    let mut g = CullGrid::default();
    let boxes: Vec<_> = (0..4096)
        .map(|i| {
            let x = i as f32 * 50.0;
            (Vec3::new(x, 0.0, 0.0), Vec3::new(x + 1.0, 0.001, 1.0))
        })
        .collect();
    g.build(&boxes, boxes.len() * 8);
    assert!(g.dims.max_element() <= CULL_MAX_DIM);
    assert!(g.cells() <= CULL_MAX_CELLS);
    assert!((0..g.cells()).any(|c| g.cell(c).contains(&4095)));
}
