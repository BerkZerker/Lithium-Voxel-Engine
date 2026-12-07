//! Upscalers (`docs/systems/upscaling.md`): the stage after the exposure
//! and bloom passes that turns this frame's internal-resolution colour
//! into the output-size image the composite shows.
//!
//! The engine's own upscaling TAA ([`Upscaler::Taau`], `taa.wgsl`) is the
//! default. The other backends plug in behind [`UpscaleBackend`]: they
//! read the inputs every temporal upscaler needs
//! ([`inputs::UpscaleInputs`]: jittered colour, device depth, motion
//! vectors, reactive and transparency masks) and write the output-size
//! TAA history texture the composite reads.
//!
//! Built in: AMD FidelityFX Super Resolution 1 ([`fsr1`], spatial, after
//! the engine's TAA at the internal resolution) and 3.1 ([`fsr3`],
//! temporal), both ported to WGSL from AMD's MIT-licensed FidelityFX SDK;
//! NVIDIA DLSS Super Resolution and Ray Reconstruction behind the `dlss`
//! cargo feature (`dlss`, Vulkan, NVIDIA's NGX SDK fetched by the user);
//! Apple MetalFX's temporal scaler behind the `metalfx` feature on macOS.
//! A game adds its own backend with [`crate::Renderer::register_upscaler`]
//! and selects it with [`Upscaler::Custom`] (`docs/systems/extending.md`).

#[cfg(feature = "dlss")]
pub mod dlss;
pub mod fsr1;
pub mod fsr3;
pub mod inputs;
#[cfg(all(target_os = "macos", feature = "metalfx"))]
pub mod metalfx;
mod stage;

pub use inputs::{UpscaleInputs, UpscaleMasks};
pub use stage::{StageFrame, Upscaling};

use glam::{UVec2, Vec2};

/// Which upscaler turns the internal image into the output image
/// ([`crate::RenderSettings::upscaler`], `--upscaler`, the A/B panel's
/// "upscaler").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum Upscaler {
    /// The engine's TAA (`taa.wgsl`): at resolution scale 1 plain TAA,
    /// below it the upscaling TAA. The default.
    #[default]
    Taau,
    /// AMD FSR 1: the engine's TAA at the internal resolution, then EASU
    /// (edge-adaptive spatial upsampling) and RCAS (sharpening) to the
    /// output size. Any GPU.
    Fsr1,
    /// AMD FSR 3.1's temporal upscaler, ported to WGSL. Any GPU.
    Fsr3,
    /// NVIDIA DLSS Super Resolution through NGX (feature `dlss`, Vulkan,
    /// RTX GPUs).
    Dlss,
    /// NVIDIA DLSS Ray Reconstruction (feature `dlss`): DLSS with its own
    /// denoiser in place of the engine's temporal and à-trous filters.
    DlssRr,
    /// Apple MetalFX's temporal scaler (feature `metalfx`, macOS).
    MetalFx,
    /// A backend a game registered ([`crate::Renderer::register_upscaler`]),
    /// by registration order.
    Custom(u8),
}

impl Upscaler {
    /// The built-in upscalers, in the A/B panel's order.
    pub const BUILTIN: [Upscaler; 6] = [
        Upscaler::Taau,
        Upscaler::Fsr1,
        Upscaler::Fsr3,
        Upscaler::Dlss,
        Upscaler::DlssRr,
        Upscaler::MetalFx,
    ];

    /// The `--upscaler` value.
    pub fn name(self) -> &'static str {
        match self {
            Upscaler::Taau => "taau",
            Upscaler::Fsr1 => "fsr1",
            Upscaler::Fsr3 => "fsr3",
            Upscaler::Dlss => "dlss",
            Upscaler::DlssRr => "dlss-rr",
            Upscaler::MetalFx => "metalfx",
            Upscaler::Custom(_) => "custom",
        }
    }

    /// The display name.
    pub fn label(self) -> &'static str {
        match self {
            Upscaler::Taau => "TAA",
            Upscaler::Fsr1 => "FSR 1",
            Upscaler::Fsr3 => "FSR 3",
            Upscaler::Dlss => "DLSS",
            Upscaler::DlssRr => "DLSS Ray Reconstruction",
            Upscaler::MetalFx => "MetalFX",
            Upscaler::Custom(_) => "custom",
        }
    }

    /// The built-in upscaler named `s` ([`Upscaler::name`]).
    pub fn parse(s: &str) -> Option<Upscaler> {
        Upscaler::BUILTIN.into_iter().find(|u| u.name() == s)
    }

    /// Whether the engine's TAA runs first and the backend gets its
    /// anti-aliased output (a spatial upscaler).
    pub fn spatial(self) -> bool {
        matches!(self, Upscaler::Fsr1)
    }

    /// Whether the composite's sharpen applies to this upscaler's output
    /// (the others sharpen themselves, with
    /// [`crate::RenderSettings::taau_sharpen`] as their strength, or not
    /// at all).
    pub fn composite_sharpens(self) -> bool {
        matches!(self, Upscaler::Taau)
    }

    /// Whether the build holds this backend at all; `Err` names the
    /// cargo feature or platform it needs.
    pub fn compiled(self) -> Result<(), &'static str> {
        match self {
            Upscaler::Taau | Upscaler::Fsr1 | Upscaler::Fsr3 | Upscaler::Custom(_) => Ok(()),
            Upscaler::Dlss | Upscaler::DlssRr => {
                if cfg!(feature = "dlss") {
                    Ok(())
                } else {
                    Err(NOT_BUILT_DLSS)
                }
            }
            Upscaler::MetalFx => {
                if cfg!(all(target_os = "macos", feature = "metalfx")) {
                    Ok(())
                } else if cfg!(target_os = "macos") {
                    Err(NOT_BUILT_METALFX)
                } else {
                    Err(NEEDS_MACOS)
                }
            }
        }
    }

    /// The camera jitter of frame `frame` in internal pixels, for an
    /// `internal` image upscaled to `output`: the engine's eight-sample
    /// Halton (2, 3) for its own TAA (unchanged), else the Halton (2, 3)
    /// sequence over AMD's recommended phase count, `8 * (output /
    /// internal)^2` (FSR 3.1 and DLSS both want enough phases to cover
    /// every output pixel; [`jitter_phases`]).
    pub fn jitter(self, frame: u32, internal: UVec2, output: UVec2) -> Vec2 {
        if matches!(self, Upscaler::Taau | Upscaler::Fsr1) {
            return crate::camera::taa_jitter(frame);
        }
        let n = jitter_phases(internal.x, output.x);
        halton_jitter(frame % n)
    }
}

/// The jitter sequence length AMD recommends for an `internal`-wide image
/// upscaled to `output` wide (`ffxFsr3UpscalerGetJitterPhaseCount`):
/// `8 * (output / internal)^2`, at least 8.
pub fn jitter_phases(internal: u32, output: u32) -> u32 {
    let r = output as f32 / internal.max(1) as f32;
    ((8.0 * r * r) as u32).max(8)
}

/// Halton (2, 3) point `index + 1`, centred on the pixel: in
/// [-0.5, 0.5)^2 (`ffxFsr3UpscalerGetJitterOffset`).
pub fn halton_jitter(index: u32) -> Vec2 {
    fn halton(mut i: u32, base: u32) -> f32 {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    }
    Vec2::new(halton(index + 1, 2), halton(index + 1, 3)) - 0.5
}

/// The usual quality modes of FSR, DLSS and MetalFX as resolution scales
/// (`--upscale-bench` measures each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UpscaleQuality {
    /// Native resolution: anti-aliasing only (FSR's "native AA", DLAA).
    Native,
    /// 1 / 1.5 per axis.
    Quality,
    /// 1 / 1.7 per axis (DLSS 0.58).
    Balanced,
    /// 1 / 2 per axis.
    Performance,
    /// 1 / 3 per axis.
    UltraPerformance,
}

impl UpscaleQuality {
    /// Every mode, finest first.
    pub const ALL: [UpscaleQuality; 5] = [
        UpscaleQuality::Native,
        UpscaleQuality::Quality,
        UpscaleQuality::Balanced,
        UpscaleQuality::Performance,
        UpscaleQuality::UltraPerformance,
    ];

    /// Resolution scale per axis.
    pub fn scale(self) -> f32 {
        match self {
            UpscaleQuality::Native => 1.0,
            UpscaleQuality::Quality => 1.0 / 1.5,
            UpscaleQuality::Balanced => 1.0 / 1.7,
            UpscaleQuality::Performance => 0.5,
            UpscaleQuality::UltraPerformance => 1.0 / 3.0,
        }
    }

    /// Short name (`quality`, ...).
    pub fn name(self) -> &'static str {
        match self {
            UpscaleQuality::Native => "native",
            UpscaleQuality::Quality => "quality",
            UpscaleQuality::Balanced => "balanced",
            UpscaleQuality::Performance => "performance",
            UpscaleQuality::UltraPerformance => "ultra-performance",
        }
    }
}

/// Why DLSS and DLSS Ray Reconstruction cannot run on a device: the shared
/// message shown by the settings menu, the A/B panel and the log (as for
/// the next three constants).
pub const NEEDS_NVIDIA_VULKAN: &str = "needs an NVIDIA GPU under Vulkan";
/// Why MetalFX cannot run on a device.
pub const NEEDS_MACOS: &str = "needs macOS";
/// Why DLSS is not in this build.
pub const NOT_BUILT_DLSS: &str = "not built with --features dlss";
/// Why MetalFX is not in this macOS build.
pub const NOT_BUILT_METALFX: &str = "not built with --features metalfx";

/// Whether an upscaler can run on this device, and why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// It runs.
    Ready,
    /// It cannot run here; the reason, for the panel and the log.
    Unavailable(String),
}

impl Availability {
    /// Whether it runs.
    pub fn ready(&self) -> bool {
        matches!(self, Availability::Ready)
    }

    /// The reason it cannot run (empty when it can).
    pub fn reason(&self) -> &str {
        match self {
            Availability::Ready => "",
            Availability::Unavailable(r) => r,
        }
    }
}

/// The reasons each built-in upscaler cannot run on the current device,
/// recorded when a renderer is created (`None` before: only the build's
/// features are known). The A/B panel greys out these choices.
static AVAILABILITY: std::sync::RwLock<[Option<String>; 6]> =
    std::sync::RwLock::new([None, None, None, None, None, None]);

/// Why built-in upscaler `u` cannot run here, or `None` when it can (or
/// nothing is known yet beyond the build: [`Upscaler::compiled`]).
pub fn unavailable_reason(u: Upscaler) -> Option<String> {
    if let Err(e) = u.compiled() {
        return Some(e.to_owned());
    }
    let i = Upscaler::BUILTIN.iter().position(|&b| b == u)?;
    AVAILABILITY.read().ok().and_then(|a| a[i].clone())
}

/// PCI vendor id of NVIDIA.
const NVIDIA_VENDOR: u32 = 0x10DE;

/// What can be told about each built-in upscaler from the build and the
/// adapter alone, without creating a backend (DLSS still has to load NGX
/// and query the driver when first selected).
pub fn quick_availability(ctx: &crate::GpuContext) -> [Availability; 6] {
    let info = ctx.adapter.get_info();
    Upscaler::BUILTIN.map(|u| {
        if let Err(e) = u.compiled() {
            return Availability::Unavailable(e.to_owned());
        }
        match u {
            Upscaler::Dlss | Upscaler::DlssRr
                if info.backend != wgpu::Backend::Vulkan || info.vendor != NVIDIA_VENDOR =>
            {
                Availability::Unavailable(NEEDS_NVIDIA_VULKAN.to_owned())
            }
            Upscaler::MetalFx if info.backend != wgpu::Backend::Metal => {
                Availability::Unavailable(NEEDS_MACOS.to_owned())
            }
            _ => Availability::Ready,
        }
    })
}

/// Record that built-in upscaler `u` cannot run here (its backend failed
/// to start).
pub(crate) fn note_unavailable(u: Upscaler, why: &str) {
    if let (Some(i), Ok(mut a)) = (
        Upscaler::BUILTIN.iter().position(|&b| b == u),
        AVAILABILITY.write(),
    ) {
        a[i] = Some(why.to_owned());
    }
}

/// Record what the renderer found about each built-in upscaler.
pub(crate) fn record_availability(found: [Availability; 6]) {
    if let Ok(mut a) = AVAILABILITY.write() {
        for (slot, f) in a.iter_mut().zip(found) {
            *slot = match f {
                Availability::Ready => None,
                Availability::Unavailable(r) => Some(r),
            };
        }
    }
}

/// One frame's parameters every backend needs, in the conventions
/// `docs/systems/upscaling-math.md` defines.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UpscaleFrame {
    /// Internal (render) size.
    pub internal: UVec2,
    /// Output (display) size.
    pub output: UVec2,
    /// This frame's camera jitter in internal pixels: the pixel centre
    /// `i + 0.5` shows the unjittered image at `i + 0.5 - jitter`
    /// ([`crate::camera::CameraUniform::jitter`] times the internal size;
    /// FSR's convention).
    pub jitter: Vec2,
    /// Last frame's jitter, likewise.
    pub prev_jitter: Vec2,
    /// Jitter sequence length ([`jitter_phases`]).
    pub jitter_phases: u32,
    /// Discard every history (a cut, a resize, a backend switch).
    pub reset: bool,
    /// Camera near plane, metres: the device depth is `near / z`
    /// (reverse-Z, infinite far plane).
    pub near: f32,
    /// Vertical field of view, radians.
    pub fov_y: f32,
    /// Seconds since the previous frame.
    pub delta_time: f32,
    /// Sharpening strength, 0..=1 ([`crate::RenderSettings::taau_sharpen`]).
    pub sharpness: f32,
    /// World (camera-centred) to view rotation: DLSS Ray
    /// Reconstruction's `WorldToViewMatrix` (the guides' normals are in
    /// world space).
    pub world_to_view: glam::Mat4,
    /// View to clip: the reverse-Z infinite projection of the unjittered
    /// camera.
    pub view_to_clip: glam::Mat4,
}

/// What a backend records into: the frame's encoder, its inputs and the
/// output texture.
pub struct UpscaleContext<'a> {
    /// The device (resources are created lazily on resize).
    pub device: &'a wgpu::Device,
    /// The queue (uniform uploads).
    pub queue: &'a wgpu::Queue,
    /// The frame's encoder.
    pub encoder: &'a mut wgpu::CommandEncoder,
    /// The colour to upscale: [`UpscaleInputs::color`] for a temporal
    /// backend, the engine TAA's anti-aliased internal image for a
    /// spatial one ([`Upscaler::spatial`]).
    pub color: &'a crate::gbuffer::Target,
    /// The inputs ([`inputs::UpscaleInputs`]; not written this frame for
    /// a spatial backend).
    pub inputs: &'a UpscaleInputs,
    /// The output: the TAA history texture of this frame's parity at the
    /// output size (`gbuffer::TAA_FORMAT`, storage-writable), which the
    /// composite shows and the next frame's engine TAA would read.
    pub output: &'a crate::gbuffer::Target,
    /// The frame's parameters.
    pub frame: UpscaleFrame,
    /// Command buffers finished ahead of [`Self::encoder`], submitted
    /// before it in this order ([`Self::record_raw`]).
    finished: &'a mut Vec<wgpu::CommandBuffer>,
}

impl UpscaleContext<'_> {
    /// Record raw backend commands (NGX, MetalFX through
    /// `CommandEncoder::as_hal_mut`) in a command buffer of their own:
    /// wgpu forbids its encoding API and the raw one on the same encoder.
    /// The frame's encoder so far is finished, `f` records into a fresh
    /// encoder, and [`Self::encoder`] continues in a third; the renderer
    /// submits the three in order. wgpu tracks nothing `f` records:
    /// transition what it touches through [`Self::encoder`] first, and
    /// leave every image in the layout it was handed.
    pub fn record_raw<R>(
        &mut self,
        label: &str,
        f: impl FnOnce(&mut wgpu::CommandEncoder) -> R,
    ) -> R {
        let after = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame (after upscale)"),
            });
        self.finished
            .push(std::mem::replace(self.encoder, after).finish());
        let mut raw = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some(label) });
        let r = f(&mut raw);
        self.finished.push(raw.finish());
        r
    }
}

/// An upscaler backend: given the frame's inputs, write the output-size
/// image. Built-ins live in this module; a game registers its own with
/// [`crate::Renderer::register_upscaler`] (`docs/systems/extending.md`).
pub trait UpscaleBackend {
    /// Display name (logs, the bench).
    fn label(&self) -> &str;

    /// Whether it can run on this device, and why not.
    fn availability(&self) -> Availability {
        Availability::Ready
    }

    /// Rebuild the pipelines from the current shader sources (hot
    /// reload); on error the old ones stay.
    fn rebuild(
        &mut self,
        _device: &wgpu::Device,
        _loader: &crate::ShaderLoader,
    ) -> Result<(), crate::ShaderError> {
        Ok(())
    }

    /// Record the frame. Called only while the backend is selected; a
    /// change of sizes arrives here first (with `frame.reset` set), so a
    /// backend (re)creates its resources lazily.
    fn record(&mut self, cx: &mut UpscaleContext<'_>);

    /// Free the resources made for the last sizes (the backend is no
    /// longer selected, or the G-buffer is being remade); the next
    /// [`UpscaleBackend::record`] makes them again. A backend that keeps
    /// none needs nothing here.
    fn release(&mut self, _device: &wgpu::Device) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for u in Upscaler::BUILTIN {
            assert_eq!(Upscaler::parse(u.name()), Some(u));
        }
        assert_eq!(Upscaler::parse("nope"), None);
    }

    #[test]
    fn engine_jitter_is_unchanged() {
        let (i, o) = (UVec2::new(960, 540), UVec2::new(1920, 1080));
        for f in 0..20 {
            assert_eq!(Upscaler::Taau.jitter(f, i, o), crate::camera::taa_jitter(f));
        }
    }

    #[test]
    fn fsr_phase_count_and_jitter() {
        // ffxFsr3UpscalerGetJitterPhaseCount: 8 * ratio^2.
        assert_eq!(jitter_phases(1280, 1920), 18);
        assert_eq!(jitter_phases(960, 1920), 32);
        assert_eq!(jitter_phases(1920, 1920), 8);
        // Halton (2, 3) from index 1, centred.
        assert_eq!(halton_jitter(0), Vec2::new(0.0, 1.0 / 3.0 - 0.5));
        assert_eq!(halton_jitter(1), Vec2::new(0.25 - 0.5, 2.0 / 3.0 - 0.5));
        for k in 0..64 {
            let j = halton_jitter(k);
            assert!(j.cmpge(Vec2::splat(-0.5)).all() && j.cmplt(Vec2::splat(0.5)).all());
        }
    }

    #[test]
    fn quality_scales() {
        assert_eq!(UpscaleQuality::Performance.scale(), 0.5);
        assert!((UpscaleQuality::Balanced.scale() - 0.588).abs() < 1e-3);
    }

    /// Wgpu panics when one encoder mixes its own commands with raw
    /// (`as_hal_mut`) recording, which DLSS did on the frame's encoder;
    /// [`UpscaleContext::record_raw`] gives the raw commands an encoder of
    /// their own.
    #[test]
    #[ignore = "needs a GPU"]
    #[cfg(not(target_vendor = "apple"))]
    fn raw_recording_after_wgpu_commands() {
        let ctx = crate::GpuContext::new_headless().expect("a GPU adapter");
        let device = &ctx.device;
        let inputs = inputs::UpscaleInputs::new(device, UVec2::splat(8));
        let output = crate::gbuffer::Target::new(
            device,
            "out",
            UVec2::splat(16),
            crate::gbuffer::TAA_FORMAT,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut finished = Vec::new();
        let mut cx = UpscaleContext {
            device,
            queue: &ctx.queue,
            encoder: &mut encoder,
            color: &inputs.color,
            inputs: &inputs,
            output: &output,
            frame: UpscaleFrame {
                internal: UVec2::splat(8),
                output: UVec2::splat(16),
                jitter: Vec2::ZERO,
                prev_jitter: Vec2::ZERO,
                jitter_phases: 8,
                reset: true,
                near: 0.1,
                fov_y: 1.0,
                delta_time: 0.016,
                sharpness: 0.0,
                world_to_view: glam::Mat4::IDENTITY,
                view_to_clip: glam::Mat4::IDENTITY,
            },
            finished: &mut finished,
        };
        cx.encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::TextureTransition {
                texture: &output.texture,
                selector: None,
                state: wgpu::TextureUses::STORAGE_READ_WRITE,
            }),
        );
        // SAFETY: records nothing.
        cx.record_raw("raw", |raw| unsafe {
            raw.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|_| ())
        });
        drop(cx.encoder.begin_compute_pass(&Default::default()));
        assert_eq!(finished.len(), 2);
        ctx.queue
            .submit(finished.drain(..).chain(std::iter::once(encoder.finish())));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("the device finishes the frame");
    }
}
