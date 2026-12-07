//! The reference client's console (`docs/systems/console.md`): the
//! engine's command registry (`lithium_core::console`) over the client
//! ([`Host`]), with the client's own commands (`commands.rs`), and the
//! state of the chat-style input line: what is typed, the history, tab
//! completion and the output log (`ui.rs` paints it).
//!
//! The same registry runs the lines of `--command` at start, in the
//! window ([`crate::app`]) and offscreen ([`OffscreenHost`]).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use glam::DVec3;
use lithium_core::console::{Completion, Console, ConsoleWorld};

use crate::scene::Scene;

mod commands;
pub(crate) mod ui;

#[cfg(test)]
mod tests;

/// Lines the output log keeps.
const LOG_LINES: usize = 64;
/// Commands the history keeps.
const HISTORY: usize = 64;
/// How long a line stays in the log after it was written while the
/// console is closed, before it fades.
const SHOWN: Duration = Duration::from_secs(10);

/// What the client's commands need: the world commands' context plus
/// the scene, the player, the hotbar and the save slots. The window
/// (`App`) and offscreen runs ([`OffscreenHost`]) implement it.
pub(crate) trait Host: ConsoleWorld {
    /// The world part, for commands written over [`ConsoleWorld`] (the
    /// engine's and a game's).
    fn as_world(&mut self) -> &mut (dyn ConsoleWorld + 'static);
    /// The scene.
    fn scene(&mut self) -> &mut Scene;
    /// The player entity's serial, if there is a player.
    fn player(&self) -> Option<lithium_entity::EntityId>;
    /// Whether the player walks (true) or flies; `None` without a
    /// player's input (offscreen).
    fn walking(&mut self) -> Option<&mut bool>;
    /// Put item `item` (an index into the pack's items) on the hotbar
    /// and select it; `Err` without a hotbar (offscreen).
    fn give(&mut self, item: usize) -> Result<String, String>;
    /// The directory of the save slots.
    fn saves_dir(&self) -> PathBuf;
    /// The current slot (what `/save` without a name writes).
    fn save_path(&self) -> PathBuf;
    /// Save the world to `path`, which becomes the current slot.
    fn save_to(&mut self, path: PathBuf) -> Result<String, String>;
    /// Replace the world with the save at `path` (the current slot after).
    fn load_from(&mut self, path: PathBuf) -> Result<String, String>;
    /// Multiplayer (`/host`, `/join`, `/leave`, `/players`; networking.md
    /// §3): `Err` where there is no window to play in.
    fn network(&mut self, _what: NetRequest) -> Result<String, String> {
        Err("multiplayer needs the window".into())
    }
}

/// What the multiplayer console commands ask the host.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum NetRequest {
    /// Host on this port.
    Host(u16),
    /// Join this address.
    Join(String),
    /// Stop hosting or leave the server.
    Leave,
    /// Who is in the game.
    Players,
    /// Write an invite to this secure game, valid this many hours.
    Invite(f64),
}

/// The host as the registry's handlers take it.
pub(crate) type Dyn = dyn Host + 'static;

/// The client's console registry: its own commands, the engine's world
/// commands and the game's ([`crate::Game::console`]).
pub(crate) fn registry(scene: &Scene) -> Console<dyn Host> {
    let mut c: Console<dyn Host> = Console::new();
    let mut world: Console<dyn ConsoleWorld> = Console::new();
    if let Err(e) =
        lithium_core::console::register_world_commands(&mut world, &scene.world.materials)
    {
        log::error!("console: {e}");
    }
    (crate::game().console)(&mut world);
    if let Err(e) = commands::register(&mut c, &scene.pack.items) {
        log::error!("console: {e}");
    }
    if let Err(e) = c.adopt(world, |h: &mut Dyn| h.as_world()) {
        log::error!("console: {e}");
    }
    c
}

/// Where `~` is: the player's feet, else the camera.
pub(crate) fn origin(scene: &Scene, feet: Option<DVec3>) -> DVec3 {
    feet.unwrap_or(scene.camera.position)
}

/// Run `line` on `host` with `registry`: what to show, or the error.
pub(crate) fn run(registry: &Console<Dyn>, host: &mut Dyn, line: &str) -> Result<String, String> {
    let call = registry.prepare(line).map_err(|e| e.to_string())?;
    call.run(host).map_err(|e| e.to_string())
}

/// What kind of log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineKind {
    /// The command as typed.
    Echo,
    /// A command's output.
    Output,
    /// A refusal or a parse error.
    Error,
}

/// One line of the output log.
#[derive(Debug, Clone)]
pub(crate) struct LogLine {
    /// The text.
    pub text: String,
    /// What it is.
    pub kind: LineKind,
    /// When it was written.
    pub at: Instant,
}

/// The console's state: open or not, the input, history, completion and
/// the log.
pub(crate) struct ConsoleState {
    /// The commands.
    pub registry: Console<dyn Host>,
    /// The input line shows and takes the keys.
    pub open: bool,
    /// What is typed (without the leading `/`).
    pub input: String,
    /// The mouse was grabbed when the console opened (grab it again on
    /// closing).
    pub regrab: bool,
    /// The input field should take the keyboard focus (set on opening).
    pub focus: bool,
    /// Tab or the history replaced the input: the cursor goes to its end.
    pub cursor_end: bool,
    /// The candidates of the last Tab press, for showing them.
    pub candidates: Vec<String>,
    /// Lines run with Enter, oldest first.
    history: Vec<String>,
    /// Which history line is shown (`None`: the draft).
    history_at: Option<usize>,
    /// What was typed before Up went into the history.
    draft: String,
    /// The output log, oldest first.
    pub log: VecDeque<LogLine>,
    /// Lines of `--command` not run yet (they wait for the world).
    pub pending: Vec<String>,
}

impl ConsoleState {
    /// A closed console over `registry`, `pending` lines to run at start.
    pub(crate) fn new(registry: Console<dyn Host>, pending: Vec<String>) -> Self {
        Self {
            registry,
            open: false,
            input: String::new(),
            regrab: false,
            focus: false,
            cursor_end: false,
            candidates: Vec::new(),
            history: Vec::new(),
            history_at: None,
            draft: String::new(),
            log: VecDeque::new(),
            pending,
        }
    }

    /// Open the input line, empty.
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.focus = true;
        self.input.clear();
        self.candidates.clear();
        self.history_at = None;
    }

    /// Close the input line (the log fades on).
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.candidates.clear();
        let now = Instant::now();
        // Lines read while open fade from now.
        for l in &mut self.log {
            l.at = l.at.max(now - SHOWN / 2);
        }
    }

    /// Enter: the typed line, kept in the history (empty: nothing).
    pub(crate) fn take_line(&mut self) -> Option<String> {
        let line = std::mem::take(&mut self.input);
        self.candidates.clear();
        self.history_at = None;
        let line = line.trim().to_owned();
        if line.is_empty() || line == "/" {
            return None;
        }
        if self.history.last() != Some(&line) {
            self.history.push(line.clone());
            if self.history.len() > HISTORY {
                self.history.remove(0);
            }
        }
        Some(line)
    }

    /// Up: the previous history line.
    pub(crate) fn history_up(&mut self) {
        let i = match self.history_at {
            None if self.history.is_empty() => return,
            None => {
                self.draft = self.input.clone();
                self.history.len() - 1
            }
            Some(i) => i.saturating_sub(1),
        };
        self.history_at = Some(i);
        self.input = self.history[i].clone();
        self.cursor_end = true;
    }

    /// Down: the next history line, then the draft.
    pub(crate) fn history_down(&mut self) {
        let Some(i) = self.history_at else {
            return;
        };
        self.cursor_end = true;
        if i + 1 < self.history.len() {
            self.history_at = Some(i + 1);
            self.input = self.history[i + 1].clone();
        } else {
            self.history_at = None;
            self.input = std::mem::take(&mut self.draft);
        }
    }

    /// Tab: complete the word at the end. One candidate replaces it (and
    /// a space follows); several fill in their common prefix and are
    /// listed, and a Tab that adds nothing takes the first of them.
    pub(crate) fn tab(&mut self) {
        let line = format!("/{}", self.input.trim_start_matches('/'));
        let c: Completion = self.registry.complete(&line);
        if c.candidates.is_empty() {
            self.candidates.clear();
            return;
        }
        let typed = &line[c.start..];
        let fill = if c.candidates.len() == 1 {
            format!("{} ", c.candidates[0])
        } else if c.common_prefix().len() > typed.len() {
            c.common_prefix().to_owned()
        } else if !self.candidates.is_empty() && self.candidates == c.candidates {
            // A second Tab with nothing more in common: the first.
            format!("{} ", c.candidates[0])
        } else {
            typed.to_owned()
        };
        self.candidates = if c.candidates.len() == 1 {
            Vec::new()
        } else {
            c.candidates
        };
        // `start` counts the `/` this line added.
        self.input = format!("{}{fill}", &line[1..c.start]);
        self.cursor_end = true;
    }

    /// The usage lines of the command being typed.
    pub(crate) fn hint(&self) -> Vec<String> {
        self.registry.hint(&format!("/{}", self.input))
    }

    /// Add `text` (several lines split) to the log.
    pub(crate) fn push(&mut self, kind: LineKind, text: &str, now: Instant) {
        for line in text.lines() {
            self.log.push_back(LogLine {
                text: line.to_owned(),
                kind,
                at: now,
            });
        }
        while self.log.len() > LOG_LINES {
            self.log.pop_front();
        }
    }

    /// Echo `line` and log what running it gave.
    pub(crate) fn report(&mut self, line: &str, result: &Result<String, String>, now: Instant) {
        let shown = format!("/{}", line.trim_start_matches('/'));
        self.push(LineKind::Echo, &shown, now);
        match result {
            Ok(out) if !out.is_empty() => self.push(LineKind::Output, out, now),
            Ok(_) => {}
            Err(e) => self.push(LineKind::Error, e, now),
        }
    }

    /// Whether anything is to be drawn: the input, or log lines still
    /// fading.
    pub(crate) fn visible(&self, now: Instant) -> bool {
        self.open || self.log.back().is_some_and(|l| now - l.at < SHOWN)
    }
}

/// [`Host`] for an offscreen run: the scene, no player input, no
/// hotbar; saves and loads go straight to the scene.
pub(crate) struct OffscreenHost {
    /// The run's scene (moved in for the commands, out after).
    pub scene: Scene,
    /// The current slot.
    pub save_path: PathBuf,
}

impl ConsoleWorld for OffscreenHost {
    fn world(&mut self) -> &mut lithium_core::World {
        &mut self.scene.world
    }
    fn origin(&self) -> DVec3 {
        origin(&self.scene, None)
    }
    fn resume_day_length(&mut self) -> &mut u32 {
        &mut self.scene.day.resume_s
    }
}

impl Host for OffscreenHost {
    fn as_world(&mut self) -> &mut (dyn ConsoleWorld + 'static) {
        self
    }
    fn scene(&mut self) -> &mut Scene {
        &mut self.scene
    }
    fn player(&self) -> Option<lithium_entity::EntityId> {
        None
    }
    fn walking(&mut self) -> Option<&mut bool> {
        None
    }
    fn give(&mut self, _item: usize) -> Result<String, String> {
        Err("there is no hotbar offscreen".into())
    }
    fn saves_dir(&self) -> PathBuf {
        saves_dir(&self.save_path)
    }
    fn save_path(&self) -> PathBuf {
        self.save_path.clone()
    }
    fn save_to(&mut self, path: PathBuf) -> Result<String, String> {
        let s = self.scene.save_to(&path).map_err(|e| format!("{e:#}"))?;
        self.save_path = path;
        Ok(format!(
            "saved {} chunks to {}",
            s.chunks,
            self.save_path.display()
        ))
    }
    fn load_from(&mut self, path: PathBuf) -> Result<String, String> {
        let s = self
            .scene
            .load_from(&path, false)
            .map_err(|e| format!("{e:#}"))?;
        self.save_path = path;
        Ok(format!("loaded {} chunks", s.chunks))
    }
}

/// The directory of the slot at `save_path` (`.` for a bare name).
pub(crate) fn saves_dir(save_path: &std::path::Path) -> PathBuf {
    save_path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

/// Run `--command` lines offscreen on `scene` (moved in and back out);
/// a line that fails stops the run.
pub(crate) fn run_offscreen(
    scene: Scene,
    lines: &[String],
    save_path: PathBuf,
) -> anyhow::Result<Scene> {
    if lines.is_empty() {
        return Ok(scene);
    }
    let registry = registry(&scene);
    let mut host = OffscreenHost { scene, save_path };
    for line in lines {
        match run(&registry, &mut host, line) {
            Ok(out) => log::info!("/{}: {out}", line.trim_start_matches('/')),
            Err(e) => anyhow::bail!("--command {line:?}: {e}"),
        }
    }
    Ok(host.scene)
}
