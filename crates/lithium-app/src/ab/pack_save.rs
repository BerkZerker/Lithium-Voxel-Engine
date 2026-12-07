//! "Save to pack" (A/B panel): the values of the fields that name a key
//! of the content pack's own files ([`super::PackKey`]) written into
//! those files in place. Only those keys change: every other byte (the
//! comments, the layout, the other keys) stays as it was, and a key whose
//! value is already the one shown is left as written.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use toml_edit::{DocumentMut, Item, Table, Value};

use super::{AbKind, AbValue, PackKey};

/// A value as it goes into a pack file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PackValue {
    /// A toggle.
    Bool(bool),
    /// A choice's index.
    Int(i64),
    /// A range's number, as the shortest decimal that reads back as the
    /// same `f32` (0.45, not 0.449999988).
    Float(f32),
}

impl PackValue {
    /// `v` of a field of `kind`.
    pub fn of(kind: &AbKind, v: AbValue) -> Self {
        match (kind, v) {
            (_, AbValue::Bool(b)) => Self::Bool(b),
            (AbKind::Range { .. }, AbValue::Number(x)) => Self::Float(x),
            (_, AbValue::Index(i)) => Self::Int(i as i64),
            (_, AbValue::Number(x)) => Self::Float(x),
        }
    }

    fn toml(self) -> Value {
        match self {
            Self::Bool(b) => b.into(),
            Self::Int(i) => i.into(),
            Self::Float(x) => x.to_string().parse::<f64>().unwrap_or(x as f64).into(),
        }
    }

    /// Whether `v` already holds this value.
    fn same_as(self, v: &Value) -> bool {
        match (self, v) {
            (Self::Bool(b), Value::Boolean(f)) => *f.value() == b,
            (Self::Int(i), Value::Integer(f)) => *f.value() == i,
            (Self::Float(x), Value::Float(f)) => *f.value() as f32 == x,
            (Self::Float(x), Value::Integer(f)) => *f.value() as f32 == x,
            _ => false,
        }
    }
}

/// `text` (a TOML file) with each `(table, key, value)` set: a dotted
/// `table` names nested tables, made at the end when missing; a missing
/// key goes at the end of its table; an existing one keeps its spacing
/// and comments.
pub fn set_keys(text: &str, keys: &[(&str, &str, PackValue)]) -> Result<String> {
    let mut doc: DocumentMut = text.parse().context("parsing")?;
    for &(table, key, value) in keys {
        let mut t: &mut Table = doc.as_table_mut();
        for name in table.split('.') {
            let item = t.entry(name).or_insert_with(|| {
                // Only the innermost gets a header ([c.d], not [c] too).
                let mut new = Table::new();
                new.set_implicit(true);
                Item::Table(new)
            });
            let Some(next) = item.as_table_mut() else {
                bail!("[{table}]: `{name}` is not a table");
            };
            t = next;
        }
        match t.get_mut(key) {
            Some(item) => {
                let Some(v) = item.as_value_mut() else {
                    bail!("[{table}] {key} is not a value");
                };
                if !value.same_as(v) {
                    let decor = v.decor().clone();
                    *v = value.toml();
                    *v.decor_mut() = decor;
                }
            }
            None => {
                t.insert(key, Item::Value(value.toml()));
            }
        }
    }
    Ok(doc.to_string())
}

/// Write `values` into the files of the pack in `dir`; returns the files
/// that changed.
pub fn save(dir: &Path, values: &[(PackKey, PackValue)]) -> Result<Vec<PathBuf>> {
    let mut files: Vec<&str> = values.iter().map(|(k, _)| k.file).collect();
    files.sort_unstable();
    files.dedup();
    let mut written = Vec::new();
    for file in files {
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let keys: Vec<_> = values
            .iter()
            .filter(|(k, _)| k.file == file)
            .map(|(k, v)| (k.table, k.key, *v))
            .collect();
        let out = set_keys(&text, &keys).with_context(|| path.display().to_string())?;
        if out != text {
            std::fs::write(&path, out).with_context(|| format!("writing {}", path.display()))?;
            written.push(path);
        }
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = lithium_content::DEFAULT_CONTENT_DIR;

    fn pack_file(name: &str) -> String {
        std::fs::read_to_string(Path::new(PACK).join(name)).expect("pack file")
    }

    /// Saving changes the key's value and no other byte; saving the
    /// value a file already has changes nothing.
    #[test]
    fn saving_edits_only_the_keys() {
        let sky = pack_file("sky.toml");
        let out = set_keys(&sky, &[("clouds", "coverage", PackValue::Float(0.6))]).unwrap();
        assert_eq!(out, sky.replacen("coverage = 0.45", "coverage = 0.6", 1));
        let back = set_keys(&out, &[("clouds", "coverage", PackValue::Float(0.45))]).unwrap();
        assert_eq!(back, sky);
        let look = pack_file("look.toml");
        let same = set_keys(&look, &[("fire", "pixels_per_unit", PackValue::Float(4.0))]).unwrap();
        assert_eq!(same, look);
    }

    /// Comments and spacing round a key survive; a missing key goes at
    /// the end of its table, a missing table at the end of the file.
    #[test]
    fn comments_stay_and_missing_keys_are_added() {
        let text = "# head\n[a]\n# about x\nx  =  1.5   # trailing\ny = true\n\n[b]\nz = 2\n";
        let out = set_keys(
            text,
            &[
                ("a", "x", PackValue::Float(0.25)),
                ("a", "w", PackValue::Int(3)),
                ("c.d", "v", PackValue::Bool(false)),
            ],
        )
        .unwrap();
        assert_eq!(
            out,
            "# head\n[a]\n# about x\nx  =  0.25   # trailing\ny = true\nw = 3\n\n[b]\nz = 2\n\n[c.d]\nv = false\n"
        );
    }

    /// The written files read back as the pack does.
    #[test]
    fn saved_files_parse() {
        let dir = std::env::temp_dir().join(format!("lithium-pack-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["look.toml", "sky.toml"] {
            std::fs::write(dir.join(f), pack_file(f)).unwrap();
        }
        let key = |file, table, key| PackKey { file, table, key };
        let written = save(
            &dir,
            &[
                (key("sky.toml", "clouds", "coverage"), PackValue::Float(0.7)),
                (key("sky.toml", "clouds", "reach"), PackValue::Float(2.0)),
                (
                    key("look.toml", "fire", "pixels_per_unit"),
                    PackValue::Float(6.0),
                ),
            ],
        )
        .unwrap();
        assert_eq!(written.len(), 2);
        let sky = lithium_core::sky::SkySettings::from_toml(
            &std::fs::read_to_string(dir.join("sky.toml")).unwrap(),
        )
        .unwrap();
        assert_eq!((sky.clouds.coverage, sky.clouds.reach), (0.7, 2.0));
        let look = lithium_core::look::LookSettings::from_toml(
            &std::fs::read_to_string(dir.join("look.toml")).unwrap(),
        )
        .unwrap();
        assert_eq!(look.fire.pixels_per_unit, 6.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
