//! Rates of the random-tick sampler and the periodic stagger
//! (simulation-math §2, §3, §17).

use glam::IVec3;
use lithium_sim::RuleId;
use lithium_sim::rng::{SimRng, draw_index, phase, rule_salt, seed32, threshold};

/// Monte Carlo of the random-tick sampler: with k = 4 draws per brick per
/// tick and pass probability p, a voxel's first success comes after
/// E[T] = 1/(q p) ticks, q = 1 - (1 - 1/512)^4 (about 512/(k p)); the
/// mean is within 3 standard errors and, for p = 1, the median is 89.
#[test]
fn random_tick_rate() {
    let s = seed32(0x5EED);
    let k = 4u32;
    let q = 1.0 - (1.0 - 1.0 / 512.0f64).powi(k as i32);
    for (num, den) in [(1u64, 1u64), (1, 2)] {
        let theta = threshold(num, den);
        let p = num as f64 / den as f64;
        let n = 20_000;
        let mut times = Vec::with_capacity(n);
        for i in 0..n {
            // A different brick and voxel per sample.
            let b = IVec3::new(i as i32 % 97, i as i32 / 97, 3);
            let target = i * 37 % 512;
            let salt = rule_salt(RuleId(10));
            let mut t = 1000u64;
            loop {
                let hit = (0..k).any(|j| draw_index(s, b, t, j) == target);
                let v = b * 8 + lithium_sim::mask::coord(target).as_ivec3();
                if hit && SimRng::new(s, salt, v, t).passes(0, theta) {
                    break;
                }
                t += 1;
            }
            times.push((t - 1000 + 1) as f64);
        }
        let mean = times.iter().sum::<f64>() / n as f64;
        let want = 1.0 / (q * p);
        let sd = (1.0 - q * p).sqrt() / (q * p);
        let se = sd / (n as f64).sqrt();
        assert!(
            (mean - want).abs() < 3.0 * se,
            "p {p}: mean {mean:.2}, want {want:.2} +- {:.2}",
            3.0 * se
        );
        if num == den {
            times.sort_by(|a, b| a.total_cmp(b));
            let median = times[n / 2];
            assert!((85.0..=93.0).contains(&median), "median {median}");
        }
    }
}

/// Each brick runs a periodic rule exactly once every K ticks, and the
/// per-tick load is flat (within 4 sigma of N/K).
#[test]
fn stagger_flat() {
    let s = seed32(77);
    let salt = rule_salt(RuleId(1));
    let every = 20u16;
    let n = 10_000;
    let bricks: Vec<IVec3> = (0..n).map(|i| IVec3::new(i % 100, i / 100, -7)).collect();
    let mut per_tick = vec![0u32; every as usize];
    for b in &bricks {
        let ph = phase(s, salt, *b, every);
        let runs: Vec<u64> = (500..500 + every as u64)
            .filter(|t| (t + ph).is_multiple_of(every as u64))
            .collect();
        assert_eq!(runs.len(), 1);
        per_tick[(runs[0] - 500) as usize] += 1;
    }
    let mean = n as f64 / every as f64;
    let sigma = (n as f64 * (1.0 / every as f64) * (1.0 - 1.0 / every as f64)).sqrt();
    for c in per_tick {
        assert!((c as f64 - mean).abs() < 4.0 * sigma, "{c} vs {mean}");
    }
}
