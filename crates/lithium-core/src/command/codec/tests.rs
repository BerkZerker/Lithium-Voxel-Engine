//! Recording round trips.

use super::*;
use crate::Edit;
use crate::brick::Brick;
use crate::command::{
    BrickPatch, BrickValue, ChunkPatch, CommandKind, CutCommand, FixedEdit, FixedState,
    ObjectRecord, Restore, SpawnCommand, SpawnShape,
};
use crate::object::solid_sphere;
use crate::testutil::mat::STONE;
use glam::IVec3;
use glam::Vec3;

#[test]
fn recordings_round_trip() {
    let edit = FixedEdit::from_edit(&Edit::Cylinder {
        center: DVec3::new(1.0, -2.0, 3.5),
        axis: Vec3::new(0.0, 0.6, 0.8),
        radius: 0.7,
        half_height: 1.5,
        material: STONE,
    });
    let state = FixedState::from_state(&crate::ObjectState::at(DVec3::ONE, IVec3::ONE));
    let mut mixed = Brick::EMPTY;
    mixed.set(1, 2, 3, STONE);
    let restore = Restore {
        bricks: vec![
            BrickPatch {
                level: 0,
                chunk: IVec3::new(-1, 0, 2),
                brick: 77,
                value: BrickValue::Mixed(Box::new(mixed)),
                structure: Some(Box::new(std::array::from_fn(|i| (i % 7) as u8))),
                wear: vec![crate::destruct::WearEntry {
                    voxel: IVec3::new(300, 0, 0),
                    wear: 12,
                    due: 1234,
                    fade: 40,
                }],
            },
            BrickPatch {
                level: 1,
                chunk: IVec3::ZERO,
                brick: 3,
                value: BrickValue::Uniform(STONE),
                structure: None,
                wear: Vec::new(),
            },
        ],
        chunks: vec![ChunkPatch {
            level: 2,
            coord: IVec3::new(4, -1, 0),
            packed: None,
        }],
        remove: vec![3, 9],
        create: vec![ObjectRecord {
            serial: 4,
            packed: solid_sphere(0.3, STONE),
            state,
        }],
        placements: vec![
            crate::place::PlacementPatch {
                serial: 5,
                record: None,
            },
            crate::place::PlacementPatch {
                serial: 6,
                record: Some(crate::place::PlacementRecord {
                    serial: 6,
                    pattern: 2,
                    anchor: glam::I64Vec3::new(-1 << 40, 77, 3),
                    yaw: 12345,
                    extent: [3, -1, 9],
                    materials: [STONE, 0, 7, 255],
                    seed: 0xABCD,
                    overlap: crate::place::Overlap::FillAir,
                    pieces: 17,
                }),
            },
        ],
        foliage: vec![
            crate::foliage::FoliagePatch {
                serial: 4,
                job: None,
            },
            crate::foliage::FoliagePatch {
                serial: 5,
                job: Some(crate::foliage::FallJob {
                    serial: 5,
                    per_tick: 3,
                    voxels: vec![IVec3::new(-1, 2, 1 << 20), IVec3::new(4, -5, 6)],
                }),
            },
        ],
    };
    let kinds = vec![
        CommandKind::Edit(edit),
        CommandKind::Cut(CutCommand {
            region: edit,
            serial: 12,
            velocity: IVec3::new(1, -2, 3),
            angular_velocity: IVec3::new(-4, 5, 6),
        }),
        CommandKind::Spawn(SpawnCommand {
            serial: 13,
            shape: SpawnShape::Ball {
                radius: 2048,
                material: STONE,
            },
            state,
        }),
        CommandKind::Spawn(SpawnCommand {
            serial: 14,
            shape: SpawnShape::Voxels(Box::new(solid_sphere(0.2, STONE))),
            state,
        }),
        CommandKind::CheckFoliage(crate::foliage::FoliageCheck {
            min: IVec3::new(-9, 0, 1 << 20),
            max: IVec3::new(-2, 255, (1 << 20) + 3),
        }),
        CommandKind::Stamp {
            serial: 13,
            pose: state.pose,
        },
        CommandKind::Despawn { serial: 14 },
        CommandKind::Shed { serial: 15 },
        CommandKind::Restore(Box::new(restore)),
        CommandKind::Gust(crate::command::GustCommand {
            kind: crate::command::GustKind::Directional(IVec3::new(4096, 0, -4096)),
            centre: glam::I64Vec3::new(-40960, 8192, 123),
            radius: 6 * 4096,
            strength: 12 * 4096,
            attack: 30,
            hold: 60,
            release: 120,
        }),
        CommandKind::Custom(crate::command::CustomCommand {
            kind: 3,
            payload: vec![1, 2, 3, 250],
        }),
        CommandKind::SetTime {
            hour: crate::clock::DayPhase::from_hours(18.25),
        },
        CommandKind::SetDayLength { seconds: 0 },
        CommandKind::SetWeather(crate::wind::WeatherCommand {
            kind: crate::wind::WeatherKind::Clear,
            seconds: 3600,
            ramp_s: 30,
        }),
        CommandKind::SetSea(crate::sea::SeaSettings {
            height_max_m: 3.75,
            height_power: 2.17,
            swell: 0.8,
            push: 0.5,
            ..Default::default()
        }),
        CommandKind::Place(crate::place::PlaceCommand {
            pattern: 1,
            anchor: glam::I64Vec3::new(5 << 30, -129, -1),
            yaw: 65535,
            extent: [4, 2, 0],
            materials: [STONE, 3, 0, 0],
            seed: 7,
            overlap: crate::place::Overlap::Overwrite,
            serial: 99,
        }),
        CommandKind::RemovePiece(crate::place::RemovePiece {
            voxel: IVec3::new(-3, 40, 1 << 20),
        }),
        CommandKind::CheckLoad(crate::destruct::LoadCheck {
            min: IVec3::new(-9, 0, 1 << 20),
            max: IVec3::new(-2, 255, (1 << 20) + 3),
        }),
    ];
    // A digging tool's event and a blast's (broken voxels as particles
    // and as chunks, with and without debris serials).
    let mut kinds = kinds;
    let pick =
        crate::testutil::tools::pickaxe().command(IVec3::new(3, -7, 1 << 20), Vec3::NEG_Y, 0.6, 77);
    kinds.push(CommandKind::Destroy(pick));
    let blast = crate::testutil::tools::blast()
        .command(IVec3::new(-3, 7, 0), Vec3::X, 4.0, 78)
        .with_serial(1 << 40);
    assert_eq!(blast.tool.broken, crate::destruct::BrokenAs::Chunks);
    kinds.push(CommandKind::Destroy(blast));
    let rec = Recording {
        seed: u64::MAX - 3,
        generator_version: 2,
        terrain_hash: 0x1234_5678_9ABC_DEF0,
        pack_name: "example".into(),
        pack_version: "2.1".into(),
        custom_commands: vec![(3, "mygame_beacon".into())],
        patterns: vec![(0, "brick_running".into()), (1, "stone_wall".into())],
        level0_window: glam::UVec3::new(51, 31, 51),
        start_step: 10,
        day: crate::clock::DayCycle::new(7, crate::clock::DayPhase(0x1234_5678), 600),
        wind: Some(crate::wind::WindSettings {
            direction_deg: 90.0,
            speed: 7.25,
            gust: 1.5,
            seed: 99,
            ..Default::default()
        }),
        sea: Some(crate::sea::SeaSettings {
            height_per_ms: 0.01325,
            choppiness: 1.3,
            ..Default::default()
        }),
        end_step: 500,
        end_hash: Some(0xDEAD_BEEF),
        anchors: vec![
            (10, Anchor::new(DVec3::new(1.5, 2.0, -3.0), 64.0)),
            (200, Anchor::new(DVec3::ZERO, 8.0)),
        ],
        residency: crate::residency::LoadTrack {
            changes: vec![
                crate::residency::ResidencyEvent {
                    step: 10,
                    coord: IVec3::new(-2, 0, 1),
                    loaded: true,
                },
                crate::residency::ResidencyEvent {
                    step: 40,
                    coord: IVec3::new(i32::MIN, 3, i32::MAX),
                    loaded: false,
                },
            ],
            windows: vec![(10, IVec3::new(-25, -15, 7)), (90, IVec3::new(-24, -15, 7))],
        },
        commands: kinds
            .into_iter()
            .enumerate()
            .map(|(i, k)| (10 + i as u64, Command::local(k)))
            .collect(),
    };
    let dir = std::env::temp_dir().join(format!("lithium-codec-{}", std::process::id()));
    let path = dir.join("rec.lithcmd");
    rec.save(&path).unwrap();
    assert_eq!(Recording::load(&path).unwrap(), rec);
    // Truncated files are errors, not panics.
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 20]).unwrap();
    assert!(Recording::load(&path).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

/// Networking: one command's bytes decode to the command; a truncated or
/// padded buffer is an error.
#[test]
fn one_command_round_trips_and_junk_is_refused() {
    let edit = crate::FixedEdit::from_edit(&crate::Edit::Sphere {
        center: glam::DVec3::new(1.5, -2.0, 3.25),
        radius: 0.6,
        material: 3,
    });
    let cmds = [
        Command {
            origin: crate::ClientId(7),
            seq: 42,
            kind: crate::CommandKind::Edit(edit),
        },
        Command::local(crate::CommandKind::SetDayLength { seconds: 600 }),
        Command::local(crate::CommandKind::Despawn { serial: 99 }),
    ];
    for c in &cmds {
        let b = super::encode_command(c);
        assert_eq!(&super::decode_command(&b).unwrap(), c);
        assert!(super::decode_command(&b[..b.len() - 1]).is_err());
        let mut long = b.clone();
        long.push(1);
        assert!(super::decode_command(&long).is_err());
    }
}

/// The load track packs a whole window into a bitmap and a few scattered
/// chunks into a list, and reads both back in the order it records; a box
/// past the coordinate range or a bad form is refused.
#[test]
fn the_load_track_packs_a_window_and_round_trips() {
    use crate::residency::ResidencyEvent;
    let ev = |step, coord, loaded| ResidencyEvent {
        step,
        coord,
        loaded,
    };
    let mut track = Vec::new();
    for z in -5..6 {
        for y in -3..4 {
            for x in -5..6 {
                if (x, y, z) != (2, 0, -1) {
                    track.push(ev(0, IVec3::new(x, y, z), true));
                }
            }
        }
    }
    track.push(ev(7, IVec3::new(2, 0, -1), true));
    track.push(ev(7, IVec3::new(-5, -3, -5), false));
    track.push(ev(9, IVec3::new(i32::MAX, i32::MIN, 0), true));
    let track = crate::residency::LoadTrack {
        changes: track,
        windows: vec![(0, IVec3::new(-5, -3, -5))],
    };
    let mut w = Writer(Vec::new());
    track::write_track(&mut w, &track).unwrap();
    let bytes = w.0;
    assert!(
        bytes.len() < 256,
        "{} chunks in {} bytes",
        track.changes.len(),
        bytes.len()
    );
    assert_eq!(track::read_track(&mut Reader(&bytes[..])).unwrap(), track);

    // The first step's bitmap moved to the top of the range.
    let mut bad = bytes.clone();
    let lo_x = 4 + 8 + 1;
    bad[lo_x..lo_x + 4].copy_from_slice(&i32::MAX.to_le_bytes());
    assert!(track::read_track(&mut Reader(&bad[..])).is_err());
    let mut bad = bytes;
    bad[4 + 8] = 2;
    assert!(track::read_track(&mut Reader(&bad[..])).is_err());
}
