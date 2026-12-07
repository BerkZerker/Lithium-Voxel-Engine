//! The A/B registry (`docs/systems/settings.md` "A/B panel"): one list of
//! setting descriptors the overlay's A/B panel (F3) draws, flips (F4) and
//! times.
//!
//! An [`AbField`] names a choice, its [`AbKind`] (toggle, choice, range)
//! and how to read and write it on an [`AbTarget`] (the session's render
//! settings, world, camera, machine settings, simulation, glider and the
//! water's look); every change shows the next frame. The reference
//! client's fields are [`builtin`]; a game pushes its own onto the
//! [`AbRegistry`] (`docs/systems/extending.md`, "The A/B panel"). Getters
//! and setters are closures, so a game field can reach its own state
//! through what it captures.
//!
//! Setters change presentation and machine settings directly; a field that
//! changes the world (time of day) issues a command through `World::issue`,
//! like the keys and the overlay do.

use lithium_core::World;
use lithium_render::{Camera, RenderSettings};

use crate::settings::LiveSettings;

pub mod builtin;
pub(crate) mod glider_fields;
pub mod looks;
pub(crate) mod meter;
pub mod pack_save;
pub(crate) mod panel;
pub(crate) mod smoke_fields;
pub mod water;
pub(crate) mod water_fields;

/// A field's value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AbValue {
    /// A [`AbKind::Toggle`].
    Bool(bool),
    /// An index into a [`AbKind::Choice`]'s options.
    Index(usize),
    /// A [`AbKind::Range`] value.
    Number(f32),
}

/// What kind of control a field is.
#[derive(Debug, Clone, PartialEq)]
pub enum AbKind {
    /// On or off.
    Toggle,
    /// One of these options (display names).
    Choice(Vec<String>),
    /// A number in `min..=max`, shown as a slider.
    Range {
        /// Lowest value.
        min: f32,
        /// Highest value.
        max: f32,
    },
}

/// Reads a field's value.
pub type AbGetter = Box<dyn Fn(&AbTarget<'_>) -> AbValue>;
/// Writes a field's value; returns a status line (empty: none).
pub type AbSetter = Box<dyn Fn(&mut AbTarget<'_>, AbValue) -> String>;

/// One setting the A/B panel lists.
pub struct AbField {
    /// Display name, unique in the registry.
    pub name: String,
    /// Section heading the panel groups it under.
    pub group: &'static str,
    /// The control.
    pub kind: AbKind,
    /// One line of hover help.
    pub help: &'static str,
    /// Reads the value.
    pub get: AbGetter,
    /// Writes the value (the next frame shows it).
    pub set: AbSetter,
    /// Whether a value is acceptable now (`None`: every value). A choice
    /// option it refuses is listed disabled with `refused_note`.
    pub accepts: Option<fn(&AbTarget<'_>, AbValue) -> bool>,
    /// Why `accepts` refused (shown on the disabled option).
    pub refused_note: &'static str,
    /// The command line flag that sets it at start (named in "copy as
    /// look.toml"'s comments), e.g. `--clouds`; empty when none.
    pub flag: &'static str,
    /// The key of the content pack's files that holds its default, which
    /// "save to pack" writes ([`pack_save`]).
    pub pack: Option<PackKey>,
}

/// A key of one of the content pack's TOML files: `[table]` (dotted for
/// nested tables) `key` in `file`. A toggle saves as a boolean, a choice
/// as its index, a range as its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackKey {
    /// The file in the pack's directory, e.g. `sky.toml`.
    pub file: &'static str,
    /// The table, e.g. `clouds`.
    pub table: &'static str,
    /// The key, e.g. `coverage`.
    pub key: &'static str,
}

impl AbField {
    /// A live field read and written by `get` and `set`.
    pub fn live(
        group: &'static str,
        name: impl Into<String>,
        kind: AbKind,
        get: impl Fn(&AbTarget<'_>) -> AbValue + 'static,
        set: impl Fn(&mut AbTarget<'_>, AbValue) -> String + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            group,
            kind,
            help: "",
            get: Box::new(get),
            set: Box::new(set),
            accepts: None,
            refused_note: "",
            flag: "",
            pack: None,
        }
    }

    /// Saved by "save to pack" as `key` of `[table]` in the pack's `file`.
    pub fn pack(mut self, file: &'static str, table: &'static str, key: &'static str) -> Self {
        self.pack = Some(PackKey { file, table, key });
        self
    }

    /// With hover help.
    pub fn help(mut self, help: &'static str) -> Self {
        self.help = help;
        self
    }

    /// With its command line flag.
    pub fn flag(mut self, flag: &'static str) -> Self {
        self.flag = flag;
        self
    }

    /// Refusing values `accepts` rejects, with `note` on them.
    pub fn accepting(
        mut self,
        accepts: fn(&AbTarget<'_>, AbValue) -> bool,
        note: &'static str,
    ) -> Self {
        self.accepts = Some(accepts);
        self.refused_note = note;
        self
    }

    /// The current value.
    pub fn get(&self, t: &AbTarget<'_>) -> AbValue {
        (self.get)(t)
    }

    /// Whether `v` can be set now.
    pub fn accepts(&self, t: &AbTarget<'_>, v: AbValue) -> bool {
        self.accepts.is_none_or(|f| f(t, v))
    }

    /// Set `v`; returns the status line. Refused values change nothing.
    pub fn set(&self, t: &mut AbTarget<'_>, v: AbValue) -> String {
        if !self.accepts(t, v) {
            return format!("{}: {}", self.name, self.refused_note);
        }
        (self.set)(t, v)
    }

    /// `v` as text: "on", an option's name, or the number.
    pub fn format(&self, v: AbValue, out: &mut String) {
        use std::fmt::Write as _;
        match (v, &self.kind) {
            (AbValue::Bool(b), _) => out.push_str(if b { "on" } else { "off" }),
            (AbValue::Index(i), AbKind::Choice(o)) => {
                out.push_str(o.get(i).map_or("?", String::as_str));
            }
            (AbValue::Index(i), _) => {
                let _ = write!(out, "#{i}");
            }
            (AbValue::Number(x), _) => {
                let _ = write!(out, "{x:.2}");
            }
        }
    }
}

/// Everything the fields read and write: the session's state, borrowed
/// for one read or one change.
pub struct AbTarget<'a> {
    /// The render settings (presentation; most fields).
    pub render: &'a mut RenderSettings,
    /// The world: read freely, changed only through `World::issue`.
    pub world: &'a mut World,
    /// The camera (field of view).
    pub camera: &'a mut Camera,
    /// Machine settings and presets.
    pub machine: &'a mut LiveSettings,
    /// The water's live look (spray, rings, waves, edges, drawing),
    /// copied into the renderer and the simulation each frame.
    pub water: &'a mut water::WaterLive,
    /// The session's simulation (`None` with `--no-sim`).
    pub simulation: Option<&'a mut lithium_sim::Simulation>,
    /// The glider's steering and numbers (`crate::glider`).
    pub glider: &'a mut crate::glider::GliderLive,
}

/// The fields the A/B panel lists, in order.
#[derive(Default)]
pub struct AbRegistry {
    fields: Vec<AbField>,
}

impl AbRegistry {
    /// Add `field` at the end; a field of the same name is replaced in
    /// place (a game overrides a built-in).
    pub fn push(&mut self, field: AbField) {
        match self.fields.iter_mut().find(|f| f.name == field.name) {
            Some(f) => *f = field,
            None => self.fields.push(field),
        }
    }

    /// Remove the field called `name`, if any.
    pub fn remove(&mut self, name: &str) {
        self.fields.retain(|f| f.name != name);
    }

    /// Every field, in panel order.
    pub fn fields(&self) -> &[AbField] {
        &self.fields
    }

    /// Index of the field called `name`.
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name == name)
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::args as tests_args;
