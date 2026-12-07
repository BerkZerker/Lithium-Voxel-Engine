//! Typed arguments of console commands: what a form declares
//! ([`Arg`], [`ArgKind`]), what a parsed line holds ([`Value`], [`Args`])
//! and coordinates with `~` relative parts ([`Coords`]).

use glam::DVec3;

/// What one argument accepts.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgKind {
    /// Exactly this word (a sub-command such as `set` in `/time set`).
    Literal(String),
    /// A whole number in `min..=max`.
    Int {
        /// Smallest accepted.
        min: i64,
        /// Largest accepted.
        max: i64,
    },
    /// A finite number in `min..=max`.
    Float {
        /// Smallest accepted.
        min: f64,
        /// Largest accepted.
        max: f64,
    },
    /// `true`/`false` (also `on`/`off`, `yes`/`no`).
    Bool,
    /// Any one word (a quoted string may hold spaces).
    Word,
    /// The rest of the line as typed (last argument only).
    Text,
    /// One of these words (tab completes them).
    Choice(Vec<String>),
    /// Three numbers `x y z` in metres, each absolute or relative to the
    /// issuer with `~` (`~`, `~2`, `~-0.5`).
    Coords,
}

/// One declared argument of a command form.
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    /// Name the handler reads it by (a literal's name is its word).
    pub name: String,
    /// What it accepts.
    pub kind: ArgKind,
    /// May be left out (only trailing arguments).
    pub optional: bool,
}

impl Arg {
    fn new(name: &str, kind: ArgKind) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            optional: false,
        }
    }

    /// The word `word` itself (a sub-command).
    pub fn literal(word: &str) -> Self {
        Self::new(word, ArgKind::Literal(word.to_owned()))
    }

    /// A whole number in `min..=max`.
    pub fn int(name: &str, min: i64, max: i64) -> Self {
        Self::new(name, ArgKind::Int { min, max })
    }

    /// A number in `min..=max`.
    pub fn float(name: &str, min: f64, max: f64) -> Self {
        Self::new(name, ArgKind::Float { min, max })
    }

    /// A yes or no.
    pub fn bool(name: &str) -> Self {
        Self::new(name, ArgKind::Bool)
    }

    /// Any one word.
    pub fn word(name: &str) -> Self {
        Self::new(name, ArgKind::Word)
    }

    /// The rest of the line.
    pub fn text(name: &str) -> Self {
        Self::new(name, ArgKind::Text)
    }

    /// One of `options`.
    pub fn choice<S: AsRef<str>>(name: &str, options: &[S]) -> Self {
        let options = options.iter().map(|s| s.as_ref().to_owned()).collect();
        Self::new(name, ArgKind::Choice(options))
    }

    /// Three coordinates, `~` relative.
    pub fn coords(name: &str) -> Self {
        Self::new(name, ArgKind::Coords)
    }

    /// The same argument, optional.
    pub fn optional(self) -> Self {
        Self {
            optional: true,
            ..self
        }
    }

    /// How usage lines show it: `set`, `<hours>`, `[count]`,
    /// `<day|noon>`, `<x y z>`.
    pub fn usage(&self) -> String {
        let inner = match &self.kind {
            ArgKind::Literal(w) => return w.clone(),
            ArgKind::Choice(o) if o.len() <= 6 => o.join("|"),
            ArgKind::Coords => format!("{0}: x y z", self.name),
            _ => self.name.clone(),
        };
        if self.optional {
            format!("[{inner}]")
        } else {
            format!("<{inner}>")
        }
    }

    /// Words tab completion offers for it.
    pub(super) fn suggestions(&self) -> Vec<&str> {
        match &self.kind {
            ArgKind::Literal(w) => vec![w],
            ArgKind::Choice(o) => o.iter().map(String::as_str).collect(),
            ArgKind::Bool => vec!["true", "false"],
            ArgKind::Coords => vec!["~"],
            _ => Vec::new(),
        }
    }

    /// Parse one token (not for [`ArgKind::Coords`] and
    /// [`ArgKind::Text`], which the parser handles).
    pub(super) fn parse(&self, token: &str) -> Result<Value, String> {
        let name = &self.name;
        match &self.kind {
            ArgKind::Literal(w) if token == w => Ok(Value::Str(w.clone())),
            ArgKind::Literal(w) => Err(format!("expected `{w}`, not `{token}`")),
            ArgKind::Int { min, max } => {
                let v: i64 = token
                    .parse()
                    .map_err(|_| format!("<{name}> must be a whole number, not `{token}`"))?;
                if (*min..=*max).contains(&v) {
                    Ok(Value::Int(v))
                } else {
                    Err(format!("<{name}> must be {min} to {max}, not {v}"))
                }
            }
            ArgKind::Float { min, max } => {
                let v = parse_number(token)
                    .ok_or_else(|| format!("<{name}> must be a number, not `{token}`"))?;
                if (*min..=*max).contains(&v) {
                    Ok(Value::Float(v))
                } else {
                    Err(format!("<{name}> must be {min} to {max}, not {v}"))
                }
            }
            ArgKind::Bool => match token.to_ascii_lowercase().as_str() {
                "true" | "on" | "yes" | "1" => Ok(Value::Bool(true)),
                "false" | "off" | "no" | "0" => Ok(Value::Bool(false)),
                _ => Err(format!("<{name}> must be true or false, not `{token}`")),
            },
            ArgKind::Word | ArgKind::Text => Ok(Value::Str(token.to_owned())),
            ArgKind::Choice(o) => {
                if o.iter().any(|c| c == token) {
                    Ok(Value::Str(token.to_owned()))
                } else {
                    Err(format!("unknown {name} `{token}`"))
                }
            }
            ArgKind::Coords => Coord::parse(token)
                .map(|c| Value::Coords(Coords([c; 3])))
                .ok_or_else(|| format!("bad coordinate `{token}`")),
        }
    }

    /// Tokens the argument takes (3 for coordinates).
    pub(super) fn width(&self) -> usize {
        match self.kind {
            ArgKind::Coords => 3,
            _ => 1,
        }
    }
}

/// A finite number (no `inf`, no `nan`).
fn parse_number(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// One coordinate: absolute metres, or metres from the issuer (`~`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coord {
    /// Relative to the issuer (`~`).
    pub relative: bool,
    /// Metres (the offset when relative).
    pub value: f64,
}

impl Coord {
    /// `12.5`, `~`, `~3`, `~-0.25`.
    pub fn parse(token: &str) -> Option<Self> {
        match token.strip_prefix('~') {
            Some("") => Some(Self {
                relative: true,
                value: 0.0,
            }),
            Some(rest) => parse_number(rest).map(|value| Self {
                relative: true,
                value,
            }),
            None => parse_number(token).map(|value| Self {
                relative: false,
                value,
            }),
        }
    }
}

/// `x y z`, each part absolute or relative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coords(pub [Coord; 3]);

impl Coords {
    /// The point, relative parts measured from `origin`.
    pub fn resolve(&self, origin: DVec3) -> DVec3 {
        let o = origin.to_array();
        let p: [f64; 3] = std::array::from_fn(|i| {
            let c = self.0[i];
            if c.relative { o[i] + c.value } else { c.value }
        });
        DVec3::from_array(p)
    }
}

/// A parsed argument.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// [`ArgKind::Int`].
    Int(i64),
    /// [`ArgKind::Float`].
    Float(f64),
    /// [`ArgKind::Bool`].
    Bool(bool),
    /// A literal, word, choice or text.
    Str(String),
    /// [`ArgKind::Coords`].
    Coords(Coords),
}

/// The arguments of a parsed line, by name.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Args {
    /// Which of the command's forms matched (declaration order).
    pub form: usize,
    /// `(name, value)` in declaration order; optional arguments left out
    /// are absent.
    pub values: Vec<(String, Value)>,
}

impl Args {
    /// The value named `name`.
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.values.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// Whether `name` (a literal's word, or an optional argument) was
    /// given.
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// An int argument.
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// A float argument (an int reads as one too).
    pub fn float(&self, name: &str) -> Option<f64> {
        match self.get(name)? {
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            _ => None,
        }
    }

    /// A bool argument.
    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// A word, choice, literal or text argument.
    pub fn str(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            Value::Str(v) => Some(v),
            _ => None,
        }
    }

    /// A coordinates argument.
    pub fn coords(&self, name: &str) -> Option<Coords> {
        match self.get(name)? {
            Value::Coords(v) => Some(*v),
            _ => None,
        }
    }
}
