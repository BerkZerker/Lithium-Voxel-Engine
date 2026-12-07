//! Tuning aids for the region layer (ignored tests).

/// Cost of a height sample with and without the layer, ns (tuning
/// aid: `cargo test --release -p lithium-gen region_layer_cost --
/// --ignored --nocapture`; the relief stage samples every fourth
/// voxel column of a chunk column).
#[test]
#[ignore]
fn region_layer_cost() {
    let g = crate::testutil::tuning_pipeline(1);
    let f = &g.terrain().fields;
    let l = f.landforms.as_ref().expect("landforms");
    let pts: Vec<(f32, f32)> = (0..250_000)
        .map(|i| {
            (
                (i % 500) as f32 * 3.1 - 700.0,
                (i / 500) as f32 * 3.1 - 900.0,
            )
        })
        .collect();
    let time = |name: &str, h: &dyn Fn(f32, f32) -> f32| {
        let mut best = f64::INFINITY;
        let mut sum = 0.0;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            for &(x, z) in &pts {
                sum += h(x, z) as f64;
            }
            best = best.min(t.elapsed().as_secs_f64() * 1e9 / pts.len() as f64);
        }
        println!("{name:<24} {best:7.1} ns per sample ({sum:.0})");
    };
    time("relief (own swell)", &|x, z| f.relief.height(x, z));
    time("relief frame", &|x, z| f.relief.frame_height(x, z));
    time("relief with layer", &|x, z| {
        l.relief_height(&f.relief, x, z)
    });
    time("layer weights", &|x, z| {
        l.region_weights(&f.relief, x, z).expect("layer").forms[0]
    });
    time("Fields::height", &|x, z| f.height(x, z));
}

/// The layer's height per dominant landform over 4 km around the
/// origin (tuning aid: `cargo test -p lithium-gen region_layer_report
/// -- --ignored --nocapture`).
#[test]
#[ignore]
fn region_layer_report() {
    let g = crate::testutil::tuning_pipeline(1);
    let f = &g.terrain().fields;
    let l = f.landforms.as_ref().expect("landforms");
    let names = g.region_landforms().to_vec();
    let mut stats = vec![(0usize, 0f64, 0f64, f32::INFINITY, f32::NEG_INFINITY); names.len()];
    for i in 0..200 {
        for k in 0..200 {
            let (x, z) = (i as f32 * 20.0 - 2000.0, k as f32 * 20.0 - 2000.0);
            let Some(form) = g.region_landform_at(x, z) else {
                continue;
            };
            let d = l.relief_height(&f.relief, x, z) - f.relief.frame_height(x, z);
            let s = &mut stats[form];
            s.0 += 1;
            s.1 += d as f64;
            s.2 += (d * d) as f64;
            s.3 = s.3.min(d);
            s.4 = s.4.max(d);
        }
    }
    for (n, s) in names.iter().zip(&stats) {
        let m = s.1 / s.0.max(1) as f64;
        let sd = (s.2 / s.0.max(1) as f64 - m * m).max(0.0).sqrt();
        println!(
            "{n:<10} {:>6} samples: layer mean {m:6.2} std {sd:6.2} min {:6.2} max {:6.2} m",
            s.0, s.3, s.4
        );
    }
}
