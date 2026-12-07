//! The sea's fields against the plain sum of its modes, and what the
//! simulation relies on: flat when calm, the right height, travelling
//! with the wind, the same at the hour and on every machine.

use std::f64::consts::TAU;

use super::*;
use crate::clock::STEPS_PER_SECOND;
use crate::wind::{WindField, WindSettings};

const PERIOD_STEPS: u64 = SEA_PERIOD_S as u64 * STEPS_PER_SECOND as u64;

fn storm() -> SeaParams {
    SeaParams {
        height_m: 1.5,
        swell: 0.8,
        ..SeaParams::default()
    }
}

fn sea_of(params: &SeaParams, step: u64) -> Sea {
    let mut sea = Sea::default();
    sea.prepare_for(params, step);
    sea
}

/// The sea at a point by the definition: every mode's two plane waves
/// summed in `f64`. Height, velocity `(x, y, z)` (`y` the height's
/// rate).
fn direct(sea: &Sea, x: f64, z: f64, step: u64) -> (f64, [f64; 3]) {
    let (mut h, mut v) = (0.0, [0.0; 3]);
    for (side, modes) in sea.cascades() {
        let dk = TAU / side as f64;
        for m in modes {
            let signed = |b: u16| if b >= 64 { b as f64 - 128.0 } else { b as f64 };
            let at = dk * (signed(m.bin.0) * x + signed(m.bin.1) * z);
            let wt = TAU * ((m.cycles as u64 * (step % PERIOD_STEPS)) % PERIOD_STEPS) as f64
                / PERIOD_STEPS as f64;
            let wave = |a: [f32; 2], th: f64| {
                let (a0, a1) = (a[0] as f64, a[1] as f64);
                let (c, s) = (libm::cos(th), libm::sin(th));
                [a0 * c - a1 * s, a0 * s + a1 * c]
            };
            let (p, q) = (wave(m.along, at - wt), wave(m.against, at + wt));
            let w = m.omega as f64;
            h += p[0] + q[0];
            v[0] += w * m.dir[0] as f64 * (p[0] - q[0]);
            v[1] += w * (p[1] - q[1]);
            v[2] += w * m.dir[1] as f64 * (p[0] - q[0]);
        }
    }
    (h, v)
}

#[test]
fn a_calm_sea_is_flat_and_has_no_modes() {
    let sea = sea_of(&SeaParams::default(), 7);
    assert!(sea.is_flat());
    assert_eq!(sea.sample(3.0, -8.0), SeaSample::default());
    assert_eq!(Sea::default().sample(3.0, -8.0), SeaSample::default());
}

/// Root mean square of `f` over points scattered across the tiles.
fn rms(f: impl Fn(f64, f64) -> f64) -> f64 {
    let n = 400;
    let sum: f64 = (0..n)
        .map(|i| {
            let v = f(i as f64 * 7.31 - 900.0, i as f64 * -3.77 + 123.4);
            v * v
        })
        .sum();
    (sum / n as f64).sqrt()
}

#[test]
fn the_fields_are_the_sum_of_the_modes() {
    let step = Sea::hold_of(1234);
    let sea = sea_of(&storm(), step);
    // On a texel of both cascades the transform is the sum itself.
    let (s, (h, v)) = (sea.sample(0.0, 0.0), direct(&sea, 0.0, 0.0, step));
    assert!((s.height as f64 - h).abs() < 1e-5, "{} {h}", s.height);
    for (a, b) in s.velocity.to_array().into_iter().zip(v) {
        assert!((a as f64 - b).abs() < 1e-5, "{:?} {v:?}", s.velocity);
    }
    // Between texels the cubic holds it: a 0.37 m sea to half a
    // centimetre, its 1 m/s velocity to 2 cm/s.
    let height = rms(|x, z| direct(&sea, x, z, step).0);
    let off = rms(|x, z| sea.sample(x, z).height as f64 - direct(&sea, x, z, step).0);
    assert!((0.3..0.45).contains(&height), "height {height}");
    assert!(off < 0.006, "height off by {off}");
    let off = rms(|x, z| {
        let (s, v) = (sea.sample(x, z).velocity, direct(&sea, x, z, step).1);
        let d = [s.x as f64 - v[0], s.y as f64 - v[1], s.z as f64 - v[2]];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    });
    assert!(off < 0.02, "velocity off by {off}");
    // The slope is the height's.
    let e = 0.01;
    let off = rms(|x, z| {
        let rise = sea.sample(x + e, z).height - sea.sample(x - e, z).height;
        (sea.sample(x, z).slope[0] - rise / (2.0 * e as f32)) as f64
    });
    assert!(off < 2e-3, "slope along x off by {off}");
    let off = rms(|x, z| {
        let rise = sea.sample(x, z + e).height - sea.sample(x, z - e).height;
        (sea.sample(x, z).slope[1] - rise / (2.0 * e as f32)) as f64
    });
    assert!(off < 2e-3, "slope along z off by {off}");
}

#[test]
fn a_hold_serves_its_steps_and_is_a_function_of_the_step() {
    let mid = Sea::hold_of(1234);
    assert_eq!(
        (mid, Sea::hold_of(mid - 3), Sea::hold_of(mid + 2)),
        (1233, 1233, 1233)
    );
    assert_eq!(Sea::hold_of(mid + 3), mid + SEA_HOLD_STEPS);
    let mut used = sea_of(&SeaParams::default(), 5);
    used.prepare_for(&storm(), 99_999);
    for step in [mid - 3, mid - 1, mid, mid + 2] {
        let sea = sea_of(&storm(), step);
        let here = rms(|x, z| sea.sample(x, z).height as f64 - direct(&sea, x, z, step).0);
        assert!(here < 0.006, "step {step}: off by {here}");
        if step != mid {
            let held = rms(|x, z| sea.sample(x, z).height as f64 - direct(&sea, x, z, mid).0);
            assert!(held > here, "step {step}: the height moved with the step");
        }
        // Whatever the sea held before.
        used.prepare_for(&storm(), step);
        assert_eq!(used.sample(12.5, 40.25), sea.sample(12.5, 40.25));
    }
}

#[test]
fn the_sea_repeats_at_the_hour() {
    let sea = sea_of(&storm(), 1234);
    let here = sea.sample(12.5, 40.25);
    assert_eq!(
        sea_of(&storm(), 1234 + PERIOD_STEPS).sample(12.5, 40.25),
        here,
        "the hour wraps exactly"
    );
    assert_ne!(sea_of(&storm(), 1235).sample(12.5, 40.25), here);
    assert_ne!(sea_of(&storm(), 1240).sample(12.5, 40.25), here);
}

/// A swell alone, travelling along `wind`.
fn swell(wind: [f32; 2]) -> SeaParams {
    SeaParams {
        height_m: 1.5,
        swell: 1.0,
        wind,
        ..SeaParams::default()
    }
}

#[test]
fn the_waves_travel_with_the_wind() {
    // A 1.5 m swell peaks at 30 m waves, whose crests run 6.8 m/s.
    for wind in [[1.0, 0.0], [-1.0, 0.0], [0.6, -0.8]] {
        let p = swell(wind);
        let (now, later) = (sea_of(&p, 3), sea_of(&p, 3 + 2 * STEPS_PER_SECOND as u64));
        let line = |sea: &Sea, i: i32| {
            sea.sample(i as f64 * wind[0] as f64, i as f64 * wind[1] as f64)
                .height as f64
        };
        // How far along the wind the sea of two seconds on matches best.
        let moved = (-40..=40)
            .map(|d| {
                (
                    d,
                    (0..600)
                        .map(|i| line(&now, i) * line(&later, i + d))
                        .sum::<f64>(),
                )
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(d, _)| d);
        assert!(
            matches!(moved, Some(10..=17)),
            "{wind:?}: moved {moved:?} m"
        );
    }
}

#[test]
fn the_water_moves_with_its_waves() {
    let p = swell([0.6, 0.8]);
    let sea = sea_of(&p, 9);
    // Forward on a crest, back in a trough.
    let (mut hu, mut hh, mut uu) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..400 {
        let s = sea.sample(i as f64 * 7.31, i as f64 * -3.77);
        let (h, u) = (
            s.height as f64,
            (s.velocity.x * 0.6 + s.velocity.z * 0.8) as f64,
        );
        (hu, hh, uu) = (hu + h * u, hh + h * h, uu + u * u);
    }
    let together = hu / (hh * uu).sqrt();
    assert!(together > 0.9, "height and drift together {together}");
    // The surface rises at the velocity's `y`: the height a hold on less
    // the height a hold back.
    let (before, after) = (
        sea_of(&p, 9 - SEA_HOLD_STEPS),
        sea_of(&p, 9 + SEA_HOLD_STEPS),
    );
    let dt = 2.0 * SEA_HOLD_STEPS as f64 / STEPS_PER_SECOND as f64;
    let rate = rms(|x, z| sea.sample(x, z).velocity.y as f64);
    let off = rms(|x, z| {
        let rise = (after.sample(x, z).height - before.sample(x, z).height) as f64;
        sea.sample(x, z).velocity.y as f64 - rise / dt
    });
    assert!(rate > 0.3 && off < 0.03 * rate, "rate {rate} off by {off}");
}

#[test]
fn the_wind_and_its_storms_raise_the_sea() {
    let settings = SeaSettings {
        height_per_ms: 0.03,
        height_power: 1.5,
        height_max_m: 1.25,
        swell: 0.5,
        ..SeaSettings::default()
    };
    assert!(settings.check().is_ok() && SeaSettings::default().check().is_ok());
    let tall = SeaSettings {
        height_max_m: 9.0,
        ..settings
    };
    assert!(tall.check().unwrap_err().contains("height_max_m"));
    assert_eq!(settings.height_m(0.0), 0.0);
    assert!((settings.height_m(4.0) - 0.24).abs() < 1e-6);
    assert_eq!(settings.height_m(40.0), 1.25);

    let mut wind = WindField::new(WindSettings {
        direction_deg: 90.0,
        speed: 3.0,
        ..WindSettings::default()
    });
    wind.settings.cycle.strength = 0.5;
    wind.settings.cycle.veer_deg = 40.0;
    wind.settings.cycle.storm_every_s = 600.0;
    wind.settings.cycle.storm_s = 120.0;
    wind.settings.cycle.storm_strength = 4.5;
    let (start, end) = (wind.settings.cycle)
        .storm_spell(wind.settings.seed, 0)
        .expect("storms blow");
    // Between storms: the settings' wind, whatever the cycle's lull or
    // veer; at a storm's height: 4.5 times it.
    let calm = settings.params(&wind, end + 1);
    assert_eq!(calm.height_m, settings.height_m(3.0));
    assert!(calm.wind[0].abs() < 1e-6 && (calm.wind[1] - 1.0).abs() < 1e-6);
    assert_eq!(calm.swell, 0.5);
    let high = settings.params(&wind, (start + end) / 2);
    assert_eq!(high.height_m, settings.height_m(13.5));
    // The sea prepared from the wind is that sea, at the hold's middle.
    let step = (start + end) / 2 + 1;
    let mut sea = Sea::default();
    sea.prepare(&settings, &wind, step);
    assert_eq!(*sea.params(), settings.params(&wind, Sea::hold_of(step)));
    assert_eq!(
        sea.sample(5.0, 9.0),
        sea_of(&settings.params(&wind, Sea::hold_of(step)), step).sample(5.0, 9.0)
    );
    // No wind, no sea.
    wind.settings.speed = 0.0;
    sea.prepare(&settings, &wind, step);
    assert!(sea.is_flat());
}

/// The bits of a sample: height, velocity, slope.
fn bits(s: SeaSample) -> [u32; 6] {
    let v = s.velocity;
    [s.height, v.x, v.y, v.z, s.slope[0], s.slope[1]].map(f32::to_bits)
}

/// A storm rising over a pack's sea: the wind's schedule, the height's
/// power and the spectrum all enter.
fn rising() -> (SeaSettings, WindField, u64) {
    let settings = SeaSettings {
        height_per_ms: 0.03,
        height_power: 1.5,
        height_max_m: 3.0,
        swell: 0.6,
        ..SeaSettings::default()
    };
    let mut wind = WindField::new(WindSettings {
        seed: 77,
        direction_deg: 205.0,
        speed: 3.0,
        ..WindSettings::default()
    });
    wind.settings.cycle.storm_every_s = 600.0;
    wind.settings.cycle.storm_strength = 4.5;
    let (start, _) = (wind.settings.cycle)
        .storm_spell(77, 0)
        .expect("storms blow");
    (settings, wind, start + 8 * STEPS_PER_SECOND as u64 + 1)
}

/// These are the bits on every machine (pinned on Apple silicon; an x86
/// build must print the same).
#[test]
fn the_sea_is_the_same_bits_on_every_machine() {
    let sea = sea_of(&storm(), 123_457);
    let got =
        [(0.0, 0.0), (12.5, 40.25), (-3071.875, 9000.0625)].map(|(x, z)| bits(sea.sample(x, z)));
    let pinned: [[u32; 6]; 3] = [
        [
            0x3df5_f116,
            0x3ed0_b520,
            0xbf6a_a7f9,
            0xbd39_7df4,
            0x3e70_464d,
            0x3c60_d0b0,
        ],
        [
            0x3e98_45d8,
            0x3f00_8723,
            0x3fa7_bb77,
            0xbe28_bf07,
            0xbe8d_3397,
            0xbc50_05d3,
        ],
        [
            0x3e5a_345a,
            0xbd94_fca0,
            0xbede_afc5,
            0x3e75_d275,
            0x3df6_e521,
            0x3b71_ea20,
        ],
    ];
    assert_eq!(got, pinned, "{got:#x?}");
    let (settings, wind, step) = rising();
    let mut sea = Sea::default();
    sea.prepare(&settings, &wind, step);
    let got = (
        sea.params().height_m.to_bits(),
        bits(sea.sample(-17.3, 250.9)),
    );
    let pinned: (u32, [u32; 6]) = (
        0x3ea3_d70a,
        [
            0x3bd3_821e,
            0x3ba3_4b6e,
            0x3ea6_f065,
            0x3e06_d6b9,
            0x3dd6_a7de,
            0x3d99_ae1c,
        ],
    );
    assert_eq!(got, pinned, "{got:#x?}");
}

/// `cargo test --release -p lithium-core sea::tests::timing -- --ignored
/// --nocapture`: what a change of sea, a hold's fields and a sample
/// cost.
#[test]
#[ignore = "prints timings"]
fn timing() {
    let mut sea = Sea::default();
    let t = std::time::Instant::now();
    for i in 0..20 {
        let height_m = 1.0 + i as f32 * 0.01;
        sea.prepare_for(
            &SeaParams {
                height_m,
                ..storm()
            },
            0,
        );
    }
    let set = t.elapsed().as_secs_f64() * 1e3 / 20.0;
    let modes: Vec<usize> = sea.cascades().map(|(_, m)| m.len()).collect();
    let p = *sea.params();
    let t = std::time::Instant::now();
    for hold in 1..=200 {
        sea.prepare_for(&p, hold * SEA_HOLD_STEPS);
    }
    let prepare = t.elapsed().as_secs_f64() * 1e3 / 200.0;
    let t = std::time::Instant::now();
    let mut sum = 0.0;
    for i in 0..100_000 {
        sum += sea.sample(i as f64 * 0.37, i as f64 * -0.11).height;
    }
    let sample = t.elapsed().as_secs_f64() * 1e9 / 100_000.0;
    println!(
        "modes {modes:?}  a new sea {set:.3} ms  a hold {prepare:.3} ms  a sample {sample:.0} ns  ({sum})"
    );
}

/// The surface over a point is the fields' at the point the choppiness
/// displaces onto it: `displaced(x0 + l D(x0))` is `sample(x0)`, as far
/// as one fixed-point step finds `x0` again (a wrong sign would miss by
/// the whole displacement); crests keep their height and troughs widen.
#[test]
fn the_displaced_surface_leans_its_crests_in() {
    let params = SeaParams {
        choppiness: 1.0,
        ..storm()
    };
    let sea = sea_of(&params, 240);
    let round = sea_of(&storm_round(), 240);
    let (mut worst, mut moved) = (0.0f32, 0.0f32);
    let (mut over, mut over_round, mut top, mut top_round) = (0, 0, 0.0f32, 0.0f32);
    for i in 0..4000 {
        let (x0, z0) = (i as f64 * 0.173, i as f64 * 0.071);
        let (s, d) = sea.read(x0, z0, [1.0, 1.0]);
        let got = sea.displaced(x0 + d[0] as f64, z0 + d[1] as f64, [1.0, 1.0]);
        worst = worst.max((got.height - s.height).abs());
        moved = moved.max(d[0].hypot(d[1]));
        let (a, b) = (
            sea.displaced(x0, z0, [1.0, 1.0]).height,
            round.displaced(x0, z0, [1.0, 1.0]).height,
        );
        assert_eq!(b, round.sample(x0, z0).height);
        over += (a > 0.0) as u32;
        over_round += (b > 0.0) as u32;
        top = top.max(a);
        top_round = top_round.max(b);
    }
    // The storm's steepest crests move over a metre; one step (the
    // renderer's, so a float sits on the drawn surface) lands back within
    // a quarter of that, in height.
    assert!(moved > 0.3, "moved {moved}");
    assert!(worst < 0.25 * moved, "off by {worst} of {moved}");
    // Narrow crests, broad troughs: less of the sea stands over its rest
    // level, and its crests are no lower.
    assert!(over * 100 < over_round * 97, "{over} of {over_round}");
    assert!(top > 0.9 * top_round, "{top} against {top_round}");
}

/// [`storm`] without choppiness.
fn storm_round() -> SeaParams {
    SeaParams {
        choppiness: 0.0,
        ..storm()
    }
}
