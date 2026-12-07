//! The console in the window (`crate::console`): the app as the
//! commands' [`Host`], opening and closing the input line (the mouse is
//! free while it is open and the keys go to it), running a line, and
//! the `--command` lines once the world has streamed in.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use glam::DVec3;
use lithium_core::World;
use lithium_core::console::ConsoleWorld;

use super::App;
use crate::console::{self, Host};
use crate::scene::Scene;

/// `--command` lines wait at most this long for the view to stream in.
const PENDING_WAIT: Duration = Duration::from_secs(20);

impl ConsoleWorld for App {
    fn world(&mut self) -> &mut World {
        &mut self.scene.world
    }
    fn origin(&self) -> DVec3 {
        let feet = self.player.state(&self.scene).map(|(_, t)| t.position);
        console::origin(&self.scene, feet)
    }
    fn resume_day_length(&mut self) -> &mut u32 {
        &mut self.scene.day.resume_s
    }
}

impl Host for App {
    fn as_world(&mut self) -> &mut (dyn ConsoleWorld + 'static) {
        self
    }
    fn scene(&mut self) -> &mut Scene {
        &mut self.scene
    }
    fn player(&self) -> Option<lithium_entity::EntityId> {
        self.player.id
    }
    fn walking(&mut self) -> Option<&mut bool> {
        self.player.id.map(|_| &mut self.walking)
    }
    fn give(&mut self, item: usize) -> Result<String, String> {
        let bar = &mut self.hud.hotbar;
        // The slot already holding it, else the first empty one, else
        // the selected one.
        let slot = bar
            .slots
            .iter()
            .position(|s| *s == Some(item))
            .or_else(|| bar.slots.iter().position(Option::is_none))
            .unwrap_or(bar.selected);
        bar.set(slot, Some(item));
        bar.select(slot, Instant::now());
        self.reselect();
        let status = self.hud.save(&self.scene.pack.items);
        let label = self
            .scene
            .pack
            .items
            .items()
            .get(item)
            .map_or("", |i| i.label.as_str());
        if status.is_empty() {
            Ok(format!("{label} in slot {}", slot + 1))
        } else {
            Ok(format!("{label} in slot {} ({status})", slot + 1))
        }
    }
    fn saves_dir(&self) -> PathBuf {
        console::saves_dir(&self.save_path)
    }
    fn save_path(&self) -> PathBuf {
        self.save_path.clone()
    }
    fn save_to(&mut self, path: PathBuf) -> Result<String, String> {
        let previous = std::mem::replace(&mut self.save_path, path);
        if self.save() {
            self.menu.saves.refresh();
            Ok(self.edit.status.clone())
        } else {
            self.save_path = previous;
            Err(self.edit.status.clone())
        }
    }
    fn load_from(&mut self, path: PathBuf) -> Result<String, String> {
        if self.load_slot(path) {
            Ok(self.edit.status.clone())
        } else {
            Err(self.edit.status.clone())
        }
    }
    fn network(&mut self, what: console::NetRequest) -> Result<String, String> {
        match what {
            console::NetRequest::Host(port) => self
                .start_net(Some(port), None)
                .map_err(|e| format!("{e:#}")),
            console::NetRequest::Join(addr) => self
                .start_net(None, Some(&addr))
                .map_err(|e| format!("{e:#}")),
            console::NetRequest::Leave => Ok(self.leave_net()),
            console::NetRequest::Players => Ok(self.net.line()),
            console::NetRequest::Invite(hours) => {
                self.write_invite(hours).map_err(|e| format!("{e:#}"))
            }
        }
    }
}

impl App {
    /// The console action (`/`, T): open the input line, not over a
    /// menu.
    pub(super) fn open_console(&mut self) {
        if self.console.open || self.menu.state.is_open() {
            return;
        }
        self.set_inventory(false);
        self.console.regrab = self.grabbed;
        self.set_grab(false);
        self.console.open();
    }

    /// Close the input line; grab the mouse again if it was.
    pub(super) fn close_console(&mut self) {
        if !self.console.open {
            return;
        }
        self.console.close();
        if std::mem::take(&mut self.console.regrab) {
            self.set_grab(true);
        }
    }

    /// Run `line` and log it with what it gave.
    pub(super) fn run_command(&mut self, line: &str) {
        // A client's world changes only through the server: the world
        // commands are the host's (networking.md §7).
        let word = line
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if self.net.client().is_some() && ["time", "fill", "tp", "save", "load"].contains(&word) {
            let refused: Result<String, String> =
                Err(format!("/{word} runs on the server: the host's console"));
            self.console.report(line, &refused, Instant::now());
            return;
        }
        // The parsed call holds its handler: the registry is not
        // borrowed while it runs on the app.
        let result = match self.console.registry.prepare(line) {
            Ok(call) => call.run(self).map_err(|e| e.to_string()),
            Err(e) => Err(e.to_string()),
        };
        match &result {
            Ok(out) => log::info!("/{}: {out}", line.trim_start_matches('/')),
            Err(e) => log::warn!("/{}: {e}", line.trim_start_matches('/')),
        }
        self.console.report(line, &result, Instant::now());
    }

    /// Run the `--command` lines once the view has streamed in (or the
    /// wait ran out), in order.
    pub(super) fn run_pending_commands(&mut self) {
        if self.console.pending.is_empty() {
            return;
        }
        let loaded = self.scene.streamer.stats().fully_loaded();
        if !loaded && self.started.elapsed() < PENDING_WAIT {
            return;
        }
        for line in std::mem::take(&mut self.console.pending) {
            self.run_command(&line);
        }
    }

    /// What the console's painting asked for.
    pub(super) fn console_action(&mut self, a: console::ui::ConsoleAction) {
        if let Some(line) = a.submit {
            self.run_command(&line);
        }
        if a.close {
            self.close_console();
        }
    }
}
