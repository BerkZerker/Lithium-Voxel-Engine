//! The held view in play: what each hand shows, when the swing and the
//! equip play, where the hands sit on screen, and that it stays off
//! unless asked for offscreen.

use super::*;
use glam::Vec3;

fn pack() -> lithium_content::ContentPack {
    lithium_content::ContentPack::builtin()
}

fn on() -> ViewModelArgs {
    ViewModelArgs {
        view_model: Some(true),
        ..Default::default()
    }
}

fn input(item: Option<&str>) -> HeldInputs<'_> {
    HeldInputs {
        item,
        torch_lit: false,
        using: false,
        swings: 0,
        walking: false,
        visible: true,
        eye: DVec3::ZERO,
        dt: 1.0 / 60.0,
    }
}

/// The posed view-space position of a draw's grid point `p`.
fn at(d: &ViewModelDraw, p: Vec3) -> Vec3 {
    d.grid_to_view.transform_point3(p)
}

#[test]
fn off_offscreen_unless_asked_and_on_in_play() {
    let p = pack();
    let set = &p.view_models;
    assert!(!set.is_empty(), "the default pack has a held view");
    let off = HeldView::new(set, &ViewModelArgs::default(), false);
    assert!(!off.on);
    assert!(HeldView::new(set, &ViewModelArgs::default(), true).on);
    assert!(HeldView::new(set, &on(), false).on);
    let mut off = off;
    assert!(off.frame(&input(Some("pickaxe"))).is_empty());
    // An empty set draws nothing even when asked.
    let mut none = HeldView::new(&ViewModelSet::default(), &on(), true);
    assert!(!none.on);
    assert!(none.frame(&input(Some("pickaxe"))).is_empty());
}

#[test]
fn the_tools_go_in_the_right_hand_and_the_torch_in_the_left() {
    let p = pack();
    let mut v = HeldView::new(&p.view_models, &on(), true);
    for tool in ["pickaxe", "axe", "shovel"] {
        let f = v.frame(&input(Some(tool)));
        let draws: Vec<_> = f.draws.iter().flatten().collect();
        assert_eq!(draws.len(), 1, "{tool}");
        assert!(f.light.is_none());
    }
    // A material shows nothing.
    assert!(v.frame(&input(Some("stone"))).is_empty());
    // The held light: the torch in the left hand, lit, giving light.
    let mut lit = input(Some("pickaxe"));
    lit.torch_lit = true;
    let f = v.frame(&lit);
    assert_eq!(f.draws.iter().flatten().count(), 2);
    let light = f.light.expect("the lit torch gives light");
    assert!(light.position.x < 0.0, "left of centre: {light:?}");
    // The torch item alone: the torch in the left hand, unlit.
    let f = v.frame(&input(Some("torch")));
    let draws: Vec<_> = f.draws.iter().flatten().collect();
    assert_eq!(draws.len(), 1);
    assert_eq!(draws[0].glow, 0.0);
    assert!(f.light.is_none());
    // Hidden with the HUD.
    let mut hidden = input(Some("pickaxe"));
    hidden.visible = false;
    assert!(v.frame(&hidden).is_empty());
}

#[test]
fn the_hands_sit_in_the_bottom_corners() {
    let p = pack();
    let set = &p.view_models;
    let mut v = HeldView::new(set, &on(), true);
    let mut lit = input(Some("pickaxe"));
    lit.torch_lit = true;
    // Past the equip.
    for _ in 0..60 {
        v.frame(&lit);
    }
    let f = v.frame(&lit);
    let fov = set.view.fov_deg;
    let aspect = 16.0 / 9.0;
    for d in f.draws.iter().flatten() {
        let model = &set.models()[d.shape];
        let grip = view_ndc(at(d, model.pivot), fov, aspect);
        let tip = view_ndc(
            at(d, model.size.as_vec3() * Vec3::new(0.5, 1.0, 0.5)),
            fov,
            aspect,
        );
        let right = model.name != "torch";
        assert_eq!(grip.x > 0.0, right, "{}: grip {grip}", model.name);
        assert!(grip.y < -0.4, "{}: grip low on screen, {grip}", model.name);
        assert!(
            tip.y < 0.3 && tip.y > -1.0,
            "{}: top on screen, {tip}",
            model.name
        );
        assert!(tip.x.abs() < 1.0, "{}: top on screen, {tip}", model.name);
    }
}

#[test]
fn a_press_swings_and_a_new_item_equips() {
    let p = pack();
    let set = &p.view_models;
    let mut v = HeldView::new(set, &on(), true);
    let rest = |v: &mut HeldView, using: bool| {
        let mut i = input(Some("pickaxe"));
        i.using = using;
        v.frame(&i).draws[0].expect("the pickaxe").grid_to_view
    };
    // The equip plays, then the pose settles (idle only moves it a few
    // millimetres).
    let first = rest(&mut v, false);
    for _ in 0..60 {
        rest(&mut v, false);
    }
    let settled = rest(&mut v, false);
    let moved = |a: glam::Mat4, b: glam::Mat4| (a.w_axis - b.w_axis).truncate().length();
    assert!(
        moved(first, settled) > 0.1,
        "the equip starts below the view"
    );
    // Holding the button swings once.
    let mut max = 0.0f32;
    for _ in 0..12 {
        max = max.max(moved(rest(&mut v, true), settled));
    }
    assert!(max > 0.02, "the swing moves the tool: {max}");
    for _ in 0..60 {
        rest(&mut v, true);
    }
    assert!(
        moved(rest(&mut v, true), settled) < 0.02,
        "one swing per press"
    );
    // A held tool's next swing (EditTool::swings) plays it again.
    let mut again = input(Some("pickaxe"));
    again.using = true;
    again.swings = 1;
    let mut max = 0.0f32;
    for _ in 0..12 {
        max = max.max(moved(
            v.frame(&again).draws[0].unwrap().grid_to_view,
            settled,
        ));
    }
    assert!(max > 0.02, "the held swing replays: {max}");
    // A new item comes up from below again.
    let mut axe = input(Some("axe"));
    let a0 = v.frame(&axe).draws[0].unwrap().grid_to_view;
    axe.dt = 1.0;
    let a1 = v.frame(&axe).draws[0].unwrap().grid_to_view;
    assert!(moved(a0, a1) > 0.1);
}

#[test]
fn walking_bobs_and_standing_does_not() {
    let p = pack();
    let mut v = HeldView::new(&p.view_models, &on(), true);
    let mut i = input(Some("pickaxe"));
    i.walking = true;
    for _ in 0..60 {
        v.frame(&i);
    }
    assert!(v.motion.walk_weight < 1e-3, "standing still");
    for n in 0..60 {
        i.eye = DVec3::new(0.0, 0.0, n as f64 * 4.3 / 60.0);
        v.frame(&i);
    }
    assert!(v.motion.walk_weight > 0.9, "{}", v.motion.walk_weight);
    assert!(v.motion.walked_m > 3.0);
    // A jump of the camera (a teleport) is not walked.
    let before = v.motion.walked_m;
    i.eye.z += 500.0;
    v.frame(&i);
    assert!((v.motion.walked_m - before).abs() < 1e-3);
}

#[test]
fn the_pose_flag_parses_and_holds_the_right_hand() {
    assert_eq!(parse_pose("swing:0.4"), Ok((HeldAction::Swing, 0.4)));
    assert_eq!(parse_pose("equip:0"), Ok((HeldAction::Equip, 0.0)));
    assert!(parse_pose("swing").is_err());
    assert!(parse_pose("wave:0.5").is_err());
    assert!(parse_pose("swing:2").is_err());
    let p = pack();
    let args = ViewModelArgs {
        view_model_pose: Some((HeldAction::Swing, 0.55)),
        ..on()
    };
    let mut held = HeldView::new(&p.view_models, &args, false);
    let mut free = HeldView::new(&p.view_models, &on(), false);
    let (a, b) = (
        held.frame(&input(Some("pickaxe"))).draws[0].unwrap(),
        free.frame(&input(Some("pickaxe"))).draws[0].unwrap(),
    );
    assert_ne!(a.grid_to_view, b.grid_to_view);
}

#[test]
fn shapes_take_the_palettes_colours() {
    let p = pack();
    let shapes = shapes(&p.view_models, &p.materials);
    assert_eq!(shapes.len(), p.view_models.models().len());
    let torch = p.view_models.model_index("torch").unwrap();
    let s = &shapes[torch];
    assert_eq!(s.voxels.len(), (s.size.x * s.size.y * s.size.z) as usize);
    assert!(
        s.palette
            .iter()
            .any(|c| c.emission.iter().any(|&e| e > 0.0)),
        "the flame glows"
    );
}
