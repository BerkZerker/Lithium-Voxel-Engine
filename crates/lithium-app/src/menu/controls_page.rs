//! The settings screen's Controls tab: every action of the action table
//! with its inputs; click an input to rebind it, `+` to add one, `×` to
//! remove one (never an action's last), "Reset to defaults". A rebind waits
//! for the next key, mouse button or wheel turn ([`Menu::capture_input`],
//! fed by the app before anything else sees the input; Esc cancels).
//! Conflicts (one input naming two actions where both work) are listed, not
//! refused, so a swap can be done in two steps.

use egui::{RichText, Ui};

use super::{Capture, Menu, SettingsInputs, layout};
use crate::actions::edit::{input_label, is_modifier};
use crate::actions::{Action, Bindings, Input, Mods};

impl Menu {
    /// While a rebind waits: take `input` going down or up (`pressed`)
    /// with `held` modifiers. A key or button binds with the modifiers
    /// held (Ctrl+Z); a modifier key alone binds when it is released
    /// with nothing pressed in between (Left Shift); Esc cancels.
    /// Returns whether the input was taken (the app then does nothing
    /// else with it).
    pub(crate) fn capture_input(
        &mut self,
        input: Input,
        pressed: bool,
        held: Mods,
        b: &mut Bindings,
    ) -> bool {
        let Some(c) = self.capture else {
            return false;
        };
        let modifier = matches!(input, Input::Key(k) if is_modifier(k));
        let bind = if !pressed {
            (modifier && self.capture_modifier == Some(input)).then_some(Mods::NONE)
        } else if input == Input::Key(winit::keyboard::KeyCode::Escape) {
            self.capture = None;
            self.capture_modifier = None;
            return true;
        } else if modifier {
            self.capture_modifier = Some(input);
            None
        } else {
            Some(held)
        };
        if let Some(mods) = bind {
            b.rebind(c.action, c.replace, input, mods);
            self.capture = None;
            self.capture_modifier = None;
            self.conflicts = None;
            self.dirty = true;
        }
        true
    }
}

/// The Controls tab.
pub(super) fn ui(ui: &mut Ui, menu: &mut Menu, s: &mut SettingsInputs<'_>) {
    let theme = menu.theme.clone();
    if let Some(c) = menu.capture {
        layout::note(
            ui,
            format!(
                "Press a key, mouse button or wheel for \"{}\" (Esc cancels)",
                c.action.label()
            ),
            theme.accent,
        );
    }
    let conflicts = menu.conflicts.get_or_insert_with(|| s.bindings.conflicts());
    for (a, b) in conflicts.iter() {
        layout::note(
            ui,
            format!(
                "{} does both \"{}\" and \"{}\"",
                input_label(a.input, a.mods),
                a.action.label(),
                b.action.label()
            ),
            theme.warning,
        );
    }
    let mut remove = None;
    egui::ScrollArea::vertical()
        .max_height(layout::units(&theme, 360.0 * theme.scale))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for action in Action::ALL {
                layout::row(ui, &theme, &action.label(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if action == Action::Look {
                            ui.label(RichText::new("mouse motion").color(theme.text_weak));
                            return;
                        }
                        let several = s.bindings.of(action).count() > 1;
                        for (i, b) in s.bindings.of(action) {
                            let waiting = menu.capture
                                == Some(Capture {
                                    action,
                                    replace: Some(i),
                                });
                            // Waiting shows as selected (gold), not
                            // as other text: the button keeps its size.
                            let text = input_label(b.input, b.mods);
                            if layout::button(ui, &theme, &text, waiting)
                                .on_hover_text("Click, then press the new input")
                                .clicked()
                            {
                                menu.capture = Some(Capture {
                                    action,
                                    replace: Some(i),
                                });
                            }
                            if several
                                && layout::button(ui, &theme, "×", false)
                                    .on_hover_text("Remove")
                                    .clicked()
                            {
                                remove = Some(i);
                            }
                        }
                        let adding = menu.capture
                            == Some(Capture {
                                action,
                                replace: None,
                            });
                        if layout::button(ui, &theme, "+", adding)
                            .on_hover_text("Add an input")
                            .clicked()
                        {
                            menu.capture = Some(Capture {
                                action,
                                replace: None,
                            });
                        }
                    });
                });
            }
        });
    if let Some(i) = remove
        && s.bindings.remove(i)
    {
        menu.conflicts = None;
        menu.dirty = true;
    }
    if layout::wide(ui, &theme, "Reset to defaults", true) {
        *s.bindings = Bindings::default();
        menu.capture = None;
        menu.conflicts = None;
        menu.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode;

    #[test]
    fn a_capture_rebinds_and_esc_cancels() {
        let theme = std::sync::Arc::new(super::super::theme::Theme::default());
        let dir = std::env::temp_dir().join("lithium-no-saves-here");
        let mut menu = Menu::new(theme, false, &dir);
        let mut b = Bindings::default();
        let key = |k| Input::Key(k);
        assert!(!menu.capture_input(key(KeyCode::KeyI), true, Mods::NONE, &mut b));
        let (i, _) = b.of(Action::Inventory).next().unwrap();
        let wait = Capture {
            action: Action::Inventory,
            replace: Some(i),
        };
        menu.capture = Some(wait);
        assert!(menu.capture_input(key(KeyCode::Escape), true, Mods::NONE, &mut b));
        assert_eq!(b, Bindings::default(), "Esc cancels");
        assert!(!menu.dirty && menu.capture.is_none());
        // Ctrl down, Z down: Ctrl+Z (Ctrl's release after it is not
        // taken: the capture is over).
        menu.capture = Some(wait);
        let ctrl = Mods::held(winit::keyboard::ModifiersState::CONTROL);
        assert!(menu.capture_input(key(KeyCode::ControlLeft), true, ctrl, &mut b));
        assert!(menu.capture.is_some(), "a modifier may start a chord");
        assert!(menu.capture_input(key(KeyCode::KeyZ), true, ctrl, &mut b));
        assert!(menu.dirty && menu.capture.is_none());
        assert!(!menu.capture_input(key(KeyCode::ControlLeft), false, Mods::NONE, &mut b));
        // Ctrl+Z now names two actions: a conflict, listed.
        assert_eq!(b.conflicts().len(), 1);
        // A modifier alone binds on its release.
        let (j, _) = b.of(Action::Sprint).next().unwrap();
        menu.capture = Some(Capture {
            action: Action::Sprint,
            replace: Some(j),
        });
        let alt = Mods::held(winit::keyboard::ModifiersState::ALT);
        assert!(menu.capture_input(key(KeyCode::AltLeft), true, alt, &mut b));
        assert!(menu.capture_input(key(KeyCode::AltLeft), false, Mods::NONE, &mut b));
        assert_eq!(
            b.lookup(key(KeyCode::AltLeft), Mods::NONE, true)
                .map(|x| x.0),
            Some(Action::Sprint)
        );
    }
}
