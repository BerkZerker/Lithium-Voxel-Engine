//! The game's menus (`docs/systems/gui.md` "Menus"): the title screen at
//! launch, the pause menu on Esc, settings, the world's time, a new world,
//! save slots and the dev toggles, drawn with egui in the pack's theme
//! (`ui.toml`, [`theme`]). Which screen is open is [`state::MenuState`],
//! pure logic; the screens only read and return what the player asked for
//! ([`MenuAction`]), and the app does it (`app/menu.rs`), so a menu never
//! reaches the world except through the app's command paths.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lithium_core::World;

use crate::new_world::NewWorld;
use crate::sky::TimeRequest;

mod controls_page;
pub(crate) mod layout;
pub(crate) mod saves;
mod screens;
pub(crate) use screens::loading;
mod settings_pages;
pub(crate) mod state;
pub(crate) mod theme;
pub(crate) mod voxel;
pub(crate) mod world_form;

pub(crate) use state::{Screen, Transition};

/// What the player asked a menu for this frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) enum MenuAction {
    /// Nothing.
    #[default]
    None,
    /// Open a screen over the current one.
    Open(Screen),
    /// Back to the previous screen (from the pause menu: resume).
    Back,
    /// Close the menus and play (resume, or play the world behind the
    /// title screen).
    Play,
    /// Load the newest save slot and play.
    Continue(PathBuf),
    /// Replace the world with a new one and play.
    NewWorld(NewWorld),
    /// Save the world into this slot.
    Save(PathBuf),
    /// Load this slot and play.
    Load(PathBuf),
    /// Back to the title screen.
    QuitToTitle,
    /// Close the game.
    Quit,
    /// Change the time of day or stop the day (a command).
    Time(TimeRequest),
    /// Host a game on this UDP port.
    Host(u16),
    /// Join the game at this address.
    Join(String),
    /// Stop hosting or leave the game.
    Leave,
}

/// The dev toggles the Dev screen flips (vsync is in
/// [`SettingsInputs`]).
pub(crate) struct DevToggles<'a> {
    /// The F1 overlay.
    pub overlay: &'a mut bool,
    /// The A/B panel (F3).
    pub ab: &'a mut bool,
    /// The performance overlay (F6).
    pub perf: &'a mut bool,
}

/// What the settings pages change.
pub(crate) struct SettingsInputs<'a> {
    /// The render settings (quality and look choices, live).
    pub render: &'a mut lithium_render::RenderSettings,
    /// Machine settings (preset, volumes).
    pub machine: &'a mut crate::settings::LiveSettings,
    /// The sound (volumes, mute, music, live).
    pub audio: &'a mut crate::audio::AudioView,
    /// The key bindings.
    pub bindings: &'a mut crate::actions::Bindings,
    /// The player's preferences (`prefs.toml`).
    pub prefs: &'a mut crate::settings::prefs::Prefs,
    /// The foliage sway drawn (Video: "foliage animation").
    pub sway: &'a mut bool,
    /// Vsync (Video and Dev).
    pub vsync: &'a mut bool,
    /// The camera's field of view in degrees now.
    pub fov_deg: f32,
    /// The renderer's memory warning (`RendererStats::memory_warning`),
    /// shown under the distances.
    pub memory_warning: Option<lithium_render::memory::MemoryWarning>,
}

/// A rebind waiting for its input: the action and the binding it
/// replaces (an index into `Bindings::binding`), `None` to add one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Capture {
    /// The action.
    pub action: crate::actions::Action,
    /// The binding replaced.
    pub replace: Option<usize>,
}

/// What the menus read and change, borrowed for one frame.
pub(crate) struct MenuInputs<'a> {
    /// The world (time of day, the day running).
    pub world: &'a World,
    /// The world seed.
    pub seed: u64,
    /// The dev toggles.
    pub dev: DevToggles<'a>,
    /// The settings pages' targets.
    pub settings: SettingsInputs<'a>,
}

/// The menus' state.
pub(crate) struct Menu {
    /// Which screen is open.
    pub state: state::MenuState,
    /// The pack's theme.
    pub theme: Arc<theme::Theme>,
    /// The save slots (read when the Save or Load screen opens).
    pub saves: saves::SaveList,
    /// The New world form.
    pub form: world_form::WorldForm,
    /// The Save screen's slot name.
    pub save_name: String,
    /// A delete or overwrite waiting for its second click.
    pub confirm: Option<PathBuf>,
    /// The last result (a save, a load, a refusal), shown on the menus.
    pub status: String,
    /// A settings page changed something: save when the settings screen
    /// closes.
    pub dirty: bool,
    /// The Video tab's Apply was pressed: the app takes the saved machine
    /// settings this frame (as when the settings screen closes).
    pub apply: bool,
    /// A rebind waiting for its input.
    pub capture: Option<Capture>,
    /// The modifier key pressed while a rebind waits (bound alone if it
    /// is released first).
    pub capture_modifier: Option<crate::actions::Input>,
    /// The bindings' conflicts (`None`: to be listed again).
    pub conflicts: Option<Vec<(crate::actions::Binding, crate::actions::Binding)>>,
    /// The Multiplayer screen's address and port.
    pub net_address: String,
    /// See [`Menu::net_address`].
    pub net_port: String,
}

impl Menu {
    /// The menus for a session whose saves live in `saves_dir`, at the
    /// title screen when `title`.
    pub(crate) fn new(theme: Arc<theme::Theme>, title: bool, saves_dir: &Path) -> Self {
        Self {
            state: state::MenuState::new(title),
            theme,
            saves: saves::SaveList::of(saves_dir),
            form: world_form::WorldForm::default(),
            save_name: String::new(),
            confirm: None,
            status: String::new(),
            dirty: false,
            apply: false,
            capture: None,
            capture_modifier: None,
            conflicts: None,
            net_address: "127.0.0.1".into(),
            net_port: lithium_net::DEFAULT_PORT.to_string(),
        }
    }

    /// Open `screen`; the Save and Load screens read the slots again, the
    /// Save screen proposes `current` (the slot F5 writes).
    pub(crate) fn open(&mut self, screen: Screen, current: &Path) -> Transition {
        self.confirm = None;
        self.capture = None;
        self.conflicts = None;
        self.status.clear();
        if matches!(screen, Screen::Save | Screen::Load | Screen::Title) {
            self.saves.refresh();
        }
        if screen == Screen::Save {
            self.save_name = current
                .file_stem()
                .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        }
        self.state.open(screen)
    }
}

/// Draw the open screen, if any; returns what the player asked for.
pub(crate) fn ui(ctx: &egui::Context, menu: &mut Menu, inputs: &mut MenuInputs<'_>) -> MenuAction {
    let Some(screen) = menu.state.top() else {
        return MenuAction::None;
    };
    screens::backdrop(ctx, &menu.theme);
    screens::show(ctx, screen, menu, inputs)
}
