use super::*;

fn field(seed: u32) -> WindField {
    WindField::new(WindSettings {
        seed,
        direction_deg: 30.0,
        ..Default::default()
    })
}

#[test]
fn field_is_pure_and_seeded() {
    let p = DVec3::new(13.25, 4.0, -71.5);
    let a = field(7).sample(p, 12.5);
    assert_eq!(a, field(7).sample(p, 12.5));
    assert_ne!(a, field(8).sample(p, 12.5));
    // Horizontal without emitters, and within the amplitudes.
    assert_eq!(a.y, 0.0);
    let s = WindSettings::default();
    assert!(a.length() <= s.speed + s.gust + s.turbulence * 1.5);
}

#[test]
fn gusts_scroll_downwind() {
    let f = field(3);
    let d = f.settings.direction().as_dvec2() * f.settings.gust_speed as f64;
    for (x, z, t, tau) in [(0.0, 0.0, 0.0, 1.0), (-40.5, 9.0, 100.0, 2.5)] {
        let p = DVec3::new(x, 0.0, z);
        let q = p + DVec3::new(d.x, 0.0, d.y) * tau;
        let (a, b) = (f.gust_noise(p, t), f.gust_noise(q, t + tau));
        assert!((a - b).abs() < 1e-4, "{a} vs {b}");
    }
}

#[test]
fn precision_split_holds_after_long_runs() {
    // At 10^6 s the offset is 48,000 km: the cell-and-fraction split
    // keeps the noise as precise as at the start, so the pattern a
    // gust cell later still matches the one at time 0.
    let f = field(5);
    let t = 1.0e6;
    let d = f.settings.direction().as_dvec2() * f.settings.gust_speed as f64 * t;
    for (x, z) in [(1.0, 2.0), (-300.25, 77.5), (5000.0, -5000.0)] {
        let p = DVec3::new(x, 0.0, z);
        let q = p + DVec3::new(d.x, 0.0, d.y);
        let (a, b) = (f.gust_noise(p, 0.0), f.gust_noise(q, t));
        assert!((a - b).abs() < 1e-3, "{a} vs {b} at {x},{z}");
    }
    let o = WindField::octave_offset(DVec2::new(-0.25, 1e9 + 0.5), 320);
    assert_eq!(o.cell[0], -1);
    assert!((o.frac[0] - (1.0 - 0.25 / 320.0)).abs() < 1e-6);
    assert_eq!(o.cell[1], 3_125_000);
}

#[test]
fn noise_is_continuous_and_bounded() {
    let f = field(9);
    let mut prev = f.gust_noise(DVec3::new(0.0, 0.0, 3.0), 0.0);
    for i in 1..4000 {
        let v = f.gust_noise(DVec3::new(i as f64 * 0.01, 0.0, 3.0), 0.0);
        assert!((-1.0..1.0).contains(&v));
        assert!((v - prev).abs() < 0.01, "jump at {i}");
        prev = v;
    }
}

#[test]
fn emitter_falloff_and_envelope() {
    let mut e = WindEmitter {
        id: 1,
        kind: EmitterKind::Blast,
        centre: DVec3::new(10.0, 0.0, 0.0),
        radius: 4.0,
        strength: 8.0,
        start_step: 100,
        attack: 10,
        hold: 20,
        release: 30,
    };
    assert_eq!(e.envelope(99.0), 0.0);
    assert_eq!(e.envelope(105.0), 0.5);
    assert_eq!(e.envelope(120.0), 1.0);
    assert_eq!(e.envelope(145.0), 0.5);
    assert_eq!(e.envelope(160.0), 0.0);
    assert_eq!(e.end_step(), 160);
    // Blast points outward, zero at and beyond the radius.
    let w = e.sample(DVec3::new(12.0, 0.0, 0.0), 120.0);
    assert!(w.x > 0.0 && w.y == 0.0 && w.z == 0.0);
    let phi = |rho: f64| ((1.0 - rho * rho) * (1.0 - rho * rho)) as f32;
    assert!((w.x - 8.0 * phi(0.5)).abs() < 1e-5);
    assert_eq!(e.sample(DVec3::new(14.0, 0.0, 0.0), 120.0), Vec3::ZERO);
    // The falloff's slope vanishes at the edge.
    let near = e.sample(DVec3::new(13.999, 0.0, 0.0), 120.0).length();
    assert!(near < 1e-5);
    // Vortex is tangential, updraft vertical.
    e.kind = EmitterKind::Vortex;
    let w = e.sample(DVec3::new(12.0, 0.0, 0.0), 120.0);
    assert!(w.x.abs() < 1e-6 && w.z > 0.0);
    e.kind = EmitterKind::Updraft;
    assert!(e.sample(DVec3::new(11.0, 1.0, 0.0), 120.0).y > 0.0);
    // Emitters add to the field.
    let mut f = field(1);
    let at = DVec3::new(11.0, 0.0, 0.0);
    let (early, late) = (f.sample(at, 0.5), f.sample(at, 1.0));
    f.emitters.push(e);
    assert_eq!(f.sample(at, 0.5), early, "step 60: not started yet");
    assert!(f.sample(at, 1.0).y > late.y, "step 120: the updraft adds");
}

#[test]
fn quantised_prevailing_matches_the_sector_table() {
    let q = |deg: f32, speed: f32| {
        WindSettings {
            direction_deg: deg,
            speed,
            ..Default::default()
        }
        .prevailing()
    };
    assert_eq!(
        q(0.0, 3.0),
        PrevailingWind {
            sector: 0,
            speed_q: 12
        }
    );
    assert_eq!(
        q(11.0, 0.1),
        PrevailingWind {
            sector: 0,
            speed_q: 0
        }
    );
    assert_eq!(
        q(12.0, 2.13),
        PrevailingWind {
            sector: 1,
            speed_q: 9
        }
    );
    assert_eq!(q(-22.5, 6.0).sector, 15);
    assert_eq!(q(360.0 + 90.0, 1.0).sector, 4);
    assert_eq!(PrevailingWind::default(), q(0.0, DEFAULT_SPEED));
    // The table agrees with the presentation direction within half a
    // sector.
    for k in 0..16u8 {
        let (x, z) = PrevailingWind {
            sector: k,
            speed_q: 0,
        }
        .dir_q16();
        let d = q(k as f32 * 22.5, 0.0);
        assert_eq!(d.sector, k);
        let v = WindSettings {
            direction_deg: k as f32 * 22.5,
            ..Default::default()
        }
        .direction();
        assert!((x as f32 / 65536.0 - v.x).abs() < 1e-4);
        assert!((z as f32 / 65536.0 - v.y).abs() < 1e-4);
    }
}

#[test]
fn settings_round_trip_by_name() {
    let s = WindSettings {
        seed: 77,
        direction_deg: 123.5,
        speed: 5.0,
        ..Default::default()
    };
    let mut t = WindSettings::default();
    for (name, value) in s.to_pairs() {
        t.set(name, value).unwrap();
    }
    assert_eq!(s, t);
    assert_eq!(
        t.set("nope", 1.0),
        Err(WindSettingError::Unknown("nope".into()))
    );
    assert!(t.set("speed", -1.0).is_err());
    assert!(t.set("gust_scale_m", 0.0).is_err());
    assert!(t.set("direction_deg", f64::NAN).is_err());
    assert_eq!(WindSettings::NAMES.len(), s.to_pairs().len());
    assert_eq!(s.turbulence_cell_voxels() % 2, 0);
    assert_eq!(WindSettings::default().gust_cell_voxels(), 320);
    assert_eq!(WindSettings::default().turbulence_cell_voxels(), 32);
}

#[test]
fn the_sea_follows_the_storms_not_the_slow_cycle() {
    // A storm's sea fell to half its height in the cycle's lulls.
    let w = WindField::new(WindSettings {
        speed: 3.0,
        cycle: cycle::WindCycle {
            period_s: 40.0,
            strength: 0.45,
            storm_every_s: 600.0,
            storm_s: 120.0,
            storm_strength: 4.5,
            ..Default::default()
        },
        ..Default::default()
    });
    let (start, end) = w
        .settings
        .cycle
        .storm_spell(w.settings.seed, 0)
        .expect("storms on");
    let mid = (start + end) as f64 / 2.0 / crate::clock::STEPS_PER_SECOND as f64;
    let (mut lull, mut gust) = (f32::INFINITY, 0.0f32);
    for i in -50..50 {
        let t = mid + f64::from(i) * 0.5;
        assert!(
            (w.sea_speed(t) - 13.5).abs() < 1e-4,
            "{t}: {}",
            w.sea_speed(t)
        );
        lull = lull.min(w.now(t).speed);
        gust = gust.max(w.now(t).speed);
    }
    assert!(gust - lull > 1.0, "the cycle moves the wind: {lull}-{gust}");
}
