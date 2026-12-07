//! Named input actions and the bindings that map physical inputs to them
//! (`docs/systems/gui.md` "Actions and bindings"). `App` reads actions,
//! never raw keys: a key, mouse button or wheel notch is looked up in
//! [`Bindings`], and the action it names is what the app does. The
//! settings' Controls page rebinds ([`edit`]: rebind, remove, labels) and
//! the table is kept per machine in `prefs.toml`
//! (`crate::settings::prefs`); a gamepad or touch layer adds [`Input`]
//! variants that map to the same actions.

use serde::{Deserialize, Serialize};
use winit::event::MouseButton;
use winit::keyboard::{KeyCode, ModifiersState};

/// Where an action works: [`Context::Play`] only while the mouse is
/// grabbed (moving, using items), [`Context::Global`] also while it is
/// free (menus, dev keys). Two bindings of one input conflict when their
/// actions share a context, and `Global` shares one with every context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Context {
    /// While the mouse is grabbed.
    Play,
    /// Always.
    Global,
}

impl Context {
    /// Whether an input bound in both contexts would be ambiguous.
    pub(crate) fn overlaps(self, other: Context) -> bool {
        self == other || self == Context::Global || other == Context::Global
    }
}

/// Everything the player can do with an input. The names (snake case)
/// are what a bindings file stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    /// Walk or fly forward (held).
    MoveForward,
    /// Back (held).
    MoveBack,
    /// Left (held).
    MoveLeft,
    /// Right (held).
    MoveRight,
    /// Turn the view (mouse motion).
    Look,
    /// Jump, rise, climb; in the air, open or close the glider's wings
    /// (held).
    Up,
    /// Down, dive, climb down (held).
    Down,
    /// Sprint; gliding, a boost (held).
    Sprint,
    /// Switch walking and free flight.
    FlyToggle,
    /// Dig with the brush, or break with a break tool (held).
    Primary,
    /// Use the held item (held).
    Secondary,
    /// Select hotbar slot 1.
    Hotbar1,
    /// Slot 2.
    Hotbar2,
    /// Slot 3.
    Hotbar3,
    /// Slot 4.
    Hotbar4,
    /// Slot 5.
    Hotbar5,
    /// Slot 6.
    Hotbar6,
    /// Slot 7.
    Hotbar7,
    /// Slot 8.
    Hotbar8,
    /// Slot 9.
    Hotbar9,
    /// The next hotbar slot.
    HotbarNext,
    /// The previous hotbar slot.
    HotbarPrev,
    /// The held tool's size up: brush radius, or a break tool's force.
    ToolSizeUp,
    /// The held tool's size down.
    ToolSizeDown,
    /// The held tool's options: held, a ring of them (the radial menu);
    /// tapped, the next one (brush shape and flatten, building snap,
    /// carrying the torch lit).
    ToolOptions,
    /// The held tool's adjustment back: the building tool's turn.
    ToolAdjustBack,
    /// The adjustment forward.
    ToolAdjustForward,
    /// A coarse step back (an eighth turn).
    ToolAdjustBackCoarse,
    /// A coarse step forward.
    ToolAdjustForwardCoarse,
    /// Open or close the inventory.
    Inventory,
    /// Open the console (`/` and T): commands such as `/time set noon`.
    Console,
    /// Undo the last edit.
    Undo,
    /// Redo.
    Redo,
    /// Mute or unmute all sound.
    Mute,
    /// Mute or unmute the background music only.
    Music,
    /// The pause menu; in a menu, back; closes the inventory first (it
    /// never quits).
    Pause,
    /// Dev: the F1 overlay and the Controls pane.
    DevOverlay,
    /// Dev: vsync.
    DevVsync,
    /// Dev: the A/B panel.
    DevAbPanel,
    /// Dev: flip the A/B panel's last change.
    DevAbFlip,
    /// Dev: the performance overlay.
    DevPerf,
    /// Save the world.
    Save,
    /// Load the world.
    Load,
    /// Screenshot.
    Screenshot,
}

impl Action {
    /// Every action, in the order the Controls pane lists them.
    pub(crate) const ALL: [Action; 44] = [
        Action::MoveForward,
        Action::MoveBack,
        Action::MoveLeft,
        Action::MoveRight,
        Action::Look,
        Action::Up,
        Action::Down,
        Action::Sprint,
        Action::FlyToggle,
        Action::Primary,
        Action::Secondary,
        Action::Hotbar1,
        Action::Hotbar2,
        Action::Hotbar3,
        Action::Hotbar4,
        Action::Hotbar5,
        Action::Hotbar6,
        Action::Hotbar7,
        Action::Hotbar8,
        Action::Hotbar9,
        Action::HotbarNext,
        Action::HotbarPrev,
        Action::ToolSizeUp,
        Action::ToolSizeDown,
        Action::ToolOptions,
        Action::ToolAdjustBack,
        Action::ToolAdjustForward,
        Action::ToolAdjustBackCoarse,
        Action::ToolAdjustForwardCoarse,
        Action::Inventory,
        Action::Console,
        Action::Undo,
        Action::Redo,
        Action::Mute,
        Action::Music,
        Action::Pause,
        Action::DevOverlay,
        Action::DevVsync,
        Action::DevAbPanel,
        Action::DevAbFlip,
        Action::DevPerf,
        Action::Save,
        Action::Load,
        Action::Screenshot,
    ];

    /// Where the action works.
    pub(crate) fn context(self) -> Context {
        use Action::*;
        match self {
            MoveForward | MoveBack | MoveLeft | MoveRight | Look | Up | Down | Sprint
            | FlyToggle | Primary | Secondary => Context::Play,
            _ => Context::Global,
        }
    }

    /// Whether the action lasts while its input is held (a release ends
    /// it) rather than happening once per press.
    pub(crate) fn is_held(self) -> bool {
        use Action::*;
        matches!(
            self,
            MoveForward
                | MoveBack
                | MoveLeft
                | MoveRight
                | Up
                | Down
                | Sprint
                | Primary
                | Secondary
                | ToolOptions
        )
    }

    /// The hotbar slot (0-based) a `hotbar_N` action selects.
    pub(crate) fn hotbar_slot(self) -> Option<usize> {
        use Action::*;
        let slots = [
            Hotbar1, Hotbar2, Hotbar3, Hotbar4, Hotbar5, Hotbar6, Hotbar7, Hotbar8, Hotbar9,
        ];
        slots.iter().position(|&a| a == self)
    }
}

/// A physical input. Keys are winit's physical key codes (the key's
/// place on the keyboard, so WASD stays put on other layouts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Input {
    /// A keyboard key.
    Key(KeyCode),
    /// A mouse button.
    Mouse(MouseButton),
    /// The wheel turned away from the player.
    WheelUp,
    /// The wheel turned towards the player.
    WheelDown,
    /// Mouse motion (for [`Action::Look`]).
    MouseMotion,
}

/// Modifier keys a binding needs held. A binding matches when all of its
/// modifiers are held; the binding needing the most wins (Shift+M over
/// M).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Mods {
    /// Ctrl.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt (Option on macOS).
    pub alt: bool,
    /// The logo key (Cmd on macOS).
    pub logo: bool,
}

impl Mods {
    /// No modifier.
    pub(crate) const NONE: Mods = Mods {
        ctrl: false,
        shift: false,
        alt: false,
        logo: false,
    };
    const CTRL: Mods = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    const SHIFT: Mods = Mods {
        shift: true,
        ..Mods::NONE
    };
    const ALT: Mods = Mods {
        alt: true,
        ..Mods::NONE
    };
    const LOGO: Mods = Mods {
        logo: true,
        ..Mods::NONE
    };
    const LOGO_SHIFT: Mods = Mods {
        logo: true,
        shift: true,
        ..Mods::NONE
    };

    /// The held modifiers.
    pub(crate) fn held(m: ModifiersState) -> Self {
        Self {
            ctrl: m.control_key(),
            shift: m.shift_key(),
            alt: m.alt_key(),
            logo: m.super_key(),
        }
    }

    /// Whether every modifier of `self` is in `held`.
    fn within(self, held: Mods) -> bool {
        (!self.ctrl || held.ctrl)
            && (!self.shift || held.shift)
            && (!self.alt || held.alt)
            && (!self.logo || held.logo)
    }

    fn count(self) -> u32 {
        self.ctrl as u32 + self.shift as u32 + self.alt as u32 + self.logo as u32
    }

    /// Whether `key` is one of the keys of these modifiers.
    fn has_key(self, key: KeyCode) -> bool {
        use KeyCode::*;
        match key {
            ControlLeft | ControlRight => self.ctrl,
            ShiftLeft | ShiftRight => self.shift,
            AltLeft | AltRight => self.alt,
            SuperLeft | SuperRight | Meta => self.logo,
            _ => false,
        }
    }
}

/// One binding: `input` with `mods` held does `action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    /// What it does.
    pub action: Action,
    /// The input.
    pub input: Input,
    /// Modifiers that must be held.
    #[serde(default)]
    pub mods: Mods,
}

/// The input-to-action table. An action may have several inputs; an
/// input with given modifiers names at most one action per context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bindings {
    /// Every binding.
    pub binding: Vec<Binding>,
}

/// The default layout: input, modifiers, action. The Controls pane
/// (`controls.rs`) and the README describe the same table.
const DEFAULTS: &[(Input, Mods, Action)] = {
    use Action::*;
    use Input::{Key, Mouse};
    use KeyCode as K;
    const N: Mods = Mods::NONE;
    &[
        (Key(K::KeyW), N, MoveForward),
        (Key(K::KeyS), N, MoveBack),
        (Key(K::KeyA), N, MoveLeft),
        (Key(K::KeyD), N, MoveRight),
        (Input::MouseMotion, N, Look),
        (Key(K::Space), N, Up),
        (Key(K::ControlLeft), N, Down),
        (Key(K::ControlRight), N, Down),
        (Key(K::ShiftLeft), N, Sprint),
        (Key(K::ShiftRight), N, Sprint),
        (Key(K::KeyF), N, FlyToggle),
        (Mouse(MouseButton::Left), N, Primary),
        (Mouse(MouseButton::Right), N, Secondary),
        (Key(K::Digit1), N, Hotbar1),
        (Key(K::Digit2), N, Hotbar2),
        (Key(K::Digit3), N, Hotbar3),
        (Key(K::Digit4), N, Hotbar4),
        (Key(K::Digit5), N, Hotbar5),
        (Key(K::Digit6), N, Hotbar6),
        (Key(K::Digit7), N, Hotbar7),
        (Key(K::Digit8), N, Hotbar8),
        (Key(K::Digit9), N, Hotbar9),
        (Input::WheelDown, N, HotbarNext),
        (Input::WheelUp, N, HotbarPrev),
        (Input::WheelUp, Mods::ALT, ToolSizeUp),
        (Input::WheelDown, Mods::ALT, ToolSizeDown),
        (Key(K::KeyQ), N, ToolOptions),
        (Key(K::Comma), N, ToolAdjustBack),
        (Key(K::Period), N, ToolAdjustForward),
        (Key(K::Comma), Mods::SHIFT, ToolAdjustBackCoarse),
        (Key(K::Period), Mods::SHIFT, ToolAdjustForwardCoarse),
        (Key(K::KeyE), N, Inventory),
        (Key(K::Slash), N, Console),
        (Key(K::KeyT), N, Console),
        (Key(K::KeyZ), Mods::CTRL, Undo),
        (Key(K::KeyY), Mods::CTRL, Redo),
        (Key(K::KeyZ), Mods::LOGO, Undo),
        (Key(K::KeyZ), Mods::LOGO_SHIFT, Redo),
        (Key(K::KeyM), N, Mute),
        (Key(K::KeyM), Mods::SHIFT, Music),
        (Key(K::Escape), N, Pause),
        (Key(K::F1), N, DevOverlay),
        (Key(K::F2), N, DevVsync),
        (Key(K::F3), N, DevAbPanel),
        (Key(K::F4), N, DevAbFlip),
        (Key(K::F6), N, DevPerf),
        (Key(K::F5), N, Save),
        (Key(K::F9), N, Load),
        (Key(K::F12), N, Screenshot),
    ]
};

impl Default for Bindings {
    fn default() -> Self {
        Self {
            binding: DEFAULTS
                .iter()
                .map(|&(input, mods, action)| Binding {
                    action,
                    input,
                    mods,
                })
                .collect(),
        }
    }
}

impl Bindings {
    /// The action `input` does with `held` modifiers in a context where
    /// `grabbed` says whether play actions apply, and the binding's own
    /// modifiers: the matching binding that needs the most modifiers.
    pub(crate) fn lookup(&self, input: Input, held: Mods, grabbed: bool) -> Option<(Action, Mods)> {
        self.binding
            .iter()
            .filter(|b| b.input == input && b.mods.within(held))
            .filter(|b| grabbed || b.action.context() == Context::Global)
            .max_by_key(|b| b.mods.count())
            .map(|b| (b.action, b.mods))
    }

    /// Whether `action` has an input.
    pub(crate) fn bound(&self, action: Action) -> bool {
        self.binding.iter().any(|b| b.action == action)
    }

    /// Pairs of bindings that would be ambiguous: the same input and
    /// modifiers naming different actions in overlapping contexts.
    pub(crate) fn conflicts(&self) -> Vec<(Binding, Binding)> {
        let mut out = Vec::new();
        for (i, a) in self.binding.iter().enumerate() {
            for b in &self.binding[i + 1..] {
                if a.input == b.input
                    && a.mods == b.mods
                    && a.action != b.action
                    && a.action.context().overlaps(b.action.context())
                {
                    out.push((*a, *b));
                }
            }
        }
        out
    }
}

/// Live input state: the bindings and which held actions each pressed
/// input started, so a release ends the action its press began even if
/// the modifiers changed in between.
#[derive(Debug, Default)]
pub(crate) struct ActionInput {
    /// The table in use.
    pub bindings: Bindings,
    /// Inputs held down and the held action each started.
    down: Vec<(Input, Action)>,
}

impl ActionInput {
    /// `input` went down with `held` modifiers. Returns the action, or
    /// `None` when the input is unbound (or already down: key repeat).
    /// When the action's binding needs modifiers, the held actions their
    /// keys started end (`released`): Ctrl+Z undoes without also sinking
    /// the camera on Ctrl's descend.
    pub(crate) fn press(
        &mut self,
        input: Input,
        held: Mods,
        grabbed: bool,
        mut released: impl FnMut(Action),
    ) -> Option<Action> {
        if self.down.iter().any(|(i, _)| *i == input) {
            return None;
        }
        let (action, mods) = self.bindings.lookup(input, held, grabbed)?;
        if mods != Mods::NONE {
            self.down.retain(|&(i, a)| match i {
                Input::Key(k) if mods.has_key(k) => {
                    released(a);
                    false
                }
                _ => true,
            });
        }
        if action.is_held() {
            self.down.push((input, action));
        }
        Some(action)
    }

    /// `input` went up: the held action its press started, if any.
    pub(crate) fn release(&mut self, input: Input) -> Option<Action> {
        let i = self.down.iter().position(|(d, _)| *d == input)?;
        Some(self.down.swap_remove(i).1)
    }

    /// Forget every held input (the mouse was released); returns nothing,
    /// the caller resets what the held actions drive.
    pub(crate) fn release_all(&mut self) {
        self.down.clear();
    }
}

pub(crate) mod edit;
#[cfg(test)]
mod tests;
