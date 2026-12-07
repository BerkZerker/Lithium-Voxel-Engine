//! Content pack tests: the example pack is the engine's defaults
//! written out, the default pack (this crate's `pack/`) loads as plain
//! data, the example pack generates its world, and broken packs are
//! refused with the file named.

use std::path::Path;

use super::*;

/// The workspace's `content/` directory.
fn content_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content")
}

/// The default pack's directory in this crate.
fn default_pack_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("pack")
}

/// The example pack's files that are their parser's key defaults written
/// out (its materials, world, rules, tools, sounds, player and items are
/// its own).
fn example_files() -> [(&'static str, String); 6] {
    [
        (
            files::SWAY,
            lithium_core::sway::SwaySettings::default_toml(),
        ),
        (files::WIND, lithium_core::wind::WindPack::default_toml()),
        (files::SKY, lithium_core::sky::SkySettings::default_toml()),
        (files::PARTICLES, ParticleSettings::default_toml()),
        (
            files::LOOK,
            lithium_core::look::LookSettings::default_toml(),
        ),
        (
            files::MUSIC,
            lithium_audio::music::MusicConfig::default().to_pack_toml(),
        ),
    ]
}

/// `content/example`'s sway, wind, sky, particles, look and music files
/// are the key defaults of their parsers written out (a golden test keeps
/// the data and the code equal), so a file that leaves a key out gets the
/// example pack's value. Every pack ships every file. Run with
/// `LITHIUM_WRITE_EXAMPLE_PACK=1` to rewrite the files after changing a
/// default.
#[test]
fn the_example_pack_is_the_engine_defaults() {
    let dir = content_dir().join("example");
    for (name, text) in example_files() {
        let path = dir.join(name);
        if std::env::var_os("LITHIUM_WRITE_EXAMPLE_PACK").is_some() {
            std::fs::write(&path, &text).expect("write");
        }
        let on_disk = std::fs::read_to_string(&path).expect("read");
        assert_eq!(
            on_disk,
            text,
            "{} differs from the engine defaults",
            path.display()
        );
    }
    let pack = ContentPack::load(&dir).expect("example pack");
    assert_eq!(
        pack.id,
        PackId {
            name: "example".into(),
            version: "2".into()
        }
    );
    let music = lithium_audio::music::MusicConfig {
        root: None,
        ..pack.music.clone()
    };
    assert_eq!(music, lithium_audio::music::MusicConfig::default());
    assert_eq!(pack.sway, lithium_core::sway::SwaySettings::default());
    assert_eq!(pack.sky, lithium_core::sky::SkySettings::default());
    assert_eq!(pack.particles, ParticleSettings::default());
    assert_eq!(pack.look, lithium_core::look::LookSettings::default());
    assert_eq!(pack.torch, lithium_core::torch::TorchSettings::default());
    pack.pipeline(1, &GeneratorRegistry::new())
        .expect("pipeline");
}

/// The built-in pack carries its pack's sample files: every file a set
/// names is built in and licensed CC0, and every built-in file belongs
/// to a set. The default pack ships none.
#[test]
fn the_builtin_samples_are_the_packs_and_licensed() {
    let pack = ContentPack::builtin();
    let files = pack.sounds.sample_files();
    let built_in: Vec<String> = embedded::SAMPLES
        .iter()
        .map(|(f, _)| f.to_string())
        .collect();
    assert_eq!(files, built_in);
    if files.is_empty() {
        return;
    }
    let entries = lithium_audio::samples::check_licence_text(
        embedded::LICENSES.expect("the built-in pack lists its samples' licences"),
        &Path::new(DEFAULT_CONTENT_DIR).join("sounds/LICENSES.toml"),
        &files,
    )
    .expect("every file licensed");
    for f in &files {
        let e = entries.iter().find(|e| &e.file == f).expect("listed");
        assert!(e.licence.starts_with("CC0"), "{f}: {}", e.licence);
    }
    assert_eq!(
        entries.len(),
        files.len(),
        "a licence entry for a file no set names"
    );
}

/// `find` prefers the given directory and fails if it is not a pack.
#[test]
fn find_and_missing_files() {
    let pack = ContentPack::find(Some(&content_dir().join("example"))).expect("example");
    assert_eq!(pack.id.name, "example");
    let err = ContentPack::find(Some(Path::new("/nonexistent/lithium"))).unwrap_err();
    assert!(matches!(err, ContentError::Missing { .. }), "{err}");
}

/// A copy of `content/example` in a fresh temporary directory, for tests
/// that break one file.
fn example_copy(tag: &str) -> PathBuf {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                copy(&p, &to.join(e.file_name()));
            } else {
                std::fs::copy(&p, to.join(e.file_name())).unwrap();
            }
        }
    }
    let dir = std::env::temp_dir().join(format!("lithium-pack-{tag}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    copy(&content_dir().join("example"), &dir);
    dir
}

/// Every pack file is required: a pack without one is refused with that
/// file named; a broken file is refused with its path in the message.
#[test]
fn missing_and_broken_files_are_named() {
    let dir = example_copy("files");
    ContentPack::load(&dir).expect("the copy loads");
    for name in files::ALL {
        let path = dir.join(name);
        let text = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        match ContentPack::load(&dir) {
            Err(ContentError::Missing { path: p }) => assert_eq!(p, path),
            other => panic!("{name}: {other:?}"),
        }
        std::fs::write(&path, text).unwrap();
    }
    let keep = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let (generator, tools, sounds, rules) = (
        keep(files::GENERATOR),
        keep(files::TOOLS),
        keep(files::SOUNDS),
        keep(files::RULES),
    );
    // An empty generator.toml: no stages, an empty world.
    std::fs::write(dir.join(files::GENERATOR), "").unwrap();
    let pack = ContentPack::load(&dir).expect("an empty generator");
    let empty = pack.pipeline(3, &GeneratorRegistry::new()).unwrap();
    assert!(empty.stage_names().is_empty());
    std::fs::write(
        dir.join(files::GENERATOR),
        "[[stage]]\nkind = \"volcano\"\n",
    )
    .unwrap();
    let pack = ContentPack::load(&dir).expect("unknown kinds wait for the game's registry");
    let err = pack.pipeline(3, &GeneratorRegistry::new()).unwrap_err();
    assert!(
        err.to_string().contains("generator.toml") && err.to_string().contains("volcano"),
        "{err}"
    );
    std::fs::write(dir.join(files::GENERATOR), "[[stage]]\nkind = \"trees\"\n").unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(matches!(err, ContentError::Generator { .. }), "{err}");
    std::fs::write(dir.join(files::GENERATOR), generator).unwrap();
    std::fs::write(dir.join(files::TOOLS), "[[tool]]\nname = \"x\"\n").unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(err.to_string().contains("tools.toml"), "{err}");
    std::fs::write(dir.join(files::TOOLS), tools).unwrap();
    // sounds.toml: refused when malformed, and every sample needs an
    // accepted licence entry.
    std::fs::write(dir.join(files::SOUNDS), "[material.stone]\nloudness = 2\n").unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(err.to_string().contains("sounds.toml"), "{err}");
    std::fs::write(
        dir.join(files::SOUNDS),
        "[sample_set.bell]\nfiles = [\"sounds/bell.ogg\"]\n\n[event.bell]\nsound = { samples = \"bell\" }\n",
    )
    .unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(matches!(err, ContentError::Samples { .. }), "{err}");
    std::fs::create_dir_all(dir.join("sounds")).unwrap();
    std::fs::write(
        dir.join("sounds/LICENSES.toml"),
        "[[sample]]\nfile = \"sounds/bell.ogg\"\nsource = \"x\"\nauthor = \"y\"\nlicence = \"CC BY-NC 4.0\"\n",
    )
    .unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(err.to_string().contains("CC BY-NC"), "{err}");
    std::fs::write(dir.join(files::SOUNDS), sounds).unwrap();
    std::fs::remove_dir_all(dir.join("sounds")).unwrap();
    // A rules file without the roles is refused with the file named
    // (no silent defaults behind a pack's back).
    std::fs::write(dir.join(files::RULES), "builtins = [\"volcano\"]\n").unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(
        err.to_string().contains("rules.toml") && err.to_string().contains("roles"),
        "{err}"
    );
    let rest = &rules[rules.find("\n[water]").expect("water table")..];
    std::fs::write(
        dir.join(files::RULES),
        format!("builtins = [\"volcano\"]\n{rest}"),
    )
    .unwrap();
    let pack = ContentPack::load(&dir).expect("rules are built per session");
    let growth = std::sync::Arc::new(lithium_sim::TerrainGrowth::new(std::sync::Arc::new(
        lithium_gen::testutil::world_pipeline(3),
    )));
    let err = pack.rules(growth).unwrap_err();
    assert!(err.to_string().contains("rules.toml"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

/// `ui.toml`: the example pack's is the default theme written
/// out, the built-in pack's parses and a broken one is refused with the
/// file named.
#[test]
fn ui_themes_load_and_refuse() {
    let example = ContentPack::load(&content_dir().join("example")).expect("example");
    assert_eq!(example.ui, UiTheme::default());
    let builtin = ContentPack::builtin();
    assert_eq!(builtin.ui.title, "Lithium");
    let dir = example_copy("ui");
    std::fs::write(dir.join(files::UI), "[colors]\nshade = \"#000000\"\n").unwrap();
    let err = ContentPack::load(&dir).unwrap_err();
    assert!(matches!(err, ContentError::Ui { .. }), "{err}");
    assert!(err.to_string().contains("ui.toml"), "{err}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The example pack (`content/example`): generic materials and a
/// translucent crystal, a meadow world with trees, water and crystal
/// spires (the `scatter` stage), a data rule, extra tools and a
/// crystal hum. Its world generates headless.
#[test]
fn the_example_pack_loads_and_generates() {
    let pack = ContentPack::load(&content_dir().join("example")).expect("example pack");
    assert_eq!(pack.id.name, "example");
    let crystal = pack.materials.id_of("crystal").expect("crystal");
    assert!(pack.materials.is_translucent(crystal));
    // A procedural ambience category; the pack ships no samples.
    let hum = &pack.sounds.category["crystals"];
    assert!(pack.sounds.sample_files().is_empty());
    assert_eq!(hum.voice.procedural.as_deref(), Some("noise"));
    // The engine test palette is the example table: the same names at the
    // same ids (material ids are persisted).
    let palette = lithium_core::testutil::palette();
    let named =
        |m: &lithium_core::MaterialRegistry| (0..=255u8).filter(|&i| m.name(i).is_some()).count();
    let n = named(&palette);
    assert_eq!(named(&pack.materials), n);
    // Its placement patterns load against its materials.
    assert!(pack.patterns.iter().any(|p| p.name() == "brick_running"));
    let mut world = lithium_core::testutil::world(lithium_core::WorldConfig::from_levels(vec![
        lithium_core::LevelConfig {
            dims: glam::UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        },
    ]));
    pack.install(&mut world);
    assert_eq!(world.patterns.len(), pack.patterns.len());
    for id in 0..n as u8 {
        assert_eq!(pack.materials.name(id), palette.name(id));
    }
    let g = pack
        .pipeline(1, &GeneratorRegistry::new())
        .expect("pipeline");
    assert_eq!(
        g.stage_names(),
        [
            "relief", "strata", "biomes", "caves", "flora", "props", "trees", "water", "scatter"
        ]
    );
    let grass = pack.materials.id_of("grass").expect("grass");
    let mut b = lithium_gen::ChunkBuilder::new();
    let (mut spires, mut turf) = (0, 0);
    for z in -6..6 {
        for x in -6..6 {
            let ground = g.height_at(x as f32 * 4.0 + 2.0, z as f32 * 4.0 + 2.0);
            let cy = (ground * 16.0).floor() as i32 >> 6;
            for y in cy..=cy + 1 {
                lithium_gen::ChunkGenerator::generate(&g, 0, glam::IVec3::new(x, y, z), &mut b);
                spires += b.voxels().iter().filter(|&&m| m == crystal).count();
                turf += b.voxels().iter().filter(|&&m| m == grass).count();
            }
        }
    }
    assert!(spires > 100, "{spires} crystal voxels near the origin");
    assert!(turf > 10_000, "{turf} grass voxels near the origin");
    assert!(pack.tools.get("trowel").is_some());
    assert!(pack.gusts.get("updraft").is_some());
    let growth = std::sync::Arc::new(lithium_sim::TerrainGrowth::new(std::sync::Arc::new(g)));
    pack.rules(growth).expect("rules");
}

/// The built-in pack's player: the walker, a 0.6 x 1.8 m box and the
/// default walking numbers.
#[test]
fn the_builtin_player() {
    let pack = ContentPack::builtin();
    let player = &pack.player;
    assert_eq!((player.width_m, player.height_m), (0.6, 1.8));
    assert_eq!(player.controller, "walker");
    assert_eq!(player.walker, lithium_entity::WalkerParams::default());
}

/// The built-in pack is the one in `DEFAULT_CONTENT_DIR`, the build's
/// one setting for the default pack (`LITHIUM_DEFAULT_PACK`).
#[test]
fn the_builtin_pack_is_the_default_directory() {
    let dir = ContentPack::load(Path::new(DEFAULT_CONTENT_DIR)).expect("default directory");
    let builtin = ContentPack::builtin();
    assert_eq!(builtin.id, dir.id);
    assert_eq!(builtin.materials.as_slice(), dir.materials.as_slice());
}

/// `items.toml`: the built-in pack's items and hotbar, and refused
/// references named.
#[test]
fn items_load_and_refuse_unknown_names() {
    let pack = ContentPack::load(Path::new(DEFAULT_CONTENT_DIR)).expect("default directory");
    assert_eq!(pack.items, ContentPack::builtin().items);
    let hotbar: Vec<_> = pack.items.hotbar().iter().map(|s| s.as_deref()).collect();
    assert_eq!(hotbar.len(), HOTBAR_SLOTS);
    assert_eq!(hotbar[0], Some("stone"));
    assert_eq!(hotbar[8], Some("pickaxe"));
    let cats = pack.items.categories();
    assert_eq!(cats.first(), Some(&"Blocks"));
    assert!(cats.contains(&"Tools") && cats.contains(&"World"));
    assert_eq!(
        pack.items.get("pickaxe").map(|i| &i.use_),
        Some(&ItemUse::Break {
            tool: "pickaxe".into()
        })
    );
    assert_eq!(
        pack.items.get("ignite").map(|i| i.label.as_str()),
        Some("fire")
    );
    assert_eq!(
        pack.items.get("grass_blade").map(|i| i.label.as_str()),
        Some("grass blade")
    );

    // The example pack's items name only its own materials.
    let example = ContentPack::load(&content_dir().join("example")).expect("example pack");
    assert!(!example.items.items().is_empty());
    for item in example.items.items() {
        if let ItemUse::Brush { material } = &item.use_ {
            assert!(example.materials.id_of(material).is_some(), "{material}");
        }
    }

    let dir = example_copy("items");
    let bad = [
        (
            "item = [{ name = \"x\", category = \"B\", kind = \"material\" }]\n",
            "no material",
        ),
        (
            "item = [{ name = \"saw\", category = \"T\", kind = \"break\" }]\n",
            "no tool",
        ),
        (
            "hotbar = [\"stone\"]\nitem = [{ name = \"dirt\", category = \"B\", kind = \"material\" }]\n",
            "not an item",
        ),
        (
            "item = [{ name = \"dirt\", category = \"B\", kind = \"potion\" }]\n",
            "potion",
        ),
    ];
    for (text, want) in bad {
        std::fs::write(dir.join(files::ITEMS), text).unwrap();
        let err = ContentPack::load(&dir).unwrap_err().to_string();
        assert!(err.contains("items.toml") && err.contains(want), "{err}");
    }
    std::fs::write(
        dir.join(files::ITEMS),
        "hotbar = [\"\", \"dirt\"]\nitem = [{ name = \"dirt\", category = \"B\", kind = \"material\", icon = \"D\" }]\n",
    )
    .unwrap();
    let pack = ContentPack::load(&dir).expect("small items file");
    assert_eq!(pack.items.hotbar()[0], None);
    assert_eq!(pack.items.hotbar()[1].as_deref(), Some("dirt"));
    assert_eq!(pack.items.items()[0].icon.as_deref(), Some("D"));
    std::fs::remove_dir_all(&dir).ok();
}

/// The example world's golden chunk hashes:
/// seed 1, the surface chunk of three columns at the four default levels.
/// A change means the example world changed: re-take the values (run
/// with `--nocapture`, the test prints them) with the reason in the
/// commit, and bump `GENERATOR_VERSION` if the generator itself changed.
#[test]
fn the_example_world_golden_hashes() {
    const WANT: [(f32, f32, [u64; 4]); 3] = [
        (
            2.0,
            2.0,
            [
                0xa48b8c8bf4913e8b,
                0xab07bef65d51a12b,
                0x8a28cb115450184a,
                0x2c0c487ffd38681b,
            ],
        ),
        (
            -37.0,
            61.0,
            [
                0x66bc118cc0170bd3,
                0x2f336f657efc45f5,
                0x6c90b84da19b8e28,
                0x8de5edfbc67ca866,
            ],
        ),
        (
            150.0,
            -90.0,
            [
                0xe9f1363b55013eea,
                0xa58474549dba113b,
                0x52d79e4c57b69aba,
                0x2d4aac67cd6e88b5,
            ],
        ),
    ];
    let pack = ContentPack::load(&content_dir().join("example")).expect("example pack");
    let g = pack
        .pipeline(1, &GeneratorRegistry::new())
        .expect("pipeline");
    let mut b = lithium_gen::ChunkBuilder::new();
    let mut got = Vec::new();
    for (x, z, _) in WANT {
        let h = g.height_at(x, z);
        let mut row = [0u64; 4];
        for (lod, v) in row.iter_mut().enumerate() {
            let scale = 16.0 / (1u32 << lod) as f32;
            let c = glam::IVec3::new(
                (x * scale).floor() as i32 >> 6,
                (h * scale).floor() as i32 >> 6,
                (z * scale).floor() as i32 >> 6,
            );
            let p = lithium_gen::generate_packed(&g, lod as u8, c, &mut b);
            *v = lithium_core::state_hash::packed_hash(&p);
        }
        println!("({x:?}, {z:?}, {row:#018x?}),");
        got.push((x, z, row));
    }
    for ((x, z, want), (_, _, row)) in WANT.iter().zip(&got) {
        assert_eq!(row, want, "column ({x}, {z})");
    }
}

/// The default pack's masonry bricks are 16x8x8 voxels with a 1-voxel joint:
/// a unit is 17 voxels along, a course 9 up.
#[test]
fn the_default_packs_bricks_are_16_by_8_by_8() {
    let pack = ContentPack::builtin();
    let mut world = lithium_core::testutil::world(lithium_core::WorldConfig::from_levels(vec![
        lithium_core::LevelConfig {
            dims: glam::UVec3::splat(2),
            max_trace_distance: f32::INFINITY,
        },
    ]));
    pack.install(&mut world);
    for name in ["brick_running", "brick_stack", "brick_flemish"] {
        let pose = lithium_core::place::PlacePose::default();
        let one = world.patterns.command(name, pose, [1, 1, 0]).unwrap();
        let two = world.patterns.command(name, pose, [2, 2, 0]).unwrap();
        let p = world.patterns.get(one.pattern).unwrap();
        let (a, b) = (p.bounds(&one).max, p.bounds(&two).max);
        assert_eq!(b.x - a.x, 17, "{name}: a unit along");
        assert_eq!(b.y - a.y, 9, "{name}: a course up");
    }
}

/// The default pack's tools take a few hits, the right tool fewest (stone 4
/// with the pickaxe, wood 3 with the axe, dirt and grass 2 with the
/// shovel, sand, gravel, snow and leaves 1; the wrong tool takes more
/// hits and breaks a smaller area). Each tool swings at the middle of a
/// block of one material, along -z, with its own force, until something
/// breaks: the hits that took and what broke.
#[test]
fn the_default_packs_tools_take_a_few_hits_the_right_tool_fewest() {
    use lithium_core::config::{LevelConfig, WorldConfig};
    use lithium_core::edit::Edit;
    use lithium_core::{CommandKind, CommandOutcome, FixedEdit, PackedChunk};

    let pack = ContentPack::load(&default_pack_dir()).expect("default pack");
    let swing = |material: &str, tool: &str| -> (u32, u32) {
        let mut w = lithium_core::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: glam::UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        w.materials = pack.materials.clone();
        let coords: Vec<glam::IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            w.insert_packed(0, c, &PackedChunk::empty()).unwrap();
        }
        let m = w.materials.id_of(material).expect(material);
        let e = Edit::Box {
            min: glam::DVec3::splat(-4.0),
            max: glam::DVec3::new(4.0, 4.0, 0.0),
            material: m,
        };
        w.issue(CommandKind::Edit(FixedEdit::from_edit(&e).replacing()))
            .unwrap();
        let t = pack.tools.get(tool).expect(tool);
        for hits in 1..=40 {
            let cmd = t.command(glam::IVec3::new(0, 0, -1), glam::Vec3::NEG_Z, t.force, 7);
            match w.issue(CommandKind::Destroy(cmd)).unwrap() {
                CommandOutcome::Destroyed { broken, .. } if broken > 0 => return (hits, broken),
                _ => {}
            }
        }
        (u32::MAX, 0)
    };
    let mut table = String::new();
    let mut check = |material: &str, tool: &str| {
        let r = swing(material, tool);
        table += &format!("{material}/{tool}: {} hits, {} broken; ", r.0, r.1);
        r
    };
    let right = [
        ("stone", "pickaxe", 4),
        ("wood", "axe", 3),
        ("bark", "axe", 3),
        ("dirt", "shovel", 2),
        ("grass", "shovel", 2),
        ("sand", "shovel", 1),
        ("gravel", "shovel", 1),
        ("snow", "shovel", 1),
        ("leaves", "axe", 1),
    ];
    let mut areas = Vec::new();
    for (material, tool, hits) in right {
        let (h, broken) = check(material, tool);
        assert_eq!(h, hits, "{material} with the {tool}");
        assert!(broken >= 40, "{material} with the {tool}: {broken} broken");
        areas.push((material, tool, broken));
    }
    for (material, wrong) in [
        ("stone", "axe"),
        ("stone", "shovel"),
        ("wood", "pickaxe"),
        ("dirt", "pickaxe"),
        ("dirt", "axe"),
    ] {
        let (_, tool, area) = *areas
            .iter()
            .find(|a| a.0 == material)
            .expect("a right tool");
        let hits = right.iter().find(|r| r.0 == material).unwrap().2;
        let (h, broken) = check(material, wrong);
        assert!(
            h > hits,
            "{material}: the {wrong} takes more hits than the {tool}"
        );
        assert!(
            broken < area,
            "{material}: the {wrong} breaks less than the {tool}"
        );
    }
    eprintln!("{table}");
    // Bark is wood to a tool, though its pieces vanish.
    let bark = pack.materials.id_of("bark").unwrap();
    assert_eq!(
        pack.materials.physics(bark).tool_class(),
        lithium_core::destruct::ToolClass::Wood
    );
}

/// The default pack's hand tools hold their heads forward: the iron of the
/// pickaxe, axe and shovel reaches further along z (forward) than along
/// x (the thickness), so a swing strikes with the point or the edge.
#[test]
fn the_default_packs_tool_heads_point_forward() {
    let pack = ContentPack::load(&default_pack_dir()).expect("default pack");
    for name in ["pickaxe", "axe", "shovel"] {
        let set = &pack.view_models;
        let model = &set.models()[set.model_index(name).expect(name)];
        let iron = 1 + model
            .materials
            .iter()
            .position(|m| m == "iron")
            .expect("an iron head") as u8;
        let (mut lo, mut hi) = (glam::UVec3::MAX, glam::UVec3::ZERO);
        for z in 0..model.size.z {
            for y in 0..model.size.y {
                for x in 0..model.size.x {
                    let p = glam::UVec3::new(x, y, z);
                    if model.get(p) == iron {
                        lo = lo.min(p);
                        hi = hi.max(p);
                    }
                }
            }
        }
        assert!(
            hi.z - lo.z > hi.x - lo.x,
            "{name}: the head spans x {}..={}, z {}..={}",
            lo.x,
            hi.x,
            lo.z,
            hi.z
        );
    }
}
