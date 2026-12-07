//! The settings file: TOML in the OS config directory, separate from saves,
//! which never carry machine settings.
//!
//! Default location from `directories::ProjectDirs::from("", "",
//! "Lithium")`: `~/.config/lithium/settings.toml` on Linux (XDG),
//! `~/Library/Application Support/Lithium/settings.toml` on macOS,
//! `%APPDATA%\Lithium\config\settings.toml` on Windows. `--settings PATH`
//! relocates it (a game renames it), `--no-settings` ignores it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use super::MachineSettings;

/// File format version; a file with another version is ignored (and
/// replaced on the next save), never converted.
pub const SETTINGS_VERSION: u32 = 3;

/// Name of the file inside the config directory.
pub const SETTINGS_FILE_NAME: &str = "settings.toml";

/// The contents of `settings.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsFile {
    /// [`SETTINGS_VERSION`].
    pub version: u32,
    /// "name (backend)" of the GPU the settings were made for: on another
    /// GPU the file is set aside and the preset detected again.
    pub adapter: String,
    /// Whether first-run calibration has finished on this GPU.
    pub calibrated: bool,
    /// The settings.
    pub settings: MachineSettings,
}

/// The default settings file path, if the OS has a config directory.
pub fn default_settings_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "Lithium")
        .map(|d| d.config_dir().join(SETTINGS_FILE_NAME))
}

impl SettingsFile {
    /// Read `path`: `Ok(None)` when it does not exist, an error when it
    /// cannot be read or parsed, or has another version.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let file: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        if file.version != SETTINGS_VERSION {
            anyhow::bail!(
                "{}: settings version {}, this build reads {}",
                path.display(),
                file.version,
                SETTINGS_VERSION
            );
        }
        Ok(Some(file))
    }

    /// Write to `path` (creating its directory), through a temporary file
    /// renamed into place so a crash never leaves half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let text = format!(
            "# Lithium machine settings: what this machine draws and keeps\n\
             # resident (never what the world does). Written by\n\
             # the overlay's settings panel and first-run calibration.\n\n{}",
            toml::to_string_pretty(self).context("writing settings TOML")?
        );
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    }
}
