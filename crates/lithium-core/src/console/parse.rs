//! Splitting a typed line into words and matching them against a
//! command's forms.

use super::args::{Arg, ArgKind, Args, Coord, Coords, Value};

/// One word of a line: its text (quotes removed) and where it starts
/// and ends in the line (bytes; the end is past a closing quote).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Token {
    pub text: String,
    pub start: usize,
    pub end: usize,
}

/// The words of `line`: split at whitespace, a double-quoted run is one
/// word. An unclosed quote is an error.
pub(super) fn tokenize(line: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(start, c)) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut text = String::new();
        let mut end = start;
        if c == '"' {
            chars.next();
            let mut closed = false;
            for (i, c) in chars.by_ref() {
                if c == '"' {
                    end = i + 1;
                    closed = true;
                    break;
                }
                text.push(c);
            }
            if !closed {
                return Err("a quote is not closed".into());
            }
        } else {
            while let Some(&(i, c)) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                text.push(c);
                end = i + c.len_utf8();
                chars.next();
            }
        }
        out.push(Token { text, start, end });
    }
    Ok(out)
}

/// How far a form got before it failed: the number of arguments it
/// matched, and why it stopped.
#[derive(Debug)]
pub(super) struct Mismatch {
    pub matched: usize,
    pub message: String,
}

/// Match `tokens` (the words after the command's name; `line` the text
/// they come from, for a text argument) against `form`.
pub(super) fn match_form(
    form: &[Arg],
    index: usize,
    tokens: &[Token],
    line: &str,
) -> Result<Args, Mismatch> {
    let mut args = Args {
        form: index,
        values: Vec::new(),
    };
    let mut t = 0;
    for (matched, arg) in form.iter().enumerate() {
        let fail = |message: String| Mismatch { matched, message };
        if t >= tokens.len() {
            if arg.optional {
                break;
            }
            return Err(fail(format!("missing {}", arg.usage())));
        }
        let value = match &arg.kind {
            ArgKind::Text => {
                let v = line[tokens[t].start..].trim_end().to_owned();
                t = tokens.len();
                Value::Str(v)
            }
            ArgKind::Coords => {
                let mut c = [Coord {
                    relative: false,
                    value: 0.0,
                }; 3];
                for (i, slot) in c.iter_mut().enumerate() {
                    let Some(tok) = tokens.get(t + i) else {
                        return Err(fail(format!("{} needs three numbers", arg.usage())));
                    };
                    *slot = Coord::parse(&tok.text)
                        .ok_or_else(|| fail(format!("bad coordinate `{}`", tok.text)))?;
                }
                t += 3;
                Value::Coords(Coords(c))
            }
            _ => {
                let v = arg.parse(&tokens[t].text).map_err(fail)?;
                t += 1;
                v
            }
        };
        args.values.push((arg.name.clone(), value));
    }
    if let Some(extra) = tokens.get(t) {
        return Err(Mismatch {
            matched: form.len(),
            message: format!("unexpected `{}`", extra.text),
        });
    }
    Ok(args)
}

/// The suggestions for the argument at word `at` (0 is the first word
/// after the name) of `form`, given the words before it, or `None` when
/// those words do not fit the form.
pub(super) fn suggest_at<'a>(form: &'a [Arg], before: &[Token], at: usize) -> Option<Vec<&'a str>> {
    let mut t = 0;
    for arg in form {
        let w = arg.width();
        if at < t + w {
            // The word is inside this argument: a coordinate's 2nd or 3rd
            // number still offers `~`.
            return Some(arg.suggestions());
        }
        if matches!(arg.kind, ArgKind::Text) {
            return Some(Vec::new());
        }
        let fits = match &arg.kind {
            ArgKind::Literal(_) | ArgKind::Choice(_) => arg.parse(&before[t].text).is_ok(),
            _ => true,
        };
        if !fits {
            return None;
        }
        t += w;
    }
    None
}
