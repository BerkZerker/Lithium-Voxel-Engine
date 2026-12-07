use clap::Parser;
use lithium_core::look::LookSettings;
use lithium_render::RenderSettings;

use super::looks::capture_render_look;
use super::panel::AbPanel;
use super::*;
use crate::cli::RenderArgs;
use crate::profile::FrameHistory;
use crate::scene::Scene;

#[derive(Parser)]
struct TestCli {
    #[command(flatten)]
    render: RenderArgs,
}

/// A one-level scene's arguments (shared with the overlay's timing test).
pub(crate) fn args() -> RenderArgs {
    TestCli::parse_from([
        "lithium",
        "--levels",
        "1",
        "--brick-capacity",
        "1000",
        "--stream-threads",
        "1",
    ])
    .render
}

/// The default look and the packs' `look.toml`s.
fn looks() -> Vec<(String, LookSettings)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut v = vec![("default".to_owned(), LookSettings::default())];
    for pack in ["crates/lithium-content/pack", "content/example"] {
        let p = root.join(pack).join("look.toml");
        let text = std::fs::read_to_string(&p).expect("read");
        let look = LookSettings::from_toml(&text).expect("parse");
        v.push((p.display().to_string(), look));
    }
    v
}

/// "copy as look.toml" writes back the look the image shows.
#[test]
fn capture_look_round_trips() {
    for (name, look) in looks() {
        let r = RenderSettings::from_look(&look);
        let cam = lithium_render::Camera {
            fov_x: look.camera.fov_deg.to_radians(),
            ..Default::default()
        };
        let back = capture_render_look(&r, &cam);
        assert_eq!(back, look, "{name}");
        assert_eq!(
            LookSettings::from_toml(&back.to_toml()).expect("valid"),
            look
        );
    }
    let r = RenderSettings {
        fog: false,
        bloom: false,
        ..Default::default()
    };
    let c = capture_render_look(&r, &lithium_render::Camera::default());
    assert_eq!(
        c.haze.fog_density, 0.0,
        "switched-off fog writes no density"
    );
    assert_eq!(c.bloom.intensity, 0.0);
}

#[test]
fn registry_push_replaces_by_name() {
    let mut r = AbRegistry::default();
    let field = |group, name| {
        AbField::live(
            group,
            name,
            AbKind::Toggle,
            |_| AbValue::Bool(false),
            |_, _| String::new(),
        )
    };
    r.push(field("G", "a"));
    r.push(field("G", "b"));
    r.push(field("H", "a"));
    assert_eq!(r.fields().len(), 2);
    assert_eq!(r.fields()[0].group, "H", "replaced in place");
    r.remove("a");
    assert_eq!(r.index_of("b"), Some(0));
}

/// Every live built-in field reads back each value it is given, through
/// the panel (and the F4 flip goes back and forth).
#[test]
fn builtin_fields_set_and_read_back() {
    let mut scene = Scene::build_fixed(&args()).expect("scene");
    let mut machine = crate::settings::LiveSettings::fixed(&args()).expect("machine");
    let mut panel = AbPanel::new(&scene, true);
    let history = FrameHistory::default();
    let names: std::collections::BTreeSet<_> =
        panel.registry.fields().iter().map(|f| &f.name).collect();
    assert_eq!(names.len(), panel.registry.fields().len(), "unique names");
    for i in 0..panel.registry.fields().len() {
        let f = &panel.registry.fields()[i];
        let values: Vec<AbValue> = match &f.kind {
            AbKind::Toggle => vec![AbValue::Bool(false), AbValue::Bool(true)],
            AbKind::Choice(o) => (0..o.len()).map(AbValue::Index).collect(),
            AbKind::Range { min, max } => vec![AbValue::Number(*min), AbValue::Number(*max)],
        };
        let name = f.name.clone();
        for v in values {
            panel.refresh(&mut scene, &mut machine);
            let refused = match v {
                AbValue::Index(k) => panel.refused[i] & (1 << k) != 0,
                AbValue::Bool(b) => panel.refused[i] & (1 << b as u32) != 0,
                AbValue::Number(_) => false,
            };
            panel.request = Some((i, v));
            panel.apply_request(&mut scene, &mut machine, &history);
            panel.refresh(&mut scene, &mut machine);
            if !refused {
                assert_eq!(panel.values[i], Some(v), "{name}");
            }
        }
    }
    // F4 flips the last change back, then forward.
    let caustics = panel.registry.index_of("caustics").expect("caustics");
    panel.request = Some((caustics, AbValue::Bool(true)));
    panel.apply_request(&mut scene, &mut machine, &history);
    panel.request = Some((caustics, AbValue::Bool(false)));
    panel.apply_request(&mut scene, &mut machine, &history);
    assert!(!scene.settings.caustics);
    panel.flip(&mut scene, &mut machine, &history);
    assert!(scene.settings.caustics);
    panel.flip(&mut scene, &mut machine, &history);
    assert!(!scene.settings.caustics);
}

/// Untouched, the water's live look hands the renderer and the
/// simulation the looks' defaults (frames stay the same bytes), and every
/// water field reads back each value it is given.
#[test]
fn water_fields_default_to_the_looks_and_round_trip() {
    use lithium_render::passes::spray::water::WaterSprayLook;
    use lithium_render::water::WaterSurfaceLook;
    use lithium_sim::water::MovingWaterLook;
    let live = water::WaterLive::from_args(&args().water);
    assert_eq!(live.spray_look(), WaterSprayLook::default());
    assert_eq!(live.spray.cap, 40_960, "the largest ring");
    assert_eq!(live.surface_look(), WaterSurfaceLook::default());
    assert_eq!(live.draw_look(), MovingWaterLook::default());
    let doubled = water::WaterLive {
        spray_density: 2.0,
        ..live
    };
    let d = WaterSprayLook::default();
    assert_eq!(doubled.spray_look().arc_rate, 2.0 * d.arc_rate);
    assert_eq!(doubled.spray_look().fast_rate, 2.0 * d.fast_rate);

    let mut scene = Scene::build_fixed(&args()).expect("scene");
    let mut machine = crate::settings::LiveSettings::fixed(&args()).expect("machine");
    let mut registry = AbRegistry::default();
    water_fields::push_look(&mut registry);
    assert_eq!(registry.fields().len(), 35);
    let mut t = AbTarget {
        render: &mut scene.settings,
        world: &mut scene.world,
        camera: &mut scene.camera,
        machine: &mut machine,
        water: &mut scene.water_live,
        simulation: None,
        glider: &mut scene.glider_live,
    };
    for f in registry.fields() {
        let values: Vec<AbValue> = match &f.kind {
            AbKind::Toggle => vec![AbValue::Bool(false), AbValue::Bool(true)],
            AbKind::Choice(o) => (0..o.len())
                .rev()
                .chain(0..o.len())
                .map(AbValue::Index)
                .collect(),
            AbKind::Range { min, max } => [*min, *max, (min + max) / 2.0]
                .into_iter()
                .map(AbValue::Number)
                .collect(),
        };
        for v in values {
            f.set(&mut t, v);
            assert_eq!(f.get(&t), v, "{}", f.name);
        }
    }
}

#[test]
fn upscaler_field_lists_every_builtin() {
    let r = builtin::builtin();
    let i = r.index_of("upscaler").expect("an upscaler field");
    let f = &r.fields()[i];
    let AbKind::Choice(options) = &f.kind else {
        panic!("a choice");
    };
    assert_eq!(
        options.len(),
        lithium_render::upscale::Upscaler::BUILTIN.len()
    );
    assert_eq!(options[0], "TAA");
    assert_eq!(f.flag, "--upscaler");
    // Backends this build lacks name why in their option.
    if !cfg!(target_os = "macos") {
        assert!(options[5].contains("macOS"), "{}", options[5]);
    }
}

/// Every field "save to pack" writes names a key the default pack's file
/// already holds, so saving at the pack's values changes no byte.
#[test]
fn pack_fields_name_keys_of_the_pack() {
    let dir = std::path::Path::new(lithium_content::DEFAULT_CONTENT_DIR);
    let r = builtin::builtin();
    let mut n = 0;
    for f in r.fields() {
        let Some(k) = f.pack else { continue };
        let text = std::fs::read_to_string(dir.join(k.file)).expect("pack file");
        let doc: toml::Table = toml::from_str(&text).expect("toml");
        let mut t = &doc;
        for name in k.table.split('.') {
            t = t[name].as_table().expect("table");
        }
        assert!(
            t.contains_key(k.key),
            "{}: [{}] {} in {}",
            f.name,
            k.table,
            k.key,
            k.file
        );
        n += 1;
    }
    assert!(n >= 3);
}
