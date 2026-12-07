//! Lithium renderer: wgpu context, GPU world mirror, compute passes,
//! camera and screenshots (ARCHITECTURE §6, §7).
//!
//! Everything is compute except the final fullscreen composite. The only
//! shader that knows the world structure is `trace.wgsl`.
//!
//! - [`GpuContext`]: instance, adapter, device and queue (headless or for a
//!   window surface).
//! - [`GpuWorld`]: buffers mirroring a [`lithium_core::World`] index for
//!   index, patched each frame from its dirty sets within a byte budget;
//!   [`LevelInfo`] / [`WorldUniform`] describe the level windows.
//! - [`Renderer`]: owns the mirror, the G-buffer and the passes (primary
//!   rays, soft sun shadow + one-bounce GI, temporal accumulation, à-trous,
//!   composite) and renders one frame into a window view or its own
//!   offscreen texture ([`RenderTarget`]); [`RendererStats`] carries GPU
//!   pass timings and upload statistics.
//! - [`Camera`] / [`CameraUniform`]: `f64` camera, camera-relative
//!   matrices; [`RenderSettings`] / [`DebugView`]: every runtime knob,
//!   delivered through one uniform.
//! - [`ShaderLoader`]: WGSL with `#include`, from disk (hot reload with the
//!   `hot-reload` feature) or embedded at build time.

#![warn(missing_docs)]
#![warn(unreachable_pub)]

pub mod accel;
pub mod blue_noise;
pub mod camera;
pub mod context;
pub mod flames;
pub mod gbuffer;
pub mod gpu_world;
#[cfg(feature = "hot-reload")]
pub mod hot_reload;
pub mod lights;
pub mod memory;
pub mod passes;
pub mod pipeline_cache;
pub mod present;
pub mod readback;
pub mod renderer;
pub mod settings;
pub mod shader;
pub mod smoke;
pub mod sun;
pub mod timing;
pub mod upscale;
pub mod view_model;
pub mod water;
pub mod wind;

use thiserror::Error;

pub use camera::{Camera, CameraUniform};
pub use context::GpuContext;
pub use gpu_world::{GpuObject, GpuWorld, LevelInfo, MAX_GPU_OBJECTS, UploadStats, WorldUniform};
pub use lights::{HeldLight, TorchLights};
pub use renderer::{RenderTarget, Renderer, RendererStats, UploadStages};
pub use settings::{DebugView, RenderSettings};
pub use shader::{ShaderError, ShaderLoader};
pub use timing::GpuSample;
pub use wind::WindUniform;

/// Re-export so dependants use the same wgpu version.
pub use wgpu;

/// Everything most users of the crate need: a context, a renderer, a
/// camera, the settings and the trace backend choice.
pub mod prelude {
    pub use crate::context::TraceBackendChoice;
    pub use crate::sun::Atmosphere;
    pub use crate::{
        Camera, DebugView, GpuContext, RenderError, RenderSettings, RenderTarget, Renderer,
        RendererStats, ShaderLoader,
    };
}

/// Renderer errors.
#[derive(Debug, Error)]
pub enum RenderError {
    /// No adapter matched (no Vulkan/Metal/DX12 GPU).
    #[error("no suitable GPU adapter: {0}")]
    NoAdapter(String),
    /// The device request failed.
    #[error("requesting the GPU device: {0}")]
    RequestDevice(String),
    /// A world buffer exceeds the device limits.
    #[error(
        "GPU buffer {name} needs {size} bytes but the device allows {limit}; lower the brick pool capacity"
    )]
    BufferTooLarge {
        /// Buffer name.
        name: &'static str,
        /// Requested size.
        size: u64,
        /// Device limit.
        limit: u64,
    },
    /// A shader failed to load or compile.
    #[error(transparent)]
    Shader(#[from] ShaderError),
    /// Reading a texture back failed.
    #[error("readback: {0}")]
    Readback(String),
    /// Writing a PNG failed.
    #[error("png: {0}")]
    Png(String),
    /// The operation needs an offscreen renderer.
    #[error("renderer has no offscreen target")]
    NotOffscreen,
    /// The output size does not fit the device (texture size limit or the
    /// G-buffer memory cap).
    #[error("output size {width}x{height} is too large: {reason}")]
    SizeTooLarge {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
        /// Which limit it exceeds.
        reason: String,
    },
}
