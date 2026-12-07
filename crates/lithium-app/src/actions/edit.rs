//! Editing a [`Bindings`] table (the settings' Controls page) and naming
//! actions and inputs for it: rebind or add an input, remove one (never an
//! action's last), the defaults back, and a saved table from an older build
//! topped up with the defaults of actions it lacks.

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use super::{Action, Binding, Bindings, Input, Mods};

impl Bindings {
    /// Bind `action` to `input` with `mods`: replace its binding at
    /// `replace` (an index into [`Bindings::binding`] that must belong to
    /// `action`), else add one. An identical binding is not added twice.
    /// Conflicts are allowed; [`Bindings::conflicts`] lists them.
    pub(crate) fn rebind(
        &mut self,
        action: Action,
        replace: Option<usize>,
        input: Input,
        mods: Mods,
    ) {
        let new = Binding {
            action,
            input,
            mods,
        };
        let slot = replace.filter(|&i| self.binding.get(i).is_some_and(|b| b.action == action));
        if self
            .binding
            .iter()
            .enumerate()
            .any(|(i, b)| *b == new && Some(i) != slot)
        {
            // Already bound so; a replaced slot goes away instead.
            if let Some(i) = slot {
                self.binding.remove(i);
            }
            return;
        }
        match slot {
            Some(i) => self.binding[i] = new,
            None => self.binding.push(new),
        }
    }

    /// Remove the binding at `index` unless it is its action's last;
    /// whether it was removed.
    pub(crate) fn remove(&mut self, index: usize) -> bool {
        let Some(action) = self.binding.get(index).map(|b| b.action) else {
            return false;
        };
        if self.of(action).count() < 2 {
            return false;
        }
        self.binding.remove(index);
        true
    }

    /// The bindings of `action` with their indices.
    pub(crate) fn of(&self, action: Action) -> impl Iterator<Item = (usize, &Binding)> {
        self.binding
            .iter()
            .enumerate()
            .filter(move |(_, b)| b.action == action)
    }

    /// Add the default bindings of every action this table has none for
    /// (a table saved before the action existed). Returns how many.
    pub(crate) fn merge_defaults(&mut self) -> usize {
        let defaults = Bindings::default();
        let mut added = 0;
        for a in Action::ALL {
            if !self.bound(a) {
                for (_, b) in defaults.of(a) {
                    self.binding.push(*b);
                    added += 1;
                }
            }
        }
        added
    }
}

impl Action {
    /// The action's name for people: its words, lower case ("move
    /// forward", "hotbar 1", "dev ab panel").
    pub(crate) fn label(self) -> String {
        let debug = format!("{self:?}");
        let mut out = String::with_capacity(debug.len() + 4);
        let mut prev_digit = false;
        for (i, c) in debug.chars().enumerate() {
            let boundary = c.is_ascii_uppercase() || (c.is_ascii_digit() && !prev_digit);
            if i > 0 && boundary {
                out.push(' ');
            }
            prev_digit = c.is_ascii_digit();
            out.push(c.to_ascii_lowercase());
        }
        out.replace("dev ab", "dev A/B")
    }
}

/// `key`'s name on the keycap: `W`, `1`, `Left Ctrl`, `Space`, `F5`, `,`.
pub(crate) fn key_label(key: KeyCode) -> String {
    use KeyCode::*;
    let fixed = match key {
        Space => "Space",
        Escape => "Esc",
        Enter => "Enter",
        Tab => "Tab",
        Backspace => "Backspace",
        ControlLeft => "Left Ctrl",
        ControlRight => "Right Ctrl",
        ShiftLeft => "Left Shift",
        ShiftRight => "Right Shift",
        AltLeft => "Left Alt",
        AltRight => "Right Alt",
        SuperLeft | SuperRight | Meta => "Cmd",
        Comma => ",",
        Period => ".",
        Slash => "/",
        Semicolon => ";",
        Quote => "'",
        BracketLeft => "[",
        BracketRight => "]",
        Backslash => "\\",
        Minus => "-",
        Equal => "=",
        Backquote => "`",
        ArrowUp => "Up",
        ArrowDown => "Down",
        ArrowLeft => "Left",
        ArrowRight => "Right",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_owned();
    }
    let debug = format!("{key:?}");
    debug
        .strip_prefix("Key")
        .or_else(|| debug.strip_prefix("Digit"))
        .map_or_else(|| debug.clone(), str::to_owned)
}

/// A binding's input as people write it: `Ctrl+Z`, `Shift+M`,
/// `Mouse Left`, `Alt+Wheel up`.
pub(crate) fn input_label(input: Input, mods: Mods) -> String {
    let mut out = String::new();
    for (on, name) in [
        (mods.ctrl, "Ctrl+"),
        (mods.alt, "Alt+"),
        (mods.logo, "Cmd+"),
        (mods.shift, "Shift+"),
    ] {
        if on {
            out.push_str(name);
        }
    }
    match input {
        Input::Key(k) => out.push_str(&key_label(k)),
        Input::Mouse(b) => out.push_str(match b {
            MouseButton::Left => "Left mouse",
            MouseButton::Right => "Right mouse",
            MouseButton::Middle => "Middle mouse",
            MouseButton::Back => "Mouse back",
            MouseButton::Forward => "Mouse forward",
            MouseButton::Other(_) => "Mouse button",
        }),
        Input::WheelUp => out.push_str("Wheel up"),
        Input::WheelDown => out.push_str("Wheel down"),
        Input::MouseMotion => out.push_str("Mouse"),
    }
    out
}

/// Whether `k` is a modifier key (a rebind waits for its release: it may
/// start a chord).
pub(crate) fn is_modifier(k: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        k,
        ControlLeft
            | ControlRight
            | ShiftLeft
            | ShiftRight
            | AltLeft
            | AltRight
            | SuperLeft
            | SuperRight
            | Meta
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebind_replace_add_and_remove() {
        let mut b = Bindings::default();
        let (i, _) = b.of(Action::Inventory).next().expect("E");
        b.rebind(
            Action::Inventory,
            Some(i),
            Input::Key(KeyCode::KeyI),
            Mods::NONE,
        );
        assert_eq!(
            b.lookup(Input::Key(KeyCode::KeyI), Mods::NONE, true),
            Some((Action::Inventory, Mods::NONE))
        );
        assert_eq!(b.lookup(Input::Key(KeyCode::KeyE), Mods::NONE, true), None);
        // A replace index of another action adds instead.
        let (save, _) = b.of(Action::Save).next().expect("F5");
        b.rebind(
            Action::Inventory,
            Some(save),
            Input::Key(KeyCode::Tab),
            Mods::NONE,
        );
        assert_eq!(b.of(Action::Inventory).count(), 2);
        assert_eq!(b.of(Action::Save).count(), 1);
        // The same binding twice is one.
        b.rebind(
            Action::Inventory,
            None,
            Input::Key(KeyCode::Tab),
            Mods::NONE,
        );
        assert_eq!(b.of(Action::Inventory).count(), 2);
        let (first, _) = b.of(Action::Inventory).next().unwrap();
        assert!(b.remove(first));
        let (last, _) = b.of(Action::Inventory).next().unwrap();
        assert!(!b.remove(last), "an action keeps its last input");
        assert!(!b.remove(10_000));
    }

    #[test]
    fn a_rebind_onto_a_used_key_is_a_conflict() {
        let mut b = Bindings::default();
        b.rebind(Action::Save, None, Input::Key(KeyCode::KeyE), Mods::NONE);
        assert_eq!(b.conflicts().len(), 1);
    }

    #[test]
    fn old_tables_get_new_actions_defaults() {
        let mut b = Bindings::default();
        b.binding.retain(|x| x.action != Action::Screenshot);
        assert!(!b.bound(Action::Screenshot));
        assert_eq!(b.merge_defaults(), 1);
        assert_eq!(b, Bindings::default());
        assert_eq!(b.merge_defaults(), 0);
    }

    #[test]
    fn labels() {
        assert_eq!(Action::MoveForward.label(), "move forward");
        assert_eq!(Action::Hotbar1.label(), "hotbar 1");
        assert_eq!(Action::DevAbPanel.label(), "dev A/B panel");
        assert_eq!(input_label(Input::Key(KeyCode::KeyZ), Mods::CTRL), "Ctrl+Z");
        assert_eq!(
            input_label(Input::Key(KeyCode::Comma), Mods::SHIFT),
            "Shift+,"
        );
        assert_eq!(input_label(Input::Key(KeyCode::Digit7), Mods::NONE), "7");
        assert_eq!(input_label(Input::WheelUp, Mods::ALT), "Alt+Wheel up");
        assert_eq!(
            input_label(Input::Mouse(MouseButton::Right), Mods::NONE),
            "Right mouse"
        );
        assert_eq!(key_label(KeyCode::F5), "F5");
        assert!(is_modifier(KeyCode::ShiftLeft) && !is_modifier(KeyCode::KeyZ));
    }
}
