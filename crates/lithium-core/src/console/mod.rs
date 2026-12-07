//! Console commands: slash-command `/name args...` lines typed in a
//! game's console, passed on the command line (`--command`) or sent by a
//! script (`docs/systems/console.md`).
//!
//! A [`Console`] is a registry of named commands, each with one or more
//! *forms* (lists of typed [`Arg`]s), help text and a handler. It parses
//! a line into a call or a clear [`ConsoleError`], lists usage and help,
//! and offers tab completion ([`Console::complete`]). It is generic over
//! the context `C` its handlers act on (a game's client state), so the
//! engine and a game register into the same registry, and
//! [`Console::adopt`] moves commands written for a narrower context (the
//! world built-ins, [`ConsoleWorld`]) into a wider one.
//!
//! Console commands are not world commands: a handler that changes the
//! world issues a [`crate::CommandKind`] through [`crate::World::issue`],
//! so the change is logged, recorded and replayed and its integer fields
//! are what a replay sees; the typed line itself is never recorded.

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;

mod args;
mod parse;
mod world;

#[cfg(test)]
mod tests;

pub use args::{Arg, ArgKind, Args, Coord, Coords, Value};
pub use world::{ConsoleWorld, MAX_FILL_M3, register_world_commands};

/// What a handler does with a parsed line: the text to show, or why it
/// refused.
pub type Handler<C> = Arc<dyn Fn(&mut C, &Args) -> Result<String, String> + Send + Sync>;

/// The name of the built-in help command.
const HELP: &str = "help";

/// A command's declaration: its name, help and the forms it accepts.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandSpec {
    /// The word after `/`.
    pub name: String,
    /// One line on what it does (`/help` lists it).
    pub help: String,
    /// The argument lists it accepts, tried in order; the first that
    /// matches is the call's [`Args::form`].
    pub forms: Vec<Vec<Arg>>,
}

impl CommandSpec {
    /// A command `name` with `help` and no forms yet (one without forms
    /// takes no arguments).
    pub fn new(name: &str, help: &str) -> Self {
        Self {
            name: name.to_owned(),
            help: help.to_owned(),
            forms: Vec::new(),
        }
    }

    /// Add a form.
    pub fn form(mut self, args: Vec<Arg>) -> Self {
        self.forms.push(args);
        self
    }

    /// The forms (one empty form when none were declared).
    fn forms(&self) -> &[Vec<Arg>] {
        const NONE: &[Vec<Arg>] = &[Vec::new()];
        if self.forms.is_empty() {
            NONE
        } else {
            &self.forms
        }
    }

    /// One usage line per form: `/time set <hours>`.
    pub fn usage(&self) -> Vec<String> {
        self.forms()
            .iter()
            .map(|f| {
                let mut s = format!("/{}", self.name);
                for a in f {
                    s.push(' ');
                    s.push_str(&a.usage());
                }
                s
            })
            .collect()
    }

    fn check(&self) -> Result<(), RegisterError> {
        let bad = |reason: &str| RegisterError::BadForm(self.name.clone(), reason.to_owned());
        for form in &self.forms {
            let mut optional = false;
            for (i, a) in form.iter().enumerate() {
                if optional && !a.optional {
                    return Err(bad("a required argument after an optional one"));
                }
                optional |= a.optional;
                if matches!(a.kind, ArgKind::Text) && i + 1 != form.len() {
                    return Err(bad("a text argument that is not the last"));
                }
                if matches!(&a.kind, ArgKind::Choice(o) if o.is_empty()) {
                    return Err(bad("a choice without options"));
                }
            }
        }
        Ok(())
    }
}

/// Why a command could not be registered.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum RegisterError {
    /// Another command has this name.
    #[error("console command /{0} is already registered")]
    Duplicate(String),
    /// Names are lower-case letters, digits, `_`, `-`, `.` and `:`,
    /// starting with a letter.
    #[error("console command name {0:?} is not lower-case letters, digits, _ - . or :")]
    BadName(String),
    /// A form is malformed.
    #[error("console command /{0}: {1}")]
    BadForm(String, String),
}

/// Why a line did not run.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum ConsoleError {
    /// Nothing typed.
    #[error("type a command; /help lists them")]
    Empty,
    /// The line could not be split into words.
    #[error("{0}")]
    Syntax(String),
    /// No command has this name.
    #[error("unknown command /{name}{}", suggestion.as_ref().map(|s| format!(" (did you mean /{s}?)")).unwrap_or_default())]
    Unknown {
        /// The name typed.
        name: String,
        /// The registered name it is closest to, if any is close.
        suggestion: Option<String>,
    },
    /// The arguments fit none of the command's forms.
    #[error("{message}; usage: {}", usage.join(" or "))]
    Usage {
        /// What was wrong, for the form that got furthest.
        message: String,
        /// The command's usage lines.
        usage: Vec<String>,
    },
    /// The handler refused.
    #[error("{0}")]
    Failed(String),
}

/// Tab completion for a line: replace `line[start..]` with one of the
/// candidates (sorted).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completion {
    /// Byte offset of the word being completed.
    pub start: usize,
    /// Words that fit there and start with what is typed.
    pub candidates: Vec<String>,
}

impl Completion {
    /// The longest prefix every candidate shares (what one Tab press
    /// can fill in without choosing).
    pub fn common_prefix(&self) -> &str {
        let Some(first) = self.candidates.first() else {
            return "";
        };
        let mut n = first.len();
        for c in &self.candidates[1..] {
            n = n.min(
                first
                    .char_indices()
                    .zip(c.chars())
                    .take_while(|((_, a), b)| a == b)
                    .last()
                    .map_or(0, |((i, a), _)| i + a.len_utf8()),
            );
        }
        &first[..n]
    }
}

struct Entry<C: ?Sized> {
    spec: CommandSpec,
    handler: Handler<C>,
}

/// The console command registry over context `C` (see the module docs).
pub struct Console<C: ?Sized> {
    commands: BTreeMap<String, Entry<C>>,
}

impl<C: ?Sized> std::fmt::Debug for Console<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.commands.keys()).finish()
    }
}

impl<C: ?Sized> Default for Console<C> {
    fn default() -> Self {
        Self {
            commands: BTreeMap::new(),
        }
    }
}

/// A line parsed against the registry, ready to run on a context (the
/// registry need not be borrowed while it runs).
pub struct Prepared<C: ?Sized> {
    handler: Option<Handler<C>>,
    args: Args,
    text: String,
}

impl<C: ?Sized> Prepared<C> {
    /// The parsed arguments.
    pub fn args(&self) -> &Args {
        &self.args
    }

    /// Run the handler on `ctx`; returns what to show.
    pub fn run(self, ctx: &mut C) -> Result<String, ConsoleError> {
        match self.handler {
            Some(h) => h(ctx, &self.args).map_err(ConsoleError::Failed),
            None => Ok(self.text),
        }
    }
}

fn valid_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-.:".contains(c))
}

/// The line without its leading `/` and the byte offset where the rest
/// starts.
fn body(line: &str) -> (&str, usize) {
    let lead = line.len() - line.trim_start().len();
    let rest = &line[lead..];
    match rest.strip_prefix('/') {
        Some(r) => (r, lead + 1),
        None => (rest, lead),
    }
}

impl<C: ?Sized> Console<C> {
    /// An empty registry (`/help` is always there).
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `spec` with `handler`.
    pub fn register(
        &mut self,
        spec: CommandSpec,
        handler: impl Fn(&mut C, &Args) -> Result<String, String> + Send + Sync + 'static,
    ) -> Result<(), RegisterError> {
        self.register_arc(spec, Arc::new(handler))
    }

    fn register_arc(
        &mut self,
        spec: CommandSpec,
        handler: Handler<C>,
    ) -> Result<(), RegisterError> {
        if !valid_name(&spec.name) {
            return Err(RegisterError::BadName(spec.name));
        }
        if spec.name == HELP || self.commands.contains_key(&spec.name) {
            return Err(RegisterError::Duplicate(spec.name));
        }
        spec.check()?;
        self.commands
            .insert(spec.name.clone(), Entry { spec, handler });
        Ok(())
    }

    /// Move every command of `other` into this registry, its handlers
    /// called on the part of `C` that `project` returns (the world
    /// built-ins over [`ConsoleWorld`] into a client's console).
    pub fn adopt<D: ?Sized + 'static>(
        &mut self,
        other: Console<D>,
        project: fn(&mut C) -> &mut D,
    ) -> Result<(), RegisterError>
    where
        C: 'static,
    {
        for (_, e) in other.commands {
            let h = e.handler;
            self.register_arc(
                e.spec,
                Arc::new(move |c: &mut C, a: &Args| h(project(c), a)),
            )?;
        }
        Ok(())
    }

    /// Whether a command is named `name`.
    pub fn contains(&self, name: &str) -> bool {
        name == HELP || self.commands.contains_key(name)
    }

    /// Every command's name, sorted (with `help`).
    pub fn names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.commands.keys().map(String::as_str).collect();
        v.push(HELP);
        v.sort_unstable();
        v
    }

    /// The declaration of `name`.
    pub fn spec(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.get(name).map(|e| &e.spec)
    }

    /// `/help`: every command with its one line; `/help name`: its usage
    /// lines and help.
    pub fn help(&self, name: Option<&str>) -> Result<String, ConsoleError> {
        let help_usage = "/help [command]";
        match name {
            None => {
                let mut out = String::from("commands (/help NAME for one):");
                for e in self.commands.values() {
                    out.push_str(&format!("\n/{} - {}", e.spec.name, e.spec.help));
                }
                out.push_str(&format!("\n{help_usage} - list commands or show one"));
                Ok(out)
            }
            Some(HELP) => Ok(format!("{help_usage}\nlist commands or show one")),
            Some(n) => {
                let n = n.strip_prefix('/').unwrap_or(n);
                let e = self.commands.get(n).ok_or_else(|| self.unknown(n))?;
                Ok(format!("{}\n{}", e.spec.usage().join("\n"), e.spec.help))
            }
        }
    }

    fn unknown(&self, name: &str) -> ConsoleError {
        let suggestion = self
            .names()
            .into_iter()
            .map(|n| (edit_distance(name, n), n))
            .filter(|&(d, n)| d <= 2.max(n.len() / 3) || n.starts_with(name))
            .min()
            .map(|(_, n)| n.to_owned());
        ConsoleError::Unknown {
            name: name.to_owned(),
            suggestion,
        }
    }

    /// Parse `line` (`/` optional) into a call.
    pub fn prepare(&self, line: &str) -> Result<Prepared<C>, ConsoleError> {
        let (body, _) = body(line);
        let tokens = parse::tokenize(body).map_err(ConsoleError::Syntax)?;
        let Some((first, rest)) = tokens.split_first() else {
            return Err(ConsoleError::Empty);
        };
        let name = first.text.as_str();
        if name == HELP {
            let text = match rest {
                [] => self.help(None)?,
                [n] => self.help(Some(&n.text))?,
                _ => {
                    return Err(ConsoleError::Usage {
                        message: format!("unexpected `{}`", rest[1].text),
                        usage: vec!["/help [command]".into()],
                    });
                }
            };
            return Ok(Prepared {
                handler: None,
                args: Args::default(),
                text,
            });
        }
        let e = self.commands.get(name).ok_or_else(|| self.unknown(name))?;
        let mut best: Option<parse::Mismatch> = None;
        for (i, form) in e.spec.forms().iter().enumerate() {
            match parse::match_form(form, i, rest, body) {
                Ok(args) => {
                    return Ok(Prepared {
                        handler: Some(e.handler.clone()),
                        args,
                        text: String::new(),
                    });
                }
                Err(m) => {
                    if best.as_ref().is_none_or(|b| m.matched > b.matched) {
                        best = Some(m);
                    }
                }
            }
        }
        Err(ConsoleError::Usage {
            message: best.map(|m| m.message).unwrap_or_default(),
            usage: e.spec.usage(),
        })
    }

    /// Parse and run `line` on `ctx` (when the registry is not part of
    /// `ctx`; otherwise [`Console::prepare`] and [`Prepared::run`]).
    pub fn run(&self, ctx: &mut C, line: &str) -> Result<String, ConsoleError> {
        self.prepare(line)?.run(ctx)
    }

    /// The usage lines of the command `line` names, for a hint under the
    /// input while typing.
    pub fn hint(&self, line: &str) -> Vec<String> {
        let (body, _) = body(line);
        let name = body.split_whitespace().next().unwrap_or("");
        if name == HELP {
            return vec!["/help [command]".into()];
        }
        self.spec(name).map(CommandSpec::usage).unwrap_or_default()
    }

    /// Tab completion at the end of `line`: command names for the first
    /// word, then the literals, choices, booleans and `~` the command's
    /// forms accept at that word.
    pub fn complete(&self, line: &str) -> Completion {
        let (body, offset) = body(line);
        let Ok(tokens) = parse::tokenize(body) else {
            return Completion::default();
        };
        let ends_open = body.is_empty() || body.ends_with(char::is_whitespace);
        let (before, current, start) = if ends_open {
            (&tokens[..], "", offset + body.len())
        } else {
            let (last, before) = tokens
                .split_last()
                .expect("a body not ending open has a word");
            (before, last.text.as_str(), offset + last.start)
        };
        let mut words: Vec<&str> = match before.split_first() {
            None => self.names(),
            Some((name, _)) if name.text == HELP => {
                if before.len() == 1 {
                    self.names()
                } else {
                    Vec::new()
                }
            }
            Some((name, args)) => match self.commands.get(&name.text) {
                Some(e) => e
                    .spec
                    .forms()
                    .iter()
                    .filter_map(|f| parse::suggest_at(f, args, args.len()))
                    .flatten()
                    .collect(),
                None => Vec::new(),
            },
        };
        words.retain(|w| w.starts_with(current));
        words.sort_unstable();
        words.dedup();
        Completion {
            start,
            candidates: words.into_iter().map(str::to_owned).collect(),
        }
    }
}

/// Levenshtein distance (short names only).
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + (ca != cb) as usize).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}
