//! The sway field: integer noise, displacement bounds and continuity,
//! settings, the ground and the swayed-voxel definition.

use glam::{IVec2, IVec3, UVec3};

use super::noise::{ONE, noise12, octave12};
use super::*;
use crate::config::{LevelConfig, WorldConfig};
use crate::testutil::mat::GRASS_BLADE;
use crate::wind::{WindField, WindSettings};
use crate::world::World;

fn windy() -> WindField {
    WindField::new(WindSettings {
        seed: 7,
        direction_deg: 30.0,
        gust: 4.0,
        turbulence: 1.5,
        ..Default::default()
    })
}

#[test]
fn integer_noise_is_bounded_and_follows_the_wind_lattice() {
    for i in 0..2000 {
        let n = noise12(9, i * 7 - 300, i * 13, (i * 37) & 4095, (i * 91) & 4095);
        assert!((-ONE..ONE).contains(&n), "{n}");
    }
    // The gust octave at a voxel column agrees with the wind's float
    // octave there (same lattice, same scroll) to within the Q12 steps.
    let w = windy();
    let p = SwayParams::new(&w, &SwaySettings::default(), 37.25);
    let mut worst = 0.0f64;
    for i in 0..500 {
        let (x, z) = (i * 37 - 4000, 900 - i * 23);
        let n = octave12(
            p.gust_seed,
            x,
            z,
            p.gust_scale as i32,
            [p.gust_cell_x, p.gust_cell_z],
            [p.gust_frac_x, p.gust_frac_z],
        ) as f64
            / ONE as f64;
        let f = w.gust_noise(
            glam::DVec3::new(x as f64 / 16.0, 0.0, z as f64 / 16.0),
            37.25,
        ) as f64;
        worst = worst.max((n - f).abs());
    }
    assert!(
        worst < 4e-3,
        "integer and float gust noise differ by {worst}"
    );
}

#[test]
fn params_are_integer_and_off_without_wind() {
    let s = SwaySettings::default();
    let on = SwayParams::new(&windy(), &s, 10.0);
    assert!(on.is_on());
    assert_eq!(on, SwayParams::new(&windy(), &s, 10.0));
    let calm = WindField::new(WindSettings::default().calm());
    assert!(!SwayParams::new(&calm, &s, 10.0).is_on());
    assert!(!SwayParams::OFF.is_on());
    let a = pack_amplitudes([-3, 127, -127, 5]);
    assert_eq!(
        (0..4).map(|k| unpack_amplitude(a, k)).collect::<Vec<_>>(),
        vec![-3, 127, -127, 5]
    );
    assert_eq!(unpack_amplitude(pack_amplitudes([-200, 0, 0, 0]), 0), -127);
}

#[test]
fn settings_round_trip_and_refuse_bad_values() {
    let s = SwaySettings::default();
    assert_eq!(SwaySettings::from_toml(&s.to_toml()).unwrap(), s);
    let mut bad = s;
    bad.blade.max_voxels = 9;
    assert!(SwaySettings::from_toml(&bad.to_toml()).is_err());
    let mut bad = s;
    bad.tree.height_m = 0.0;
    assert!(SwaySettings::from_toml(&bad.to_toml()).is_err());
    assert!(SwaySettings::from_toml("[blade]\nnope = 1").is_err());
}

/// The displacement over a 64 x 64 patch of level `lod` voxel columns at
/// height `y` above a flat ground at 0.
fn patch(p: &SwayParams, class: SwayClass, lod: u8, y: i32) -> Vec<IVec2> {
    let mut out = Vec::new();
    for z in 0..64 {
        for x in 0..64 {
            let (bx, bz) = (x >> 3, z >> 3);
            let col = SwayColumn {
                amps: p.amplitudes((bx * 8 + 4) << lod, (bz * 8 + 4) << lod, lod),
                ground: 0,
                flutter: 0,
            };
            out.push(p.displacement(class, lod, &col, y));
        }
    }
    out
}

#[test]
fn displacement_is_bounded_snapped_and_smooth() {
    let w = WindField::new(WindSettings {
        seed: 3,
        gust: 8.0,
        turbulence: 4.0,
        ..Default::default()
    });
    let s = SwaySettings::default();
    let mut smooth = s;
    smooth.blade.phase_jitter = 0.0;
    smooth.tree.phase_jitter = 0.0;
    smooth.blade.level1_phase_jitter = 0.0;
    smooth.tree.level1_phase_jitter = 0.0;
    for t in [0.0, 3.3, 100.0, 1e6] {
        let p = SwayParams::new(&w, &s, t);
        for (class, max) in [(SwayClass::Blade, 3), (SwayClass::Tree, 4)] {
            for lod in 0..2u8 {
                let lmax = (max + (1 << lod) - 1) >> lod;
                // Feet stay put in the default wind: one voxel above the
                // ground is still (except level 1's blades, which move as
                // one piece).
                let calm = SwayParams::new(&WindField::default(), &s, t);
                let rigid = class == SwayClass::Blade && lod == 1;
                assert!(
                    rigid
                        || patch(&calm, class, lod, 1)
                            .iter()
                            .all(|u| *u == IVec2::ZERO),
                    "{class:?} foot moved"
                );
                let top = patch(&p, class, lod, 400);
                assert!(top.iter().any(|u| *u != IVec2::ZERO), "{class:?} still");
                assert!(top.iter().all(|u| u.abs().max_element() <= lmax));
                // In the default wind without the per column jitter the
                // field changes by at most two voxels from a brick column
                // to the next (one from the gusts, one from the blades'
                // swing, whose phase turns over 3 m).
                let top = patch(
                    &SwayParams::new(&WindField::default(), &smooth, t),
                    class,
                    lod,
                    400,
                );
                for (i, u) in top.iter().enumerate() {
                    let (x, z) = (i % 64, i / 64);
                    for (nx, nz) in [(x + 1, z), (x, z + 1)] {
                        if nx < 64 && nz < 64 {
                            // One field per brick column: equal inside a
                            // column, close across columns.
                            let v = top[nz * 64 + nx];
                            let same_column = nx / 8 == x / 8 && nz / 8 == z / 8;
                            let limit = if same_column { 0 } else { 2 };
                            assert!(
                                (v - *u).abs().max_element() <= limit,
                                "step at {x},{z}: {u} vs {v}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn gusts_move_the_grass_downwind_on_average() {
    // A strong steady gust term (no turbulence): the mean displacement
    // points along the wind's direction or against it, never across.
    let w = WindField::new(WindSettings {
        seed: 11,
        direction_deg: 90.0,
        gust: 4.0,
        turbulence: 0.0,
        ..Default::default()
    });
    let p = SwayParams::new(&w, &SwaySettings::default(), 5.0);
    let u = patch(&p, SwayClass::Blade, 0, 30);
    assert!(u.iter().all(|u| u.x == 0), "across the wind: {u:?}");
    assert!(u.iter().any(|u| u.y != 0));
}

fn flat_world() -> World {
    let mut cfg = WorldConfig::from_levels(vec![LevelConfig {
        dims: UVec3::new(2, 2, 2),
        max_trace_distance: f32::INFINITY,
    }]);
    cfg.chunk_pool_capacity = 64;
    let mut w = crate::testutil::world(cfg);
    let mut d = Default::default();
    w.recenter_level(0, IVec3::ONE, &mut d).unwrap();
    for c in w.levels[0].window_coords().collect::<Vec<_>>() {
        let slot = w.levels[0].slot_of(c);
        w.levels[0].table[slot] = crate::ChunkRef::EMPTY;
    }
    w
}

#[test]
fn ground_skips_sway_voxels_and_unloaded_chunks() {
    let mut w = flat_world();
    let none = w.levels[0].origin.y * 64 - GROUND_NONE_DEPTH;
    assert_eq!(w.sway_ground(0, 5, 5), none);
    for y in 0..10 {
        w.set_voxel(0, IVec3::new(5, y, 5), 1).unwrap();
    }
    for y in 10..20 {
        w.set_voxel(0, IVec3::new(5, y, 5), GRASS_BLADE).unwrap();
    }
    assert_eq!(w.sway_ground(0, 5, 5), 9);
    w.set_voxel(0, IVec3::new(5, 70, 5), 2).unwrap();
    assert_eq!(w.sway_ground(0, 5, 5), 70);
    // Outside the window: none.
    assert_eq!(w.sway_ground(0, 500, 5), none);
}

#[test]
fn swayed_voxels_come_from_their_class() {
    let mut w = flat_world();
    // Ground at y = 0..4 over the window, blades of 10 voxels on every
    // other column.
    for z in 0..128 {
        for x in 0..128 {
            for y in 0..4 {
                w.set_voxel(0, IVec3::new(x, y, z), 1).unwrap();
            }
            if (x + z) % 2 == 0 {
                for y in 4..14 {
                    w.set_voxel(0, IVec3::new(x, y, z), GRASS_BLADE).unwrap();
                }
            }
        }
    }
    let p = SwayParams::new(&windy(), &SwaySettings::default(), 12.0);
    let (mut moved, mut shown) = (0, 0);
    for z in 4..44 {
        for x in 4..44 {
            for y in 0..16 {
                let v = IVec3::new(x, y, z);
                let own = w.get_voxel(0, v);
                let m = w.swayed_voxel(0, v, &p);
                assert_eq!(w.swayed_voxel(0, v, &SwayParams::OFF), own);
                if own == 1 {
                    assert_eq!(m, 1, "ground moved at {v}");
                }
                if y < 4 {
                    assert_eq!(m, own, "the ground moved at {v}");
                }
                if m == GRASS_BLADE {
                    shown += 1;
                    // The first column around v whose displacement takes a
                    // blade voxel of that column to v.
                    let n = w.sway_neighbourhood(0, &p, x >> 3, z >> 3);
                    let u = SOURCE_ORDER
                        .into_iter()
                        .find_map(|k| {
                            let u = p.displacement(SwayClass::Blade, 0, &n[k], y);
                            let s = source_of(v, u);
                            let c = IVec2::new(
                                (x >> 3) + (k % 3) as i32 - 1,
                                (z >> 3) + (k / 3) as i32 - 1,
                            );
                            (IVec2::new(s.x >> 3, s.z >> 3) == c
                                && w.get_voxel(0, s) == GRASS_BLADE)
                                .then_some(u)
                        })
                        .expect("a source");
                    moved += (u != IVec2::ZERO) as u32;
                }
            }
        }
    }
    assert!(shown > 5000 && moved > 1000, "{shown} shown, {moved} moved");
}

#[test]
fn leaves_flutter_a_voxel_in_opposite_phases() {
    let w = WindField::new(WindSettings {
        seed: 5,
        gust: 3.0,
        turbulence: 2.0,
        ..Default::default()
    });
    let s = SwaySettings::default();
    let mut seen = [false; 3];
    let mut changed = false;
    for step in 0..40 {
        let t = 7.0 + step as f64 * 0.05;
        let p = SwayParams::new(&w, &s, t);
        let next = SwayParams::new(&w, &s, t + 0.2);
        for bx in -8..8 {
            for bz in -8..8 {
                let f = p.flutter(bx, bz);
                assert!((-1..=1).contains(&f));
                seen[(f + 1) as usize] = true;
                changed |= next.flutter(bx, bz) != f;
                let col = SwayColumn {
                    amps: p.amplitudes(bx * 8 + 4, bz * 8 + 4, 0),
                    ground: 0,
                    flutter: f,
                };
                let tree = p.displacement(SwayClass::Tree, 0, &col, 300);
                let a = p.displacement(SwayClass::Flutter, 0, &col, 300);
                let b = p.displacement(SwayClass::FlutterB, 0, &col, 300);
                assert_eq!(a - tree, -(b - tree), "phases not opposite");
                assert!((a - tree).abs().max_element() <= 1);
                // Nothing at level 1, where a voxel is 25 cm.
                let col1 = SwayColumn { flutter: 0, ..col };
                assert_eq!(
                    p.displacement(SwayClass::Flutter, 1, &col1, 100),
                    p.displacement(SwayClass::Tree, 1, &col1, 100)
                );
            }
        }
    }
    assert!(seen.iter().all(|&s| s), "flutter values seen: {seen:?}");
    assert!(changed, "the flutter never moved");
    // Off: no flutter anywhere.
    let off = SwaySettings {
        flutter_voxels_per_ms: 0.0,
        ..s
    };
    let p = SwayParams::new(&w, &off, 7.0);
    assert!((-8..8).all(|bx| p.flutter(bx, 3) == 0));
}

#[test]
fn every_blade_swings_in_a_steady_breeze() {
    // No gusts and no turbulence: the swing alone moves every blade tip
    // of the default pack within one period, and neighbouring brick
    // columns are not all in step (the phase noise and jitter).
    let w = WindField::new(WindSettings {
        seed: 9,
        gust: 0.0,
        turbulence: 0.0,
        ..Default::default()
    });
    // 's swing (0.5 voxels per m/s): the default pack's calmer swing
    // (0.15) rounds to no voxel in this breeze.
    let mut s = SwaySettings::default();
    s.blade.swing_voxels_per_ms = 0.5;
    let period = s.blade.swing_period_s as f64;
    let frames: Vec<Vec<IVec2>> = (0..24)
        .map(|k| {
            let p = SwayParams::new(&w, &s, 50.0 + period * k as f64 / 24.0);
            patch(&p, SwayClass::Blade, 0, 5)
        })
        .collect();
    let mut out_of_step = 0;
    for i in (0..64 * 64).step_by(8) {
        let seen: std::collections::BTreeSet<(i32, i32)> =
            frames.iter().map(|f| (f[i].x, f[i].y)).collect();
        assert!(seen.len() >= 2, "blade column {i} never moved");
        if i % 64 + 8 < 64 && frames.iter().any(|f| f[i] != f[i + 8]) {
            out_of_step += 1;
        }
    }
    assert!(
        out_of_step > 64,
        "neighbouring columns swing in step ({out_of_step})"
    );
    // Calm air: nothing swings.
    let calm = SwayParams::new(&WindField::new(WindSettings::default().calm()), &s, 50.0);
    assert!(
        patch(&calm, SwayClass::Blade, 0, 5)
            .iter()
            .all(|u| *u == IVec2::ZERO)
    );
    // The far shimmer follows the swing: on in a breeze, off in calm air.
    assert!(SwayParams::new(&w, &s, 50.0).shimmer > 0);
    assert_eq!(calm.shimmer, 0);
}

#[test]
fn level_one_gain_moves_far_grass_a_coarse_voxel() {
    // Level 1 swing alone, level 1 voxel
    // columns of a flat meadow, a blade top 2 level 1 voxels up (a
    // quarter of a 0.5 m profile in level 0 voxels).
    let w = WindField::new(WindSettings {
        seed: 9,
        gust: 0.0,
        turbulence: 0.0,
        ..Default::default()
    });
    let mut s = SwaySettings::default();
    s.blade.swing_voxels_per_ms = 0.5; // 's swing (calmed the pack's)
    s.blade.level1_gain = 1.0;
    s.blade.level1_phase_jitter = s.blade.phase_jitter;
    s.blade.level1_height_m = s.blade.height_m;
    // Gain 1 and no jitter: level 1 takes level 0's amplitudes (the
    // jitter blends over each level's own brick columns).
    let p = SwayParams::new(
        &w,
        &SwaySettings {
            blade: SwayClassSettings {
                phase_jitter: 0.0,
                level1_phase_jitter: 0.0,
                ..s.blade
            },
            ..s
        },
        50.0,
    );
    for i in 0..500 {
        let (x, z) = (i * 37 - 4000, i * 53 - 9000);
        assert_eq!(p.amplitudes(x, z, 1), p.amplitudes(x, z, 0));
    }
    let period = s.blade.swing_period_s as f64;
    let tips = |s: &SwaySettings| -> Vec<Vec<IVec2>> {
        (0..24)
            .map(|k| {
                let p = SwayParams::new(&w, s, 50.0 + period * k as f64 / 24.0);
                patch(&p, SwayClass::Blade, 1, 2)
            })
            .collect()
    };
    // At gain 1 the swing rounds to no level 1 voxel.
    assert!(tips(&s).iter().flatten().all(|u| *u == IVec2::ZERO));
    // At gain 3 every column's tip steps a level 1 voxel within a period.
    s.blade.level1_gain = 3.0;
    s.blade.level1_phase_jitter = 0.6;
    let frames = tips(&s);
    for i in (0..64 * 64).step_by(8) {
        assert!(
            frames.iter().any(|f| f[i] != IVec2::ZERO),
            "level 1 column {i} never moved"
        );
        assert!(frames.iter().all(|f| f[i].abs().max_element() <= 2));
    }
    // A level 1 profile of one level 0 voxel moves every voxel of a
    // coarse blade as one piece, but for its foot voxel, which stays within
    // a voxel of the ground; the swing alone reaches a voxel.
    s.blade.level1_gain = 1.0;
    s.blade.level1_height_m = 0.0625;
    for k in 0..12 {
        let p = SwayParams::new(&w, &s, 50.0 + period * k as f64 / 12.0);
        let top = patch(&p, SwayClass::Blade, 1, 3);
        assert_eq!(patch(&p, SwayClass::Blade, 1, 2), top);
        let foot: Vec<IVec2> = top
            .iter()
            .map(|u| u.clamp(-IVec2::ONE, IVec2::ONE))
            .collect();
        assert_eq!(patch(&p, SwayClass::Blade, 1, 1), foot);
    }
    assert!(tips(&s).iter().flatten().any(|u| *u != IVec2::ZERO));
}

/// A SplitMix64 step (the tests' random wind states and amplitudes).
fn mix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[test]
fn every_voxel_stays_within_a_voxel_of_the_one_below() {
    // Any amplitudes, both levels, every class: the foot (one voxel above
    // the ground) moves at most a voxel and each voxel at most a voxel
    // more than the one below so adjacent voxels never separate.
    let mut rng = 0x5EED;
    for t in [0.0, 7.5, 33.3] {
        let p = SwayParams::new(&windy(), &SwaySettings::default(), t);
        for _ in 0..400 {
            let amps = mix(&mut rng) as u32;
            let ground = (mix(&mut rng) % 200) as i32 - 100;
            let col = SwayColumn {
                amps,
                ground,
                flutter: 0,
            };
            for class in [SwayClass::Blade, SwayClass::Tree] {
                for lod in 0..2u8 {
                    let mut below = IVec2::ZERO;
                    for y in ground - 3..ground + 300 {
                        let u = p.displacement(class, lod, &col, y);
                        assert!(
                            (u - below).abs().max_element() <= 1,
                            "{class:?} lod {lod} amps {amps:#x}: {below} then {u} at {}",
                            y - ground
                        );
                        below = u;
                    }
                }
            }
        }
    }
}

#[test]
fn blades_stay_whole_across_brick_column_edges() {
    // Blades on every column of a flat meadow, in random winds: each blade
    // voxel is shown exactly where its own column moves it (no gap where
    // the next column moves differently), nothing is shown twice, and a
    // blade stays connected.
    let mut w = flat_world();
    let mut rng = 0xB1ADE;
    let mut height = std::collections::BTreeMap::new();
    for z in 0..64 {
        for x in 0..64 {
            for y in 0..4 {
                w.set_voxel(0, IVec3::new(x, y, z), 1).unwrap();
            }
            let h = 2 + (mix(&mut rng) % 11) as i32;
            for y in 4..4 + h {
                w.set_voxel(0, IVec3::new(x, y, z), GRASS_BLADE).unwrap();
            }
            height.insert((x, z), h);
        }
    }
    let mut crossed = 0;
    for step in 0..12 {
        let wind = WindField::new(WindSettings {
            seed: step,
            direction_deg: (step * 37) as f32,
            gust: 2.0 + step as f32,
            turbulence: 1.0 + (step % 4) as f32,
            ..Default::default()
        });
        let p = SwayParams::new(&wind, &SwaySettings::default(), 3.0 + step as f64 * 1.7);
        // Where every blade voxel of the meadow is shown: by its own
        // column's displacement.
        let mut dest = std::collections::BTreeSet::new();
        for z in 0..64 {
            for x in 0..64 {
                let col = w.sway_column(0, &p, x >> 3, z >> 3);
                let mut below = IVec2::ZERO;
                for y in 4..4 + height[&(x, z)] {
                    let u = p.displacement(SwayClass::Blade, 0, &col, y);
                    assert!((u - below).abs().max_element() <= 1);
                    below = u;
                    crossed += ((x + u.x) >> 3 != x >> 3 || (z + u.y) >> 3 != z >> 3) as i32;
                    dest.insert((x + u.x, y, z + u.y));
                }
            }
        }
        // Exactly those voxels are solid (no gap, nothing twice).
        for z in 8..56 {
            for x in 8..56 {
                for y in 4..18 {
                    let solid = w.swayed_voxel(0, IVec3::new(x, y, z), &p) != 0;
                    assert_eq!(
                        solid,
                        dest.contains(&(x, y, z)),
                        "step {step}: voxel {x},{y},{z}"
                    );
                }
            }
        }
    }
    assert!(
        crossed > 1000,
        "only {crossed} voxels crossed a column edge"
    );
}

#[test]
fn tall_blades_stay_whole_beside_empty_bricks() {
    // Short grass everywhere and 20-voxel blades on the edge columns of
    // every third brick column, so the tall blades rise into brick layers
    // 1 and 2 where their neighbours' bricks are empty (a voxel swayed
    // into an empty brick was not shown).
    let mut w = flat_world();
    let mut height = std::collections::BTreeMap::new();
    for z in 0..64 {
        for x in 0..64 {
            for y in 0..4 {
                w.set_voxel(0, IVec3::new(x, y, z), 1).unwrap();
            }
            let edge = matches!(x % 8, 0 | 7) || matches!(z % 8, 0 | 7);
            let tall = (x / 8) % 3 == 1 && (z / 8) % 3 == 1 && edge;
            let h = if tall { 20 } else { 3 };
            for y in 4..4 + h {
                w.set_voxel(0, IVec3::new(x, y, z), GRASS_BLADE).unwrap();
            }
            height.insert((x, z), h);
        }
    }
    let empty = |w: &World, v: IVec3| {
        let (c, b) = (v >> 6i32, ((v >> 3i32) & 7).as_uvec3());
        w.brick_ref(0, c, crate::consts::brick_index(b.x, b.y, b.z))
            .kind()
            == crate::refs::BrickRefKind::Empty
    };
    let mut received = 0;
    for step in 0..12 {
        let wind = WindField::new(WindSettings {
            seed: step,
            direction_deg: (step * 41) as f32,
            gust: 3.0 + step as f32,
            turbulence: 1.0 + (step % 3) as f32,
            ..Default::default()
        });
        let p = SwayParams::new(&wind, &SwaySettings::default(), 2.0 + step as f64 * 1.3);
        let mut dest = std::collections::BTreeSet::new();
        for z in 0..64 {
            for x in 0..64 {
                let col = w.sway_column(0, &p, x >> 3, z >> 3);
                for y in 4..4 + height[&(x, z)] {
                    let u = p.displacement(SwayClass::Blade, 0, &col, y);
                    dest.insert((x + u.x, y, z + u.y));
                }
            }
        }
        for z in 8..56 {
            for x in 8..56 {
                for y in 4..26 {
                    let v = IVec3::new(x, y, z);
                    let solid = w.swayed_voxel(0, v, &p) != 0;
                    assert_eq!(
                        solid,
                        dest.contains(&(x, y, z)),
                        "step {step}: voxel {x},{y},{z}"
                    );
                    received += (solid && empty(&w, v)) as u32;
                }
            }
        }
    }
    assert!(
        received > 500,
        "only {received} blade voxels shown in empty bricks"
    );
}

#[test]
fn held_amplitudes_keep_an_offset_while_the_wind_wiggles_at_an_edge() {
    let p = SwayParams::new(&windy(), &SwaySettings::default(), 5.0);
    let col = |a: i32| SwayColumn {
        amps: pack_amplitudes([a, -a, a, 0]),
        ground: 0,
        flutter: 0,
    };
    let tip = |amps: u32| p.displacement(SwayClass::Blade, 0, &SwayColumn { amps, ..col(0) }, 20);
    // A full bend rounds 1.5 voxels (24 in Q4) up: the edge between one
    // and two voxels. The fresh amplitude wiggles around it by up to
    // 3/16 voxel each frame; the held one, once past, keeps two voxels.
    let mut held = col(30).amps;
    assert_eq!(tip(held), IVec2::new(2, -2));
    let (mut fresh_flips, mut held_flips) = (0, 0);
    let mut last = (tip(col(30).amps), tip(held));
    for k in 0..200 {
        let a = 24 + [-2, 1, -3, 2, 0, -1, 3, -2][k % 8];
        let fresh = col(a).amps;
        held = hold_amplitudes(held, fresh);
        let now = (tip(fresh), tip(held));
        fresh_flips += (now.0 != last.0) as u32;
        held_flips += (now.1 != last.1) as u32;
        last = now;
        // Never further than the dead band from the fresh amplitude.
        for i in 0..4 {
            assert!((unpack_amplitude(held, i) - unpack_amplitude(fresh, i)).abs() <= HOLD_Q4);
        }
    }
    assert!(
        fresh_flips > 50,
        "the fresh field flipped {fresh_flips} times"
    );
    assert!(held_flips <= 1, "the held field flipped {held_flips} times");
    // A swing well past the band moves it, and back again.
    held = hold_amplitudes(held, col(8).amps);
    assert_eq!(tip(held), IVec2::new(1, -1));
    held = hold_amplitudes(held, col(40).amps);
    assert_eq!(tip(held), IVec2::new(2, -2));
    // Equal fresh amplitudes hold nothing back: a still frame is fresh.
    assert_eq!(hold_amplitudes(col(13).amps, col(13).amps), col(13).amps);
    // From a calm field, a gust is followed to within the band.
    assert_eq!(hold_amplitudes(0, col(-127).amps), col(-127 + HOLD_Q4).amps);
}
