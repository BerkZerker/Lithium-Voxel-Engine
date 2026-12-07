//! Sample files a content pack ships (`sounds.toml` sample sets).
//!
//! Every sample is decoded once at load (Ogg Vorbis, WAV or FLAC through
//! kira's symphonia decoders) into 16-bit mono frames in a [`SampleBank`];
//! voices play them by index without allocating. Files come from a
//! [`SampleSource`]: the pack's directory, or the built-in pack's files
//! built into the binary. A file that is missing or fails to decode is
//! logged once and left out (its sound falls back to the procedural
//! voice). A pack that ships samples must list each one in
//! `sounds/LICENSES.toml` with its source and licence, and only CC0 and
//! CC BY are accepted (never NC: games built on Lithium may be sold);
//! [`check_licences`] refuses anything else.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Deserialize;
use thiserror::Error;

/// Licences a shipped sample may carry.
pub const ACCEPTED_LICENCES: [&str; 2] = ["CC0", "CC BY"];

/// The licence list a pack keeps next to its samples.
pub const LICENCE_FILE: &str = "sounds/LICENSES.toml";

/// Where sample files are read from.
#[derive(Debug, Clone, Default)]
pub enum SampleSource {
    /// Nowhere: every sample reference falls back to its procedural
    /// voice.
    #[default]
    None,
    /// Files relative to a pack directory.
    Dir(PathBuf),
    /// Files built into the binary, by their path relative to the pack
    /// (the built-in pack's, `lithium_content`).
    Embedded(&'static [(&'static str, &'static [u8])]),
}

impl SampleSource {
    /// A short description for logs.
    pub fn describe(&self) -> String {
        match self {
            Self::None => "no sample source".into(),
            Self::Dir(d) => d.display().to_string(),
            Self::Embedded(files) => format!("{} built-in files", files.len()),
        }
    }
}

/// A decoded sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// The file, relative to the pack.
    pub file: String,
    /// Mono frames, 16-bit.
    pub frames: Vec<i16>,
    /// Sample rate, Hz.
    pub rate: u32,
}

impl Sample {
    /// Frame `pos` (fractional: linear interpolation), as -1..1; 0
    /// outside the sample.
    #[inline]
    pub fn at(&self, pos: f32) -> f32 {
        let i = pos as usize;
        let (Some(&a), b) = (self.frames.get(i), self.frames.get(i + 1)) else {
            return 0.0;
        };
        let b = b.copied().unwrap_or(0);
        let f = pos - i as f32;
        (a as f32 + (b as f32 - a as f32) * f) * (1.0 / 32768.0)
    }

    /// Length in seconds.
    pub fn seconds(&self) -> f32 {
        self.frames.len() as f32 / self.rate.max(1) as f32
    }
}

/// Every sample of a pack, by index.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SampleBank {
    samples: Vec<Sample>,
    index: BTreeMap<String, usize>,
    failed: BTreeSet<String>,
}

/// Why samples could not be used.
#[derive(Debug, Error)]
pub enum SampleError {
    /// A file could not be read or decoded.
    #[error("sample {file}: {message}")]
    Decode {
        /// The file.
        file: String,
        /// What went wrong.
        message: String,
    },
    /// `sounds/LICENSES.toml` is missing or malformed.
    #[error("{path}: {message}")]
    LicenceFile {
        /// The licence file.
        path: PathBuf,
        /// What went wrong.
        message: String,
    },
    /// A sample has no licence entry.
    #[error("sample {0} has no entry in sounds/LICENSES.toml")]
    Unlicensed(String),
    /// A sample's licence is not CC0 or CC BY.
    #[error("sample {file}: licence {licence:?} is not one of CC0, CC BY")]
    Refused {
        /// The file.
        file: String,
        /// Its licence.
        licence: String,
    },
}

/// One `[[sample]]` of `sounds/LICENSES.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LicenceEntry {
    /// The file, relative to the pack.
    pub file: String,
    /// Where it came from (URL, or "generated").
    pub source: String,
    /// Who made it.
    pub author: String,
    /// `CC0` or `CC BY` (a version suffix such as `CC BY 4.0` is fine).
    pub licence: String,
    /// What was done to the source (cut, mixed down, normalised).
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LicenceFile {
    #[serde(default)]
    sample: Vec<LicenceEntry>,
}

/// Whether `licence` is accepted (CC0 or CC BY, any version; never NC,
/// SA or ND variants).
pub fn licence_accepted(licence: &str) -> bool {
    let l = licence.trim();
    ACCEPTED_LICENCES.iter().any(|a| {
        l == *a
            || l.strip_prefix(a).is_some_and(|rest| {
                rest.starts_with(' ') && rest[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
            })
    })
}

/// Check that every file in `files` has an accepted entry in the licence
/// list `text` (the contents of `sounds/LICENSES.toml`, read from `path`).
pub fn check_licence_text(
    text: &str,
    path: &Path,
    files: &[String],
) -> Result<Vec<LicenceEntry>, SampleError> {
    let list: LicenceFile = toml::from_str(text).map_err(|e| SampleError::LicenceFile {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    for f in files {
        let entry = list
            .sample
            .iter()
            .find(|e| &e.file == f)
            .ok_or_else(|| SampleError::Unlicensed(f.clone()))?;
        if !licence_accepted(&entry.licence) {
            return Err(SampleError::Refused {
                file: f.clone(),
                licence: entry.licence.clone(),
            });
        }
    }
    Ok(list.sample)
}

/// Check that every file in `files` has an accepted entry in the pack
/// directory's `sounds/LICENSES.toml`.
pub fn check_licences(pack_dir: &Path, files: &[String]) -> Result<Vec<LicenceEntry>, SampleError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let path = pack_dir.join(LICENCE_FILE);
    let text = std::fs::read_to_string(&path).map_err(|e| SampleError::LicenceFile {
        path: path.clone(),
        message: e.to_string(),
    })?;
    check_licence_text(&text, &path, files)
}

/// Decode `file` from `source` into mono 16-bit frames.
fn decode(source: &SampleSource, file: &str) -> Result<Sample, SampleError> {
    use kira::sound::static_sound::StaticSoundData;
    let err = |message: String| SampleError::Decode {
        file: file.to_string(),
        message,
    };
    let data = match source {
        SampleSource::None => return Err(err("no sample source".into())),
        SampleSource::Dir(dir) => {
            StaticSoundData::from_file(dir.join(file)).map_err(|e| err(e.to_string()))?
        }
        SampleSource::Embedded(files) => {
            let bytes = files
                .iter()
                .find(|(f, _)| *f == file)
                .map(|(_, b)| *b)
                .ok_or_else(|| err("not among the built-in files".into()))?;
            StaticSoundData::from_cursor(std::io::Cursor::new(bytes))
                .map_err(|e| err(e.to_string()))?
        }
    };
    let frames: Vec<i16> = data
        .frames
        .iter()
        .map(|f| ((f.left + f.right) * 0.5 * 32767.0).clamp(-32768.0, 32767.0) as i16)
        .collect();
    if frames.is_empty() {
        return Err(err("no frames".into()));
    }
    Ok(Sample {
        file: file.to_string(),
        frames,
        rate: data.sample_rate,
    })
}

impl SampleBank {
    /// An empty bank.
    pub fn new() -> Self {
        Self::default()
    }

    /// Decode `file` from `source` into the bank unless it is there; its
    /// index. A failure is remembered (and logged once by the caller):
    /// the same file is not tried again.
    pub fn load(&mut self, source: &SampleSource, file: &str) -> Result<usize, SampleError> {
        if let Some(&i) = self.index.get(file) {
            return Ok(i);
        }
        if self.failed.contains(file) {
            return Err(SampleError::Decode {
                file: file.to_string(),
                message: "failed before".into(),
            });
        }
        match decode(source, file) {
            Ok(s) => Ok(self.insert(s)),
            Err(e) => {
                self.failed.insert(file.to_string());
                Err(e)
            }
        }
    }

    /// Decode every file of `files` not yet loaded or failed, in
    /// parallel; each failure is logged once (a warning) and remembered.
    /// Indices are assigned in `files` order, so they never depend on
    /// the thread count.
    pub fn load_many(&mut self, source: &SampleSource, files: &[String]) {
        let todo: Vec<&String> = files
            .iter()
            .filter(|f| !self.index.contains_key(*f) && !self.failed.contains(*f))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        // On the engine's work pool (loading: the caller waits anyway).
        let decoded: Vec<Result<Sample, SampleError>> = lithium_core::work::engine()
            .install(lithium_core::work::Priority::Background, || {
                todo.par_iter().map(|f| decode(source, f)).collect()
            });
        for (f, r) in todo.into_iter().zip(decoded) {
            match r {
                Ok(s) => {
                    self.insert(s);
                }
                Err(e) => {
                    log::warn!("sounds: {e}; its sound falls back to the procedural voice");
                    self.failed.insert(f.clone());
                }
            }
        }
    }

    /// Add a decoded sample (generated sounds, tests); its index.
    pub fn insert(&mut self, sample: Sample) -> usize {
        if let Some(&i) = self.index.get(&sample.file) {
            self.samples[i] = sample;
            return i;
        }
        let i = self.samples.len();
        self.index.insert(sample.file.clone(), i);
        self.samples.push(sample);
        i
    }

    /// Sample `i`.
    pub fn get(&self, i: usize) -> Option<&Sample> {
        self.samples.get(i)
    }

    /// The index of `file`.
    pub fn find(&self, file: &str) -> Option<usize> {
        self.index.get(file).copied()
    }

    /// Whether `file` failed to load.
    pub fn failed(&self, file: &str) -> bool {
        self.failed.contains(file)
    }

    /// Samples held.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Whether empty.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Memory held by the decoded frames, bytes.
    pub fn bytes(&self) -> usize {
        self.samples.iter().map(|s| s.frames.len() * 2).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cc0_and_cc_by_are_accepted() {
        for ok in ["CC0", "CC BY", "CC BY 4.0", " CC0 1.0 "] {
            assert!(licence_accepted(ok), "{ok}");
        }
        for bad in [
            "CC BY-NC",
            "CC BY-NC 4.0",
            "CC BY-SA",
            "CC BY-ND 3.0",
            "GPL",
            "",
            "CC0-NC",
        ] {
            assert!(!licence_accepted(bad), "{bad}");
        }
    }

    #[test]
    fn samples_need_a_licence_entry() {
        let dir = std::env::temp_dir().join(format!("lithium-licences-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sounds")).expect("dir");
        std::fs::write(
            dir.join(LICENCE_FILE),
            r#"
[[sample]]
file = "sounds/a.wav"
source = "generated"
author = "test"
licence = "CC0"

[[sample]]
file = "sounds/b.wav"
source = "https://example.org"
author = "someone"
licence = "CC BY-NC 4.0"
"#,
        )
        .expect("write");
        assert!(check_licences(&dir, &["sounds/a.wav".into()]).is_ok());
        assert!(matches!(
            check_licences(&dir, &["sounds/b.wav".into()]),
            Err(SampleError::Refused { .. })
        ));
        assert!(matches!(
            check_licences(&dir, &["sounds/c.wav".into()]),
            Err(SampleError::Unlicensed(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A missing file and a file that is not audio fail once each, are
    /// remembered, and leave the bank empty (their sounds fall back to
    /// the procedural voices).
    #[test]
    fn missing_and_broken_files_fail_once() {
        let dir = std::env::temp_dir().join(format!("lithium-broken-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sounds")).expect("dir");
        std::fs::write(dir.join("sounds/broken.ogg"), b"not an ogg file").expect("write");
        let source = SampleSource::Dir(dir.clone());
        let mut bank = SampleBank::new();
        let files = vec!["sounds/missing.ogg".to_string(), "sounds/broken.ogg".into()];
        bank.load_many(&source, &files);
        assert!(bank.is_empty());
        assert!(bank.failed("sounds/missing.ogg") && bank.failed("sounds/broken.ogg"));
        assert!(bank.load(&source, "sounds/broken.ogg").is_err());
        assert!(bank.load(&SampleSource::None, "sounds/x.ogg").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interpolation_reads_between_frames() {
        let s = Sample {
            file: "t".into(),
            frames: vec![0, 16384, -16384],
            rate: 44_100,
        };
        assert_eq!(s.at(0.0), 0.0);
        assert!((s.at(0.5) - 0.25).abs() < 1e-6);
        assert!((s.at(1.5) - 0.0).abs() < 1e-6);
        assert_eq!(s.at(5.0), 0.0);
    }
}
