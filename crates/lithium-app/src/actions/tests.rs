use super::*;

fn key(k: KeyCode) -> Input {
    Input::Key(k)
}

#[test]
fn every_action_has_a_default_binding() {
    let b = Bindings::default();
    for a in Action::ALL {
        assert!(b.bound(a), "{a:?} has no default input");
    }
}

#[test]
fn every_binding_names_a_listed_action() {
    for b in &Bindings::default().binding {
        assert!(Action::ALL.contains(&b.action), "{:?} not in ALL", b.action);
    }
}

#[test]
fn defaults_have_no_conflicts() {
    let c = Bindings::default().conflicts();
    assert!(c.is_empty(), "conflicting bindings: {c:?}");
}

#[test]
fn a_conflict_is_found() {
    let mut b = Bindings::default();
    b.binding.push(Binding {
        action: Action::Save,
        input: key(KeyCode::KeyE),
        mods: Mods::NONE,
    });
    assert_eq!(b.conflicts().len(), 1);
}

#[test]
fn the_letter_keys_are_the_simplified_ten() {
    // Default letter keys: W A S D, E, Q, Z, Y (Ctrl), M, T (console),
    // and F (free flight; Space opens the glider).
    let mut letters: Vec<String> = Bindings::default()
        .binding
        .iter()
        .filter_map(|b| match b.input {
            Input::Key(k) => format!("{k:?}").strip_prefix("Key").map(str::to_owned),
            _ => None,
        })
        .collect();
    letters.sort();
    letters.dedup();
    assert_eq!(
        letters,
        ["A", "D", "E", "F", "M", "Q", "S", "T", "W", "Y", "Z"]
    );
}

#[test]
fn the_most_specific_binding_wins() {
    let b = Bindings::default();
    let m = key(KeyCode::KeyM);
    let shift = Mods::SHIFT;
    assert_eq!(b.lookup(m, Mods::NONE, true).unwrap().0, Action::Mute);
    assert_eq!(b.lookup(m, shift, true).unwrap().0, Action::Music);
    let z = key(KeyCode::KeyZ);
    assert_eq!(b.lookup(z, Mods::NONE, true), None);
    assert_eq!(b.lookup(z, Mods::CTRL, true).unwrap().0, Action::Undo);
    assert_eq!(b.lookup(z, Mods::LOGO, true).unwrap().0, Action::Undo);
    assert_eq!(b.lookup(z, Mods::LOGO_SHIFT, true).unwrap().0, Action::Redo);
    let wheel = Input::WheelUp;
    assert_eq!(
        b.lookup(wheel, Mods::NONE, true).unwrap().0,
        Action::HotbarPrev
    );
    assert_eq!(
        b.lookup(wheel, Mods::ALT, true).unwrap().0,
        Action::ToolSizeUp
    );
}

#[test]
fn play_actions_need_the_mouse_grabbed() {
    let b = Bindings::default();
    assert_eq!(b.lookup(key(KeyCode::KeyW), Mods::NONE, false), None);
    assert_eq!(
        b.lookup(key(KeyCode::KeyW), Mods::NONE, true).unwrap().0,
        Action::MoveForward
    );
    // Global actions work either way.
    assert_eq!(
        b.lookup(key(KeyCode::Digit3), Mods::NONE, false).unwrap().0,
        Action::Hotbar3
    );
}

#[test]
fn escape_is_pause_and_nothing_quits() {
    let b = Bindings::default();
    assert_eq!(
        b.lookup(key(KeyCode::Escape), Mods::NONE, true).unwrap().0,
        Action::Pause
    );
}

#[test]
fn hotbar_slots() {
    assert_eq!(Action::Hotbar1.hotbar_slot(), Some(0));
    assert_eq!(Action::Hotbar9.hotbar_slot(), Some(8));
    assert_eq!(Action::Undo.hotbar_slot(), None);
}

#[test]
fn ctrl_z_ends_the_descend() {
    let mut s = ActionInput::default();
    let mut ended = Vec::new();
    let ctrl = key(KeyCode::ControlLeft);
    let down = s.press(ctrl, Mods::CTRL, true, |a| ended.push(a));
    assert_eq!(down, Some(Action::Down));
    let undo = s.press(key(KeyCode::KeyZ), Mods::CTRL, true, |a| ended.push(a));
    assert_eq!(undo, Some(Action::Undo));
    assert_eq!(ended, [Action::Down]);
    // Releasing Ctrl afterwards ends nothing more.
    assert_eq!(s.release(ctrl), None);
}

#[test]
fn a_release_ends_what_the_press_started() {
    let mut s = ActionInput::default();
    let w = key(KeyCode::KeyW);
    assert_eq!(
        s.press(w, Mods::NONE, true, |_| {}),
        Some(Action::MoveForward)
    );
    // Repeat presses while held do nothing.
    assert_eq!(s.press(w, Mods::NONE, true, |_| {}), None);
    assert_eq!(s.release(w), Some(Action::MoveForward));
    assert_eq!(s.release(w), None);
    // Single actions are not held.
    let e = key(KeyCode::KeyE);
    assert_eq!(
        s.press(e, Mods::NONE, true, |_| {}),
        Some(Action::Inventory)
    );
    assert_eq!(s.release(e), None);
}

#[test]
fn bindings_round_trip_through_toml() {
    let b = Bindings::default();
    let text = toml::to_string_pretty(&b).expect("serialise");
    let back: Bindings = toml::from_str(&text).expect("parse");
    assert_eq!(back, b);
    // The stored form is readable.
    assert!(text.contains("action = \"move_forward\""), "{text}");
    assert!(text.contains("KeyW"), "{text}");
}

#[test]
fn a_hand_written_binding_parses() {
    let text = r#"
        [[binding]]
        action = "undo"
        input = { key = "KeyU" }
        mods = { ctrl = true }

        [[binding]]
        action = "hotbar_next"
        input = "wheel_down"
    "#;
    let b: Bindings = toml::from_str(text).expect("parse");
    assert_eq!(b.binding.len(), 2);
    assert_eq!(b.binding[0].mods, Mods::CTRL);
    assert_eq!(b.binding[1].input, Input::WheelDown);
    assert_eq!(b.binding[1].mods, Mods::NONE);
}
