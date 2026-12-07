//! The player's hotbar between sessions: `hud.toml` beside the settings
//! file. Not the settings file itself: that holds machine settings (M1) and
//! is set aside when the GPU changes; not the save: the hotbar is
//! presentation, so the world's state hash and the save format stay as they
//! are. One hotbar per content pack (item names are the pack's).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

/// Name of the file, in the settings file's directory.
pub(crate) const HUD_FILE_NAME: &str = "hud.toml";

/// The contents of `hud.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct HudFile {
    /// Per content pack name: the nine slots' item names ("" empty).
    pub hotbar: BTreeMap<String, Vec<String>>,
}

/// `hud.toml` beside `settings` (the settings file path), if any.
pub(crate) fn path_beside(settings: Option<&Path>) -> Option<PathBuf> {
    settings.map(|p| p.with_file_name(HUD_FILE_NAME))
}

impl HudFile {
    /// Read `path`; a missing file is empty, a broken one is logged and
    /// ignored (it is rewritten on the next change).
    pub(crate) fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                log::warn!("hud: ignoring {}: {e}", path.display());
                Self::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                log::warn!("hud: reading {}: {e}", path.display());
                Self::default()
            }
        }
    }

    /// Write to `path` through a temporary file renamed into place.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let text = format!(
            "# Lithium HUD: the hotbar per content pack (written by the inventory, E).\n\n{}",
            toml::to_string_pretty(self).context("writing hud TOML")?
        );
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_ignores_broken_files() {
        let dir = std::env::temp_dir().join(format!("lithium-hud-{}", std::process::id()));
        let settings = dir.join("settings.toml");
        let path = path_beside(Some(&settings)).expect("beside");
        assert_eq!(path, dir.join(HUD_FILE_NAME));
        assert_eq!(HudFile::load(&path), HudFile::default());
        let mut f = HudFile::default();
        f.hotbar
            .insert("default".into(), vec!["stone".into(), String::new()]);
        f.save(&path).expect("save");
        assert_eq!(HudFile::load(&path), f);
        std::fs::write(&path, "hotbar = 3\n").expect("write");
        assert_eq!(HudFile::load(&path), HudFile::default());
        std::fs::remove_dir_all(&dir).ok();
    }
}
