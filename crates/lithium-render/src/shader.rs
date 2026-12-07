//! Shader source loading with `#include "file.wgsl"` resolution
//! (ARCHITECTURE §7).
//!
//! Sources come from a shader directory on disk when it exists (so edits
//! are picked up without rebuilding, and hot reload can watch it), and from
//! copies embedded at build time otherwise, so a release binary runs from
//! anywhere. Includes are resolved recursively, relative to the shader
//! directory, and each file is included at most once per module (like
//! `#pragma once`), which also makes cycles harmless.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use thiserror::Error;

use crate::pipeline_cache::DiskPipelineCache;

include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

/// This crate's `shaders/` directory as seen at build time.
pub const DEFAULT_SHADER_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");

/// Environment variable that overrides the shader directory at runtime.
pub const SHADER_DIR_ENV: &str = "LITHIUM_SHADER_DIR";

/// Errors from loading shader sources.
#[derive(Debug, Error)]
pub enum ShaderError {
    /// Neither the shader directory nor the embedded set has this file.
    #[error("shader {0:?} not found")]
    NotFound(String),
    /// Reading a file from disk failed.
    #[error("reading shader {path}: {source}")]
    Io {
        /// File that failed.
        path: PathBuf,
        /// Underlying error.
        source: std::io::Error,
    },
    /// An `#include` line is malformed.
    #[error("{file}:{line}: malformed #include (expected #include \"name.wgsl\")")]
    BadInclude {
        /// File containing the directive.
        file: String,
        /// 1-based line number.
        line: usize,
    },
    /// The device rejected the module or pipeline (naga or validation error).
    #[error("compiling {name}: {message}")]
    Compile {
        /// Entry shader file.
        name: String,
        /// Error text from wgpu.
        message: String,
    },
    /// The driver failed to create the pipeline for a reason that is not
    /// a shader or validation error (Metal's compiler service dying on a
    /// large kernel, `XPC_ERROR_CONNECTION_INTERRUPTED`), on every
    /// attempt [`validated`] made.
    #[error("driver failed to build {name}: {message}")]
    Driver {
        /// Entry shader file.
        name: String,
        /// Error text from wgpu.
        message: String,
    },
}

/// Loads WGSL with includes from a directory, falling back to the
/// embedded copies.
#[derive(Debug, Clone)]
pub struct ShaderLoader {
    dir: Option<PathBuf>,
    pipeline_cache: Option<Arc<DiskPipelineCache>>,
}

impl Default for ShaderLoader {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ShaderLoader {
    /// A loader reading from `dir_override`, else `$LITHIUM_SHADER_DIR`,
    /// else the build-time `shaders/` of this crate; whichever is chosen is
    /// used only if it exists, otherwise everything comes from the embedded
    /// copies.
    pub fn new(dir_override: Option<PathBuf>) -> Self {
        let dir = dir_override
            .or_else(|| std::env::var_os(SHADER_DIR_ENV).map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SHADER_DIR));
        let dir = dir.is_dir().then(|| dir.canonicalize().unwrap_or(dir));
        match &dir {
            Some(d) => log::info!("shaders: loading from {}", d.display()),
            None => log::info!("shaders: using embedded copies"),
        }
        Self {
            dir,
            pipeline_cache: None,
        }
    }

    /// A loader that only uses the embedded copies.
    pub fn embedded_only() -> Self {
        Self {
            dir: None,
            pipeline_cache: None,
        }
    }

    /// Build every pipeline through `cache` (the app's, kept on disk), it
    /// and its copies.
    pub fn with_pipeline_cache(mut self, cache: Option<Arc<DiskPipelineCache>>) -> Self {
        self.pipeline_cache = cache;
        self
    }

    /// The pipeline cache's file and its saves, if there is one.
    pub(crate) fn disk_cache(&self) -> Option<&Arc<DiskPipelineCache>> {
        self.pipeline_cache.as_ref()
    }

    /// The pipeline cache to build with, counting the build.
    pub(crate) fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache.as_ref().map(|c| {
            c.note_built();
            c.cache()
        })
    }

    /// Save the pipeline cache if pipelines were built since its last save.
    pub(crate) fn save_pipeline_cache(&self) {
        if let Some(c) = &self.pipeline_cache {
            c.save_if_grown();
        }
    }

    /// The directory sources are read from, if any (what hot reload watches).
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Raw source of one file, without include processing.
    pub fn read_raw(&self, name: &str) -> Result<String, ShaderError> {
        if let Some(dir) = &self.dir {
            let path = dir.join(name);
            if path.is_file() {
                return std::fs::read_to_string(&path)
                    .map_err(|source| ShaderError::Io { path, source });
            }
        }
        EMBEDDED_SHADERS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| (*s).to_owned())
            .ok_or_else(|| ShaderError::NotFound(name.to_owned()))
    }

    /// Source of `name` with every `#include` expanded (each file once).
    pub fn load(&self, name: &str) -> Result<String, ShaderError> {
        self.load_variant(name, SourceVariant::PLAIN)
    }

    /// Source of `name` for a pipeline variant: `variant.prelude` first
    /// (WGSL `enable` directives must precede every declaration), then the
    /// expansion with each included file named in `variant.aliases`
    /// replaced by its alias (`trace_backend.wgsl` by `trace_rq.wgsl` for
    /// the ray-query backend).
    pub fn load_variant(&self, name: &str, variant: SourceVariant) -> Result<String, ShaderError> {
        let mut out = String::from(variant.prelude);
        let mut seen = HashSet::new();
        self.expand(name, variant.aliases, &mut out, &mut seen)?;
        Ok(out)
    }

    fn expand(
        &self,
        name: &str,
        aliases: &[(&str, &str)],
        out: &mut String,
        seen: &mut HashSet<String>,
    ) -> Result<(), ShaderError> {
        let name = aliases
            .iter()
            .find(|(from, _)| *from == name)
            .map_or(name, |(_, to)| *to);
        if !seen.insert(name.to_owned()) {
            return Ok(());
        }
        let src = self.read_raw(name)?;
        for (i, line) in src.lines().enumerate() {
            let trimmed = line.trim_start();
            if let Some(rest) = trimmed.strip_prefix("#include") {
                let inc = parse_include(rest).ok_or_else(|| ShaderError::BadInclude {
                    file: name.to_owned(),
                    line: i + 1,
                })?;
                self.expand(inc, aliases, out, seen)?;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        Ok(())
    }
}

/// How a pipeline variant changes a shader's source
/// ([`ShaderLoader::load_variant`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceVariant {
    /// Text placed before the expanded source.
    pub prelude: &'static str,
    /// `(included file, file loaded instead)` pairs.
    pub aliases: &'static [(&'static str, &'static str)],
}

impl SourceVariant {
    /// The source as written.
    pub const PLAIN: Self = Self {
        prelude: "",
        aliases: &[],
    };
}

/// The quoted file name of an `#include "x.wgsl"` directive's remainder.
fn parse_include(rest: &str) -> Option<&str> {
    let rest = rest.trim();
    let inner = rest.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.is_empty() && !inner.contains('"')).then_some(inner)
}

/// Run `create` (shader module and pipeline creation) inside a validation
/// error scope: a WGSL or pipeline error comes back as
/// [`ShaderError::Compile`] for `name` instead of reaching the device's
/// uncaptured-error handler, so a broken edit during hot reload keeps the
/// previous pipeline. A driver internal error (not a shader error) is
/// retried, because Metal's compiler service sometimes dies under load,
/// and returned as [`ShaderError::Driver`] if it persists; `create` must
/// therefore be repeatable.
pub fn validated<T>(
    device: &wgpu::Device,
    name: &str,
    mut create: impl FnMut() -> T,
) -> Result<T, ShaderError> {
    let mut attempt = 1;
    loop {
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let value = create();
        let internal_error = pollster::block_on(internal.pop());
        let validation_error = pollster::block_on(validation.pop());
        let error = match (validation_error, internal_error) {
            (None, None) => return Ok(value),
            (Some(e), _) => e,
            (None, Some(e)) if attempt >= CREATE_ATTEMPTS => {
                return Err(ShaderError::Driver {
                    name: name.to_owned(),
                    message: e.to_string(),
                });
            }
            (None, Some(e)) => {
                log::warn!("{name}: driver internal error on attempt {attempt}, retrying: {e}");
                std::thread::sleep(CREATE_RETRY_DELAY);
                attempt += 1;
                continue;
            }
        };
        return Err(ShaderError::Compile {
            name: name.to_owned(),
            message: error.to_string(),
        });
    }
}

/// Attempts [`validated`] makes when the driver reports an internal error
/// creating a pipeline: Apple's Metal shader compiler service occasionally
/// dies while many pipelines compile at once ("XPC_ERROR_CONNECTION_INTERRUPTED")
/// and succeeds when asked again. Two: a failed attempt
/// costs about 9 s on Metal, and a kernel that fails twice keeps failing
/// (the tracing passes then fall back to another variant,
/// `passes::build_trace_variants`).
const CREATE_ATTEMPTS: u32 = 2;

/// Pause between those attempts.
const CREATE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// Entry points compiled with naga's forced loop bound, as (file, entry;
/// `*` for every entry of the file): every other module is compiled
/// without it ([`wgsl_module`]). Without the bound the driver compiles
/// these marches with different floating-point rounding, so the frames
/// would no longer be byte-identical to the reference ones, and they are
/// small (the fog's integration over its slices and the sky tables).
pub const LOOP_BOUNDED_ENTRIES: [(&str, &str); 2] =
    [("fog.wgsl", "fog_integrate"), ("sky_luts.wgsl", "*")];

/// A WGSL module from expanded `source` of shader file `file`, for entry
/// point `entry` (`None`: a module whose loops all keep the bound is not
/// needed, as for render pipelines). Call inside [`validated`].
///
/// naga's runtime checks stay on except `force_loop_bounding`, which wraps
/// every loop in a 64-bit iteration counter so that a compiler may not
/// assume termination. Every Lithium loop terminates by construction (a
/// fixed step bound, a level counter, a shrinking range or a hardware ray
/// query), and the counters cost registers and instructions in the hot
/// traversal loops: dropping them made 1080p frames 7-10 % faster on a
/// desktop GPU with byte-identical output. The entries in
/// [`LOOP_BOUNDED_ENTRIES`] keep them.
pub fn wgsl_module(
    device: &wgpu::Device,
    file: &str,
    entry: Option<&str>,
    source: String,
) -> wgpu::ShaderModule {
    let desc = wgpu::ShaderModuleDescriptor {
        label: Some(file),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    };
    let bounded = LOOP_BOUNDED_ENTRIES
        .iter()
        .any(|&(f, e)| f == file && (e == "*" || Some(e) == entry));
    if bounded {
        return device.create_shader_module(desc);
    }
    let mut checks = wgpu::ShaderRuntimeChecks::checked();
    checks.force_loop_bounding = false;
    // SAFETY: the only check turned off is the forced loop bound, whose
    // contract is that the shader has no infinite loop. Every loop in
    // `shaders/` is bounded: `for` loops by a constant or a uniform count,
    // the `loop`s of secondary.wgsl by the level index rising to the
    // coarsest level, beam.wgsl's by the level count, cache.wgsl's
    // compare-exchange until it succeeds or sees a key, emissive.wgsl's
    // and water_spray.wgsl's binary searches by their shrinking ranges, trace_rq.wgsl's by
    // `rayQueryProceed`, spray.wgsl's pixel loops by a rectangle
    // bounded by BOX_MAX_PIXELS, and view_model.wgsl's grid walk by three
    // times VIEW_MODEL_MAX_EDGE steps. A new unbounded loop must not be
    // added.
    unsafe { device.create_shader_module_trusted(desc, checks) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("lithium-shader-test-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("create temp dir");
        d
    }

    #[test]
    fn includes_resolve_once_and_cycles_terminate() {
        let d = temp_dir("inc");
        std::fs::write(
            d.join("a.wgsl"),
            "#include \"b.wgsl\"\n#include \"c.wgsl\"\nfn a() {}\n",
        )
        .unwrap();
        std::fs::write(d.join("b.wgsl"), "#include \"c.wgsl\"\nfn b() {}\n").unwrap();
        std::fs::write(d.join("c.wgsl"), "#include \"a.wgsl\"\nfn c() {}\n").unwrap();
        let l = ShaderLoader::new(Some(d.clone()));
        let src = l.load("a.wgsl").unwrap();
        assert_eq!(src, "fn c() {}\nfn b() {}\nfn a() {}\n");
        std::fs::write(d.join("bad.wgsl"), "#include b.wgsl\n").unwrap();
        assert!(matches!(
            l.load("bad.wgsl"),
            Err(ShaderError::BadInclude { line: 1, .. })
        ));
        assert!(matches!(l.load("nope.wgsl"), Err(ShaderError::NotFound(_))));
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn embedded_shaders_parse_with_naga() {
        // The embedded set is what release binaries run; every entry shader
        // must expand and pass naga's front end and validator.
        let l = ShaderLoader::embedded_only();
        for name in [
            "beam.wgsl",
            "primary.wgsl",
            "lighting.wgsl",
            "denoise.wgsl",
            "emissive.wgsl",
            "light_build.wgsl",
            "light_queue.wgsl",
            "fog.wgsl",
            "fog_emissive.wgsl",
            "specular.wgsl",
            "taa.wgsl",
            "upscale_inputs.wgsl",
            "fsr1.wgsl",
            "fsr3_prepare_inputs.wgsl",
            "fsr3_farthest.wgsl",
            "fsr3_shading_pyramid.wgsl",
            "fsr3_shading_change.wgsl",
            "fsr3_reactivity.wgsl",
            "fsr3_instability.wgsl",
            "fsr3_accumulate.wgsl",
            "fsr3_rcas.wgsl",
            "upscale_copy.wgsl",
            "composite.wgsl",
            "view_model.wgsl",
            "trace_test.wgsl",
            "attr_test.wgsl",
            "smoke_step.wgsl",
            "smoke_view.wgsl",
        ] {
            let src = l.load(name).unwrap();
            let module = naga::front::wgsl::parse_str(&src)
                .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(&src)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
        // The ray-query variants.
        let rq = crate::passes::TraceBackend::RayQuery.source();
        for name in [
            "lighting.wgsl",
            "fog.wgsl",
            "fog_emissive.wgsl",
            "emissive.wgsl",
            "trace_test.wgsl",
        ] {
            let src = l.load_variant(name, rq).unwrap();
            assert!(src.contains("rayQueryInitialize"), "{name}: no ray queries");
            let module = naga::front::wgsl::parse_str(&src)
                .unwrap_or_else(|e| panic!("{name} (rq): {}", e.emit_to_string(&src)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name} (rq): {e:?}"));
        }
    }
}
