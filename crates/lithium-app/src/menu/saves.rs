//! Save slots: the `*.lith` files of the saves directory (the directory
//! of `--save PATH`, `saves/` by default; `persist.rs` writes and reads
//! them), listed newest first for the Save and Load screens. Read only
//! when a screen opens or after a save or delete, never per frame.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A save file's extension.
pub(crate) const EXTENSION: &str = "lith";

/// Longest slot name in characters.
pub(crate) const MAX_NAME: usize = 48;

/// One save file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaveSlot {
    /// The file name without its extension.
    pub name: String,
    /// The file.
    pub path: PathBuf,
    /// When it was last written (`None`: the file system does not say).
    pub modified: Option<SystemTime>,
    /// Its size.
    pub bytes: u64,
    /// `modified` as text ([`format_utc`]).
    pub date: String,
}

/// The slots of one directory.
#[derive(Debug, Clone, Default)]
pub(crate) struct SaveList {
    /// The directory.
    pub dir: PathBuf,
    /// Newest first.
    pub slots: Vec<SaveSlot>,
    /// Why the directory could not be read (a missing one is empty).
    pub error: Option<String>,
}

/// Whether `name` can name a slot: 1 to [`MAX_NAME`] letters, digits,
/// spaces, `-` and `_`, not starting or ending with a space.
pub(crate) fn valid_name(name: &str) -> bool {
    let n = name.chars().count();
    (1..=MAX_NAME).contains(&n)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == ' ' || c == '-' || c == '_')
        && !name.starts_with(' ')
        && !name.ends_with(' ')
}

/// `t` as `YYYY-MM-DD HH:MM UTC` (no time zone database in the client).
pub(crate) fn format_utc(t: SystemTime) -> String {
    let Ok(d) = t.duration_since(SystemTime::UNIX_EPOCH) else {
        return "before 1970".into();
    };
    let secs = d.as_secs();
    let days = (secs / 86_400) as i64;
    let (h, m) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    let (y, mo, da) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{da:02} {h:02}:{m:02} UTC")
}

/// The proleptic Gregorian date of `z` days after 1970-01-01 (Howard
/// Hinnant's `civil_from_days`).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

impl SaveList {
    /// The slots of `dir` (read now).
    pub(crate) fn of(dir: &Path) -> Self {
        let mut list = Self {
            dir: dir.to_path_buf(),
            ..Self::default()
        };
        list.refresh();
        list
    }

    /// Read the directory again.
    pub(crate) fn refresh(&mut self) {
        self.slots.clear();
        self.error = None;
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                self.error = Some(format!("{}: {e}", self.dir.display()));
                return;
            }
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some(EXTENSION) {
                continue;
            }
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let meta = e.metadata().ok();
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            self.slots.push(SaveSlot {
                name: name.to_owned(),
                bytes: meta.map_or(0, |m| m.len()),
                date: modified.map_or_else(|| "unknown date".into(), format_utc),
                modified,
                path,
            });
        }
        // Newest first; the name breaks ties so the order is stable.
        self.slots.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.name.cmp(&b.name))
        });
    }

    /// The file a slot called `name` is (whether or not it exists).
    pub(crate) fn path_for(&self, name: &str) -> Option<PathBuf> {
        valid_name(name).then(|| self.dir.join(format!("{name}.{EXTENSION}")))
    }

    /// The slot called `name`, if it exists.
    pub(crate) fn get(&self, name: &str) -> Option<&SaveSlot> {
        self.slots.iter().find(|s| s.name == name)
    }

    /// The file of the first slot called `base`, `base 2`, `base 3`, ...
    /// that does not exist yet (`base` must be a valid name).
    pub(crate) fn fresh_path(&mut self, base: &str) -> PathBuf {
        self.refresh();
        let mut name = base.to_owned();
        let mut n = 1;
        while self.get(&name).is_some() || self.dir.join(format!("{name}.{EXTENSION}")).exists() {
            n += 1;
            name = format!("{base} {n}");
        }
        self.dir.join(format!("{name}.{EXTENSION}"))
    }

    /// The newest slot.
    pub(crate) fn newest(&self) -> Option<&SaveSlot> {
        self.slots.first()
    }

    /// Delete the slot at `path` (only files of this list's directory
    /// with the save extension) and read the directory again.
    pub(crate) fn delete(&mut self, path: &Path) -> Result<(), String> {
        let ours = path.parent() == Some(self.dir.as_path())
            && path.extension().and_then(|x| x.to_str()) == Some(EXTENSION);
        if !ours {
            return Err(format!("{} is not a save slot", path.display()));
        }
        let r = std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()));
        self.refresh();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn names() {
        for ok in ["world", "My World 2", "a-b_c", "x"] {
            assert!(valid_name(ok), "{ok}");
        }
        let long = "a".repeat(MAX_NAME + 1);
        for bad in ["", " lead", "trail ", "a/b", "..", "a.b", long.as_str()] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn dates() {
        let at = |s: u64| format_utc(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        assert_eq!(at(0), "1970-01-01 00:00 UTC");
        // 2000-02-29 12:34 (a leap day) and 2026-10-26 14:03.
        assert_eq!(at(951_827_640), "2000-02-29 12:34 UTC");
        assert_eq!(at(1_793_023_380), "2026-10-26 14:03 UTC");
    }

    #[test]
    fn lists_newest_first_and_deletes_only_slots() {
        let dir = std::env::temp_dir().join(format!("lithium-slots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut list = SaveList::of(&dir.join("missing"));
        assert!(list.slots.is_empty() && list.error.is_none());
        for (name, age_s) in [("old", 300), ("new", 0), ("mid", 100)] {
            let p = dir.join(format!("{name}.lith"));
            std::fs::write(&p, name).unwrap();
            let t = SystemTime::now() - Duration::from_secs(age_s);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        list = SaveList::of(&dir);
        let names: Vec<&str> = list.slots.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["new", "mid", "old"]);
        assert_eq!(list.newest().map(|s| s.bytes), Some(3));
        assert_eq!(list.path_for("mid"), Some(dir.join("mid.lith")));
        assert_eq!(list.path_for("../x"), None);
        assert!(list.get("mid").is_some());
        assert_eq!(list.fresh_path("new"), dir.join("new 2.lith"));
        assert_eq!(list.fresh_path("fresh"), dir.join("fresh.lith"));
        assert!(list.delete(&dir.join("notes.txt")).is_err());
        list.delete(&dir.join("mid.lith")).unwrap();
        assert!(list.get("mid").is_none() && list.slots.len() == 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
