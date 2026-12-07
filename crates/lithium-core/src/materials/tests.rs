//! Registry tests.

use super::*;
use crate::destruct::material::DebrisMode;
use crate::testutil::{mat, palette};

#[test]
fn palette_and_register() {
    let mut p = palette();
    assert_eq!(p.as_slice().len(), 256);
    assert_eq!(p.id_of("grass"), Some(mat::GRASS));
    assert_eq!(p.name(mat::LEAVES), Some("leaves"));
    assert!(p.get(mat::LEAVES).flags & FLAG_FOLIAGE != 0);
    let lava = p
        .register(
            "magma",
            GpuMaterial::diffuse_srgb([1.0, 0.3, 0.0]).with_flags(FLAG_EMISSIVE),
            MaterialPhysics::default(),
        )
        .unwrap();
    assert_eq!(lava, mat::BRICK + 1);
    assert_eq!(p.name(mat::BARK), Some("bark"));
    assert!(p.get(mat::DARK_LEAVES).flags & FLAG_FOLIAGE != 0);
    // The test palette keeps the ids recorded test hashes were taken with.
    assert_eq!((mat::GLOW, mat::DARK_LEAVES, mat::BARK), (13, 14, 19));
    assert_eq!(
        (mat::STONE_CRACKED, mat::BARK_STRIPPED, mat::PLANK_SPLIT),
        (20, 26, 29)
    );
    assert_eq!(
        (mat::EMBER, mat::EMBER_DYING, mat::ASH, mat::CHARCOAL),
        (30, 31, 32, 33)
    );
    assert_eq!((mat::SAPLING, mat::SAPLING_1, mat::SAPLING_2), (34, 35, 36));
    assert!(p.get(mat::EMBER).flags & FLAG_EMISSIVE != 0);
    assert!(p.get(mat::GLOW).flags & FLAG_EMISSIVE != 0);
    assert_eq!(p.id_of("magma"), Some(lava));
    assert!(matches!(
        p.register(
            "magma",
            GpuMaterial::diffuse_srgb([0.0; 3]),
            MaterialPhysics::default()
        ),
        Err(PaletteError::Duplicate(_))
    ));
    for i in 0..300 {
        if p.register(
            &format!("m{i}"),
            GpuMaterial::diffuse_srgb([0.5; 3]),
            MaterialPhysics::default(),
        )
        .is_err()
        {
            assert_eq!(i, 255 - lava as i32);
            return;
        }
    }
    panic!("palette never filled");
}

#[test]
fn the_test_palette_has_sane_physics() {
    let p = palette();
    assert_eq!(p.physics(mat::WATER).debris, DebrisMode::Inert);
    assert!(p.physics(mat::WATER).transmits && !p.physics(mat::WATER).breakable());
    assert!(!p.physics(AIR).transmits);
    assert!(!p.physics(mat::GRASS_BLADE).supports);
    for id in 0..=255u8 {
        let ph = p.physics(id);
        assert!(ph.density >= 0.0 && ph.decay_per_m <= 1.0 && ph.noise < 1.0);
    }
}

#[test]
fn bad_files_are_refused() {
    let ok =
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\n";
    let r = MaterialRegistry::from_toml(ok).unwrap();
    assert_eq!(r.id_of("rock"), Some(1));
    assert_eq!(r.physics(1), &MaterialPhysics::default());
    // A tool class by name, else the debris class's.
    let classed = MaterialRegistry::from_toml(
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"log\"\nalbedo = [0.5, 0.4, 0.3]\nphysics = { debris = \"vanish\", tool_class = \"wood\" }\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\n",
    )
    .unwrap();
    assert_eq!(
        classed.physics(1).tool_class(),
        crate::destruct::ToolClass::Wood
    );
    assert_eq!(
        classed.physics(2).tool_class(),
        crate::destruct::ToolClass::Stone
    );
    for bad in [
        // Unknown field.
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\nhardness = 3\n",
        // Unknown physics field, unknown tool class.
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\nphysics = { hardness = 3 }\n",
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\nphysics = { tool_class = \"rigid\" }\n",
        // Air not first.
        "[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\n",
        // The old damage list (an unknown field), duplicate name, no albedo.
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\ndamaged = [\"x\"]\n",
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\n",
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\n",
        "not toml at all [",
    ] {
        assert!(MaterialRegistry::from_toml(bad).is_err(), "{bad}");
    }
}

#[test]
fn scattering_is_part_of_the_extinction_and_glass_scatters_nothing() {
    let r = palette();
    let id = |n: &str| r.id_of(n).expect(n);
    let water = id("water");
    let w = r.get(water);
    assert!(w.scattering.iter().all(|&s| s > 0.0) && w.body != [0.0; 3] && w.foam != [0.0; 3]);
    let e = r.extinction(water);
    // Water's tint is 1: absorption plus scattering exactly.
    let sum: [f32; 3] = std::array::from_fn(|i| w.absorption[i] + w.scattering[i]);
    assert_eq!(e, sum);
    for g in [
        "glass",
        "stained_glass_red",
        "stained_glass_green",
        "stained_glass_blue",
    ] {
        assert_eq!(r.get(id(g)).scattering, [0.0; 3]);
        assert_eq!(r.get(id(g)).body, [0.0; 3]);
    }
    let p = r.physics(water);
    assert!(p.foam_threshold > 0 && p.foam_half_life > 0);
    // Scattering on an opaque material is refused like the other optics.
    let bad = "[[material]]\nname = \"air\"\n[[material]]\nname = \"rock\"\nalbedo = [0.5, 0.5, 0.5]\nscattering = [1.0, 1.0, 1.0]\n";
    assert!(MaterialRegistry::from_toml(bad).is_err());
}

#[test]
fn transmission_parses_and_is_refused_where_it_means_nothing() {
    let head = "[[material]]\nname = \"air\"\n[[material]]\nname = \"leaf\"\nalbedo = [0.3, 0.5, 0.16]\nflags = [\"foliage\"]\n";
    let r = MaterialRegistry::from_toml(&format!(
        "{head}transmission = 0.4\ntransmission_tint = [1.0, 0.5, 0.5]\n"
    ))
    .unwrap();
    let m = r.get(1);
    assert_eq!(m.transmission, 0.4);
    assert!(m.transmits_light());
    // The tint is authored sRGB like the albedo and stored linear.
    assert_eq!(
        m.transmission_tint,
        [1.0, srgb_to_linear(0.5), srgb_to_linear(0.5)]
    );
    // Absent: none, and a white tint.
    let plain = MaterialRegistry::from_toml(head).unwrap();
    assert!(!plain.get(1).transmits_light());
    assert_eq!(plain.get(1).transmission_tint, [1.0; 3]);
    for bad in [
        format!("{head}transmission = 1.5\n"),
        format!("{head}transmission = -0.1\n"),
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"glass\"\nalbedo = [0.9, 0.9, 0.9]\nflags = [\"translucent\"]\ntransmission = 0.5\n".to_owned(),
    ] {
        assert!(MaterialRegistry::from_toml(&bad).is_err(), "{bad}");
    }
}

#[test]
fn own_transmission_marks_only_materials_that_set_one() {
    let r = MaterialRegistry::from_toml(
        "[[material]]\nname = \"air\"\n\
         [[material]]\nname = \"leaf\"\nalbedo = [0.3, 0.5, 0.16]\nflags = [\"foliage\", \"tree\"]\n\
         [[material]]\nname = \"dark leaf\"\nalbedo = [0.2, 0.4, 0.1]\nflags = [\"foliage\", \"tree\"]\ntransmission = 0.0\n\
         [[material]]\nname = \"thin leaf\"\nalbedo = [0.3, 0.6, 0.2]\nflags = [\"foliage\", \"tree\"]\ntransmission = 0.7\n",
    )
    .unwrap();
    assert!(!r.own_transmission(1));
    // An explicit 0 is a value of its own: the pack's tree value skips it.
    assert!(r.own_transmission(2));
    assert!(r.own_transmission(3));
    assert!(!r.own_transmission(0));
}

/// Phase: `friction` and `restitution` parse, stay unset when absent and
/// are refused out of range.
#[test]
fn contact_coefficients_parse_and_are_checked() {
    let head =
        "[[material]]\nname = \"air\"\n[[material]]\nname = \"ice\"\nalbedo = [0.3, 0.36, 0.42]\n";
    let r =
        MaterialRegistry::from_toml(&format!("{head}physics = {{ friction = 0.05 }}\n")).unwrap();
    assert_eq!(r.physics(1).friction, Some(0.05));
    assert_eq!(r.physics(1).restitution, None);
    let both = MaterialRegistry::from_toml(&format!(
        "{head}physics = {{ friction = 0.0, restitution = 1.0 }}\n"
    ))
    .unwrap();
    assert_eq!(
        (both.physics(1).friction, both.physics(1).restitution),
        (Some(0.0), Some(1.0))
    );
    let plain = MaterialRegistry::from_toml(head).unwrap();
    assert_eq!(plain.physics(1).friction, None);
    for bad in [
        "friction = -0.1",
        "friction = inf",
        "friction = nan",
        "restitution = 1.5",
        "restitution = -0.1",
    ] {
        let text = format!("{head}physics = {{ {bad} }}\n");
        assert!(MaterialRegistry::from_toml(&text).is_err(), "{bad}");
    }
}
