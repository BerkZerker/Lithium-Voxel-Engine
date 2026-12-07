//! Which menu screen is open (`docs/systems/gui.md` "Menus"): a stack
//! of screens, pure logic so its transitions are tested headless. An
//! empty stack is play; the title screen is the stack's floor while no
//! world is being played, so Esc and Back never leave it for play.

/// A menu screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    /// The title screen at launch: play, continue, new world, load,
    /// settings, quit.
    Title,
    /// Esc while playing: resume, settings, world, save, load, dev, quit
    /// to title, quit.
    Pause,
    /// Video, audio, camera and controls.
    Settings,
    /// The world's time of day and day, its seed (pause menu).
    World,
    /// A new world's seed and options.
    NewWorld,
    /// Save the world into a slot.
    Save,
    /// Load, delete or share a slot.
    Load,
    /// Dev toggles: the F1 overlay, the A/B panel, the performance
    /// overlay, vsync.
    Dev,
    /// Host a game, join one, leave (networking.md §3).
    Multiplayer,
}

/// The settings screen's tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    /// Quality and look.
    #[default]
    Video,
    /// Volumes, mute, music.
    Audio,
    /// Field of view, mouse sensitivity, invert.
    Camera,
    /// Rebinding.
    Controls,
}

impl SettingsTab {
    /// Every tab, in order.
    pub(crate) const ALL: [SettingsTab; 4] = [
        SettingsTab::Video,
        SettingsTab::Audio,
        SettingsTab::Camera,
        SettingsTab::Controls,
    ];

    /// The tab's label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            SettingsTab::Video => "Video",
            SettingsTab::Audio => "Audio",
            SettingsTab::Camera => "Camera",
            SettingsTab::Controls => "Controls",
        }
    }
}

/// What a transition did to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transition {
    /// Nothing changed for play.
    None,
    /// A menu opened over play: release the mouse, pause.
    Opened,
    /// The last menu closed: play resumes (grab the mouse).
    Closed,
}

/// The open screens, innermost last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MenuState {
    stack: Vec<Screen>,
    /// The settings screen's tab.
    pub tab: SettingsTab,
}

impl MenuState {
    /// At the title screen (`title`), else playing.
    pub(crate) fn new(title: bool) -> Self {
        Self {
            stack: if title {
                vec![Screen::Title]
            } else {
                Vec::new()
            },
            tab: SettingsTab::default(),
        }
    }

    /// The screen shown, `None` while playing.
    pub(crate) fn top(&self) -> Option<Screen> {
        self.stack.last().copied()
    }

    /// Whether a menu is open.
    pub(crate) fn is_open(&self) -> bool {
        !self.stack.is_empty()
    }

    /// Whether the world waits (single player: every menu pauses it).
    pub(crate) fn pauses_sim(&self) -> bool {
        self.is_open()
    }

    /// Open `screen` over the current one.
    pub(crate) fn open(&mut self, screen: Screen) -> Transition {
        let was_open = self.is_open();
        if self.top() != Some(screen) {
            self.stack.push(screen);
        }
        if was_open {
            Transition::None
        } else {
            Transition::Opened
        }
    }

    /// Back to the previous screen; the title screen stays.
    pub(crate) fn back(&mut self) -> Transition {
        match self.stack.as_slice() {
            [] | [Screen::Title] => Transition::None,
            [_] => {
                self.stack.clear();
                Transition::Closed
            }
            _ => {
                self.stack.pop();
                Transition::None
            }
        }
    }

    /// Esc: the pause menu while playing, else back.
    pub(crate) fn escape(&mut self) -> Transition {
        if self.is_open() {
            self.back()
        } else {
            self.open(Screen::Pause)
        }
    }

    /// Close every screen and play.
    pub(crate) fn play(&mut self) -> Transition {
        if self.stack.is_empty() {
            return Transition::None;
        }
        self.stack.clear();
        Transition::Closed
    }

    /// Back to the title screen.
    pub(crate) fn back_to_title(&mut self) -> Transition {
        let was_open = self.is_open();
        self.stack.clear();
        self.stack.push(Screen::Title);
        if was_open {
            Transition::None
        } else {
            Transition::Opened
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn esc_pauses_and_resumes_and_backs_out_of_sub_screens() {
        let mut m = MenuState::new(false);
        assert!(!m.is_open() && !m.pauses_sim());
        assert_eq!(m.escape(), Transition::Opened);
        assert_eq!(m.top(), Some(Screen::Pause));
        assert!(m.pauses_sim());
        assert_eq!(m.open(Screen::Settings), Transition::None);
        assert_eq!(m.open(Screen::Settings), Transition::None, "no duplicate");
        assert_eq!(m.escape(), Transition::None);
        assert_eq!(m.top(), Some(Screen::Pause));
        assert_eq!(m.escape(), Transition::Closed);
        assert_eq!(m.top(), None);
    }

    #[test]
    fn the_title_screen_is_the_floor() {
        let mut m = MenuState::new(true);
        assert!(m.top() == Some(Screen::Title) && m.pauses_sim());
        assert_eq!(m.escape(), Transition::None);
        assert_eq!(m.top(), Some(Screen::Title));
        m.open(Screen::Load);
        assert_eq!(m.back(), Transition::None);
        assert_eq!(m.top(), Some(Screen::Title));
        assert_eq!(m.back(), Transition::None, "back never leaves the title");
        assert_eq!(m.play(), Transition::Closed);
        assert!(!m.is_open());
    }

    #[test]
    fn quit_to_title_and_play_again() {
        let mut m = MenuState::new(false);
        assert_eq!(m.back_to_title(), Transition::Opened);
        assert_eq!(m.top(), Some(Screen::Title));
        let mut m = MenuState::new(false);
        m.escape();
        m.open(Screen::Save);
        assert_eq!(m.back_to_title(), Transition::None);
        assert_eq!(m.top(), Some(Screen::Title));
        m.open(Screen::NewWorld);
        assert_eq!(m.play(), Transition::Closed);
        assert_eq!(m.play(), Transition::None);
    }
}
