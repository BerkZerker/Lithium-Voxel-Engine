//! Save round trips, corrupt files and load atomicity.

use super::*;
use crate::Edit;
use crate::ObjectState;
use crate::config::LevelConfig;
use crate::config::WorldConfig;
use crate::object::{pack_dense, solid_sphere};
use crate::refs::ChunkRef;
use crate::testutil::mat::{DIRT, STONE};
use glam::UVec3;
use glam::Vec3;

pub(super) fn config() -> WorldConfig {
    WorldConfig::from_levels(vec![
        LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: 8.0,
        },
        LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        },
    ])
}

/// The "generator" of these tests: stone below y = 0.
pub(super) fn generated(c: IVec3) -> PackedChunk {
    if c.y < 0 {
        PackedChunk::uniform(STONE)
    } else {
        PackedChunk::empty()
    }
}

/// [`generated`] at every level, as the world's chunk base.
pub(super) struct Generated;

impl crate::ChunkBase for Generated {
    fn base_chunk(&self, _lod: u8, coord: IVec3, out: &mut PackedChunk) {
        *out = generated(coord);
    }
}

/// Fill every unloaded slot as the streamer does: level 0 from the
/// edited store if present, else generated; coarse chunks generated and
/// derived from the edited level 0 chunks under them. Installs the
/// generator as the world's chunk base first.
pub(super) fn stream(w: &mut World) {
    if !w.edited.has_chunk_base() {
        w.set_chunk_base(std::sync::Arc::new(Generated));
    }
    for li in 0..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            if w.chunk_ref(li, c) != ChunkRef::UNLOADED {
                continue;
            }
            if li > 0 {
                w.derive_coarse_now(li, c).unwrap();
            } else if w.restore_stored(li, c).is_none() {
                w.insert_packed(li, c, &generated(c)).unwrap();
            }
        }
    }
}

pub(super) fn snapshot(w: &World) -> Vec<u8> {
    let mut out = Vec::new();
    for (li, l) in w.levels.iter().enumerate() {
        let (lo, hi) = (l.origin * 64, l.max_chunk() * 64);
        for z in (lo.z..hi.z).step_by(2) {
            for y in -40..40 {
                for x in (lo.x..hi.x).step_by(2) {
                    out.push(w.get_voxel(li, IVec3::new(x, y, z)));
                }
            }
        }
    }
    out
}

#[test]
fn save_load_round_trip() {
    let dir = std::env::temp_dir().join(format!("lithium-save-{}", std::process::id()));
    let path = dir.join("world.lith");
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    w.apply_edit_propagated(&Edit::Sphere {
        center: DVec3::new(0.5, 0.0, 0.5),
        radius: 1.5,
        material: 0,
    })
    .unwrap();
    w.apply_edit_propagated(&Edit::Box {
        min: DVec3::new(-2.0, 0.0, -2.0),
        max: DVec3::new(-1.3, 2.1, -1.1),
        material: DIRT,
    })
    .unwrap();
    // One edited chunk leaves the window into the store before saving.
    let mut d = crate::RecenterDelta::default();
    w.recenter_level(0, IVec3::new(2, 0, 2), &mut d).unwrap();
    assert!(w.edited.stored_count() > 0);
    w.recenter_level(0, IVec3::ZERO, &mut d).unwrap();
    let meta = SaveMeta {
        seed: 42,
        camera_position: DVec3::new(1.0, 2.0, -3.5),
        yaw: 0.5,
        pitch: -0.25,
    };
    // The wind is a session setting: saved by name, restored on load.
    w.wind.settings.direction_deg = 112.5;
    w.wind.settings.speed = 7.25;
    w.wind.settings.seed = 99;
    // The time of day is world state: a cycle set by a command earlier in
    // the session survives the round trip.
    w.clock.step = 5000;
    w.issue(crate::CommandKind::SetTime {
        hour: crate::DayPhase::from_hours(19.5),
    })
    .unwrap();
    w.issue(crate::CommandKind::SetDayLength { seconds: 600 })
        .unwrap();
    w.clock.step = 5600;
    let saved = w.save(&path, &meta).unwrap();
    assert!(saved.chunks > 0 && saved.bricks > 0);
    stream(&mut w);
    let expected = snapshot(&w);

    let (mut w2, meta2, loaded) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(meta2, meta);
    assert_eq!(w2.wind.settings, w.wind.settings);
    assert_eq!(w2.wind.prevailing().sector, 5);
    assert_eq!(w2.clock, w.clock);
    assert!((w2.clock.hour() - 19.5 - 600.0 / 120.0 / 600.0 * 24.0).abs() < 1e-6);
    assert_eq!(loaded, saved);
    // Only level 0 chunks are saved: coarse chunks are derived from level
    // 0 when they load.
    let level0 = w.edited.live().filter(|k| k.0 == 0).count();
    assert_eq!(level0, saved.chunks);
    assert_eq!(w2.edited.stored_count(), level0);
    stream(&mut w2);
    assert_eq!(snapshot(&w2), expected);
    assert_eq!(w2.edited.stored_count(), 0);
    assert_eq!(w2.edited.live_count(), level0);
    assert_eq!(
        (w2.bricks.used(), w2.chunks.used()),
        (w.bricks.used(), w.chunks.used())
    );

    // Loading into a live world replaces its contents.
    w.apply_edit(&Edit::Sphere {
        center: DVec3::new(3.0, -1.0, 3.0),
        radius: 1.0,
        material: 0,
    })
    .unwrap();
    w.load_edits(&path).unwrap();
    stream(&mut w);
    assert_eq!(snapshot(&w), expected);

    // Mismatched config and garbage are errors, not panics.
    assert!(matches!(
        World::load(
            &path,
            WorldConfig::with_level_count(1),
            crate::testutil::palette()
        ),
        Err(SaveError::ConfigMismatch(_))
    ));
    std::fs::write(&path, b"not a save at all").unwrap();
    assert!(matches!(
        World::load(&path, config(), crate::testutil::palette()),
        Err(SaveError::BadMagic)
    ));
    let mut truncated = MAGIC.to_vec();
    truncated.extend_from_slice(&SAVE_VERSION.to_le_bytes());
    std::fs::write(&path, &truncated).unwrap();
    assert!(matches!(
        World::load(&path, config(), crate::testutil::palette()),
        Err(SaveError::Io(_))
    ));
    std::fs::remove_dir_all(&dir).ok();
}

/// A save keeps every wind setting, the weather a command set and the
/// sea; any names an older save lacks are filled from the pack on load.
#[test]
fn the_wind_and_weather_round_trip_and_missing_names_take_the_packs() {
    let dir = std::env::temp_dir().join(format!("lithium-save-wind-{}", std::process::id()));
    let path = dir.join("world.lith");
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    w.wind.settings.speed = 5.5;
    w.wind.settings.cycle.storm_every_s = 600.0;
    w.wind.settings.cycle.storm_strength = 4.5;
    w.clock.step = 7000;
    w.issue(crate::CommandKind::SetWeather(
        crate::wind::WeatherCommand {
            kind: crate::wind::WeatherKind::Storm,
            seconds: 90,
            ramp_s: 10,
        },
    ))
    .unwrap();
    assert!(w.wind.weather.is_on(7001));
    let rough = crate::sea::SeaSettings {
        height_max_m: 3.75,
        choppiness: 1.3,
        push: 0.5,
        ..Default::default()
    };
    assert_eq!(
        w.issue(crate::CommandKind::SetSea(rough)),
        Ok(crate::CommandOutcome::Sea)
    );
    assert!(
        w.issue(crate::CommandKind::SetSea(crate::sea::SeaSettings {
            height_max_m: 9.0,
            ..rough
        }))
        .is_err(),
        "out of range"
    );
    assert_eq!(w.sea, rough);
    let meta = SaveMeta {
        seed: 42,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    };
    w.save(&path, &meta).unwrap();

    let (w2, _, _) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(w2.wind, w.wind);
    assert_eq!(w2.sea, rough);

    // A save without the storm names or a weather, loaded into a world
    // whose pack has other storms.
    let mut pack = crate::wind::WindSettings::default();
    pack.cycle.storm_every_s = 300.0;
    pack.cycle.storm_strength = 3.0;
    let mut w3 = crate::testutil::world(config());
    w3.wind = crate::wind::WindField::new(pack);
    w3.sea.push = 0.25;
    w3.sea.spread = 9.0;
    let mut old = w3.read_save(&path).unwrap();
    old.sea_pairs.retain(|(n, _)| n != "push");
    old.wind_pairs
        .retain(|(n, _)| !n.starts_with("cycle_storm") && !crate::wind::Weather::is_name(n));
    w3.apply_save(old).unwrap();
    assert_eq!(w3.wind.settings.speed, 5.5, "the save's");
    assert_eq!(w3.wind.settings.cycle.storm_every_s, 300.0, "the pack's");
    assert_eq!(w3.wind.settings.cycle.storm_strength, 3.0, "the pack's");
    assert_eq!(w3.wind.weather, crate::wind::Weather::default());
    assert_eq!(
        w3.sea,
        crate::sea::SeaSettings {
            push: 0.25,
            ..rough
        },
        "the save's, and the pack's push"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn uniform_and_empty_edited_chunks_load_as_sentinels() {
    let dir = std::env::temp_dir().join(format!("lithium-save-u-{}", std::process::id()));
    let path = dir.join("world.lith");
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    // Fill a whole air chunk with dirt (collapses to a uniform
    // ChunkRef) and carve a whole stone chunk to air (EMPTY).
    w.apply_edit(&Edit::Box {
        min: (Vec3::ZERO).as_dvec3(),
        max: (Vec3::splat(4.0)).as_dvec3(),
        material: DIRT,
    })
    .unwrap();
    w.apply_edit(&Edit::Box {
        min: DVec3::new(0.0, -4.0, 0.0),
        max: DVec3::new(4.0, 0.0, 4.0),
        material: 0,
    })
    .unwrap();
    // Unpropagated edits: derive the coarse chunks as a load will.
    for li in 1..w.levels.len() {
        let coords: Vec<IVec3> = w.levels[li].window_coords().collect();
        for c in coords {
            w.derive_coarse_now(li, c).unwrap();
        }
    }
    let (filled, carved) = (IVec3::ZERO, IVec3::new(0, -1, 0));
    assert_eq!(w.chunk_ref(0, filled), ChunkRef::uniform(DIRT));
    assert_eq!(w.chunk_ref(0, carved), ChunkRef::EMPTY);
    assert_eq!(w.edited.live_count(), 2);
    let saved = w
        .save(
            &path,
            &SaveMeta {
                seed: 1,
                camera_position: DVec3::ZERO,
                yaw: 0.0,
                pitch: 0.0,
            },
        )
        .unwrap();
    assert_eq!((saved.chunks, saved.bricks), (2, 0));
    assert!(!path.with_extension("tmp").exists());

    let (mut w2, _, _) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    stream(&mut w2);
    assert_eq!(w2.chunk_ref(0, filled), ChunkRef::uniform(DIRT));
    assert_eq!(w2.chunk_ref(0, carved), ChunkRef::EMPTY);
    assert_eq!(w2.edited.live_count(), 2);
    assert_eq!(
        (w2.bricks.used(), w2.chunks.used()),
        (w.bricks.used(), w.chunks.used())
    );
    assert_eq!(snapshot(&w2), snapshot(&w));
    std::fs::remove_dir_all(&dir).ok();
}

/// One brick table with the given brick refs and no mixed bricks.
fn chunk_record(refs: &[(usize, u32)]) -> Vec<u8> {
    let mut w = Writer(Vec::new());
    let mut p = PackedChunk::empty();
    for &(i, r) in refs {
        p.data.bricks[i] = BrickRef(r);
    }
    write_bricks(&mut w, &p).unwrap();
    w.0
}

#[test]
fn corrupt_brick_refs_are_rejected_or_normalised() {
    let read = |bytes: Vec<u8>| read_bricks(&mut Reader(bytes.as_slice()), "chunk");
    // Garbage above the material byte of a uniform ref is dropped.
    let p = read(chunk_record(&[(7, 0x8012_3403)])).unwrap();
    assert_eq!(p.data.bricks[7], BrickRef::uniform(3));
    assert!(p.data.invariant_holds());
    assert!(matches!(
        read(chunk_record(&[(0, 0x8000_0000)])),
        Err(SaveError::Corrupt(_))
    ));
    assert!(matches!(
        read(chunk_record(&[(0, 5)])),
        Err(SaveError::Corrupt(_))
    ));
    let mut truncated = chunk_record(&[]);
    truncated.truncate(100);
    assert!(matches!(read(truncated), Err(SaveError::Io(_))));
}

pub(super) fn meta() -> SaveMeta {
    SaveMeta {
        seed: 1,
        camera_position: DVec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
    }
}

/// A streamed two-level world with one edit and one object, saved to a
/// fresh file in `dir`.
fn saved_world(dir: &std::path::Path) -> (World, std::path::PathBuf) {
    let path = dir.join("w.lith");
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    w.apply_edit_propagated(&Edit::Sphere {
        center: DVec3::new(1.0, 0.0, 1.0),
        radius: 1.0,
        material: 0,
    })
    .unwrap();
    w.add_object(
        &solid_sphere(0.4, STONE),
        ObjectState::at(DVec3::new(1.0, 3.0, 1.0), IVec3::ZERO),
    )
    .unwrap();
    w.save(&path, &meta()).unwrap();
    (w, path)
}

/// A save whose object has an all-air mixed brick fails to load before
/// anything changes (the world is not reset first).
#[test]
fn object_failure_leaves_world_unchanged() {
    let dir = std::env::temp_dir().join(format!("lithium-save-a-{}", std::process::id()));
    let (mut w, path) = saved_world(&dir);
    let mut bytes = std::fs::read(&path).unwrap();
    let n = bytes.len();
    // The object's last mixed brick sits just before its (empty) chunk
    // count (version 20),
    // structure page count, the (empty) contact warm starts (version 29:
    // count), the placement records (serial counter and an
    // empty count), the applied serial
    // counter, the falling foliage (version 22: serial counter, check
    // and job counts), change journal, simulation records, sections and
    // the end marker.
    let tail = 1 + 8 + 4 + 8 + 2 + 2 + 12 + 4 + 8 + 16;
    bytes[n - tail - 512..n - tail].fill(0);
    std::fs::write(&path, &bytes).unwrap();
    w.apply_edit_propagated(&Edit::Sphere {
        center: DVec3::new(-3.0, 0.0, -3.0),
        radius: 1.0,
        material: 0,
    })
    .unwrap();
    let before = (
        w.edited.live_count(),
        w.edited.stored_count(),
        w.objects.len(),
        w.bricks.used(),
        snapshot(&w),
    );
    let r = w.load_edits(&path);
    assert!(
        matches!(&r, Err(SaveError::Corrupt(m)) if m.contains("mixed brick of air")),
        "{r:?}"
    );
    let after = (
        w.edited.live_count(),
        w.edited.stored_count(),
        w.objects.len(),
        w.bricks.used(),
        snapshot(&w),
    );
    assert!(before == after, "world must be unchanged on error");
    std::fs::remove_dir_all(&dir).ok();
}

/// Chunk records with an all-air mixed brick are corrupt.
#[test]
fn mixed_brick_of_air_is_rejected() {
    let mut w = Writer(Vec::new());
    let mut p = PackedChunk::empty();
    p.data.set_brick(3, BrickRef::pool(0));
    p.mixed.push(Brick::EMPTY);
    write_bricks(&mut w, &p).unwrap();
    assert!(matches!(
        read_bricks(&mut Reader(w.0.as_slice()), "chunk"),
        Err(SaveError::Corrupt(_))
    ));
}

/// A chunk count the file cannot hold is an error, found before any
/// reservation.
#[test]
fn bogus_chunk_count_is_rejected() {
    let dir = std::env::temp_dir().join(format!("lithium-save-c-{}", std::process::id()));
    let (w, path) = saved_world(&dir);
    let mut bytes = std::fs::read(&path).unwrap();
    // The count follows the header.
    let mut header = Writer(Vec::new());
    w.write_header(&mut header, &meta(), &Default::default(), None)
        .unwrap();
    let at = header.0.len();
    bytes[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&path, &bytes).unwrap();
    let r = w.read_save(&path);
    assert!(
        matches!(&r, Err(SaveError::Corrupt(m)) if m.contains("cannot fit")),
        "{r:?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Objects that cannot fit the pools are refused before the world is
/// reset, and a save read for one layout is refused by another.
#[test]
fn objects_that_do_not_fit_are_refused_up_front() {
    let dir = std::env::temp_dir().join(format!("lithium-save-d-{}", std::process::id()));
    let (_, path) = saved_world(&dir);
    let mut small = config();
    small.brick_pool_capacity = 4;
    let mut w = crate::testutil::world(small);
    stream(&mut w);
    let used = w.bricks.used();
    let r = w.load_edits(&path);
    assert!(matches!(r, Err(SaveError::ConfigMismatch(_))), "{r:?}");
    assert_eq!(w.bricks.used(), used);

    let save = crate::testutil::world(config()).read_save(&path).unwrap();
    let mut other = crate::testutil::world(WorldConfig::with_level_count(2));
    assert!(matches!(
        other.apply_save(save),
        Err(SaveError::ConfigMismatch(_))
    ));
    std::fs::remove_dir_all(&dir).ok();
}

/// An object made by `pack_dense` survives a round trip with its shape.
#[test]
fn objects_round_trip() {
    let dir = std::env::temp_dir().join(format!("lithium-save-e-{}", std::process::id()));
    let (w, path) = saved_world(&dir);
    let extra = pack_dense(|v| if v.y < 2 { DIRT } else { 0 });
    let mut w = w;
    let id = w
        .add_object(
            &extra,
            ObjectState::at(DVec3::new(0.0, 5.0, 0.0), IVec3::ZERO),
        )
        .unwrap();
    assert!(w.objects.get(id).is_some());
    w.save(&path, &meta()).unwrap();
    let (w2, _, stats) = World::load(&path, config(), crate::testutil::palette()).unwrap();
    assert_eq!(stats.objects, 2);
    let shapes =
        |w: &World| -> Vec<u32> { w.objects.iter().map(|(_, o)| o.shape.voxel_count).collect() };
    assert_eq!(shapes(&w2), shapes(&w));
    assert_eq!(w2.state_hash(), w.state_hash());
    std::fs::remove_dir_all(&dir).ok();
}

/// Two saves of the same world are identical files, also when some of its
/// edited chunks are stored outside the window instead of live, and when
/// its objects were created in another slot order (chunks in key order,
/// objects in serial order).
#[test]
fn save_byte_identical() {
    let dir = std::env::temp_dir().join(format!("lithium-save-bytes-{}", std::process::id()));
    let meta = SaveMeta {
        seed: 9,
        camera_position: DVec3::new(1.0, 2.0, 3.0),
        yaw: 0.5,
        pitch: -0.1,
    };
    let build = |shuffle: bool| {
        let mut w = crate::testutil::world(config());
        stream(&mut w);
        for (i, c) in [Vec3::new(1.0, 0.0, 1.0), Vec3::new(-5.0, -0.5, 6.0)]
            .into_iter()
            .enumerate()
        {
            w.apply_edit_propagated(&Edit::Sphere {
                center: c.as_dvec3(),
                radius: 1.0 + i as f32 * 0.3,
                material: if i == 0 { 0 } else { DIRT },
            })
            .unwrap();
        }
        let at = |x| ObjectState::at(DVec3::new(x, 3.0, 0.0), IVec3::ZERO);
        let (s0, s1) = (w.allocate_object_serial(), w.allocate_object_serial());
        let order = if shuffle {
            [(s1, 2.0), (s0, -2.0)]
        } else {
            [(s0, -2.0), (s1, 2.0)]
        };
        for (serial, x) in order {
            w.add_object_with_serial(&solid_sphere(0.3, STONE), at(x), serial)
                .unwrap();
        }
        if shuffle {
            // Move level 0 away and back halfway: some edited chunks are
            // now stored, not live.
            let mut d = crate::RecenterDelta::default();
            w.recenter_level(0, IVec3::new(3, 0, 0), &mut d).unwrap();
            stream(&mut w);
        }
        w
    };
    let a = build(false);
    a.save(&dir.join("a1.lith"), &meta).unwrap();
    a.save(&dir.join("a2.lith"), &meta).unwrap();
    let b = build(true);
    assert!(b.edited.stored_count() > 0, "the test needs stored chunks");
    b.save(&dir.join("b.lith"), &meta).unwrap();
    let read = |n: &str| std::fs::read(dir.join(n)).unwrap();
    assert_eq!(read("a1.lith"), read("a2.lith"));
    assert_eq!(read("a1.lith"), read("b.lith"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Named sections come back byte for byte; a repeated name is refused
/// when writing.
#[test]
fn sections_round_trip() {
    let dir = std::env::temp_dir().join(format!("lithium-save-sec-{}", std::process::id()));
    let (w, path) = saved_world(&dir);
    let sections = [
        SaveSection {
            name: "lithium.entities".into(),
            bytes: (0..=255u8).collect(),
        },
        SaveSection {
            name: "game.empty".into(),
            bytes: Vec::new(),
        },
    ];
    w.save_sections(&path, &meta(), &SaveIdentity::default(), None, &sections)
        .unwrap();
    let save = w.read_save(&path).unwrap();
    assert_eq!(
        save.section("lithium.entities"),
        Some(&sections[0].bytes[..])
    );
    assert_eq!(save.section("game.empty"), Some(&[][..]));
    assert_eq!(save.section("missing"), None);
    let twice = [sections[1].clone(), sections[1].clone()];
    assert!(
        w.save_sections(&path, &meta(), &SaveIdentity::default(), None, &twice)
            .is_err()
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Edits that put back what the generator made leave nothing to save.
#[test]
fn a_restored_chunk_is_not_written() {
    let dir = std::env::temp_dir().join(format!("lithium-save-r-{}", std::process::id()));
    let path = dir.join("world.lith");
    let mut w = crate::testutil::world(config());
    stream(&mut w);
    let carve = |material| Edit::Box {
        min: DVec3::new(0.0, -4.0, 0.0),
        max: DVec3::new(4.0, 0.0, 4.0),
        material,
    };
    w.apply_edit(&carve(0)).unwrap();
    let saved = w.save(&path, &meta()).unwrap();
    assert_eq!(saved.chunks, 1, "a carved chunk differs from the generator");
    w.apply_edit(&carve(STONE)).unwrap();
    let saved = w.save(&path, &meta()).unwrap();
    assert_eq!(saved.chunks, 0, "stone again is the generator's chunk");
    std::fs::remove_dir_all(&dir).ok();
}

/// Only the current format is read.
#[test]
fn another_format_version_is_refused() {
    let dir = std::env::temp_dir().join(format!("lithium-save-v-{}", std::process::id()));
    let (_, path) = saved_world(&dir);
    let mut bytes = std::fs::read(&path).unwrap();
    for v in [SAVE_VERSION - 1, SAVE_VERSION + 1, 11] {
        bytes[8..12].copy_from_slice(&v.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        let w = crate::testutil::world(config());
        assert!(
            matches!(w.read_save(&path), Err(SaveError::UnsupportedVersion(x)) if x == v),
            "version {v}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}
