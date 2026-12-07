//! Apple MetalFX's temporal scaler (feature `metalfx`, macOS;
//! `docs/systems/upscaling.md` §8) on wgpu's Metal backend through
//! wgpu-hal's raw Metal objects and the objc2 bindings of MetalFX.
//!
//! MetalFX writes a texture of its own (its output must allow the usages
//! the scaler asks for, `outputTextureUsage`), which a copy pass
//! (`upscale_copy.wgsl`) moves into the engine's output.
//!
//! Apple Silicon / Metal conventions to verify when testing on macOS:
//! the jitter sign ([`JITTER_SIGN`], `LITHIUM_METALFX_JITTER_SIGN=-1`
//! flips it) and that MetalFX accepts the r32float depth.

use glam::UVec2;
use objc2::Message;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLPixelFormat, MTLTexture};
use objc2_metal_fx::{MTLFXTemporalScaler, MTLFXTemporalScalerBase, MTLFXTemporalScalerDescriptor};
use wgpu::hal::api::Metal;

use super::{Availability, UpscaleBackend, UpscaleContext};
use crate::context::GpuContext;
use crate::gbuffer::{self, Target};
use crate::shader::{ShaderError, ShaderLoader};

/// The sign of the engine's jitter as MetalFX gets it (see the module
/// documentation).
pub const JITTER_SIGN: f32 = 1.0;

/// The scaler for one (render, output) size and its output texture.
struct Scaler {
    scaler: Retained<ProtocolObject<dyn MTLFXTemporalScaler>>,
    internal: UVec2,
    output: Target,
}

/// The MetalFX backend.
pub struct MetalFx {
    scaler: Option<Scaler>,
    copy: wgpu::ComputePipeline,
    copy_layout: wgpu::BindGroupLayout,
    jitter_sign: f32,
}

impl std::fmt::Debug for MetalFx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MetalFx").finish_non_exhaustive()
    }
}

/// MetalFX's pixel format of a wgpu format the engine hands it.
fn pixel_format(f: wgpu::TextureFormat) -> MTLPixelFormat {
    match f {
        wgpu::TextureFormat::R32Float => MTLPixelFormat::R32Float,
        wgpu::TextureFormat::Rg32Float => MTLPixelFormat::RG32Float,
        _ => MTLPixelFormat::RGBA16Float,
    }
}

/// The raw Metal texture of `t`.
fn raw(t: &Target) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
    // SAFETY: reads the handle of a live texture; retained for the call.
    unsafe { t.texture.as_hal::<Metal>().map(|h| h.raw_handle().retain()) }
}

impl MetalFx {
    fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let c = wgpu::ShaderStages::COMPUTE;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("metalfx.copy"),
            entries: &[
                gbuffer::load_entry(0, c, gbuffer::TAA_FORMAT),
                gbuffer::storage_write_entry(1, gbuffer::TAA_FORMAT),
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layout: &wgpu::BindGroupLayout,
    ) -> Result<wgpu::ComputePipeline, ShaderError> {
        crate::passes::build_compute_entry(
            device,
            loader,
            "upscale_copy.wgsl",
            "upscale_copy",
            &[Some(layout)],
            &[],
        )
    }

    /// The backend on `ctx`'s Metal device, if MetalFX supports it.
    pub fn new(ctx: &GpuContext, loader: &ShaderLoader) -> Result<Self, String> {
        if ctx.adapter.get_info().backend != wgpu::Backend::Metal {
            return Err(super::NEEDS_MACOS.to_owned());
        }
        // SAFETY: reads the raw device of a live wgpu device.
        let supported = unsafe {
            let d = ctx
                .device
                .as_hal::<Metal>()
                .ok_or("the device is not Metal")?;
            MTLFXTemporalScalerDescriptor::supportsDevice(d.raw_device())
        };
        if !supported {
            return Err("MetalFX's temporal scaler does not support this GPU".to_owned());
        }
        let layout = Self::layout(&ctx.device);
        let copy = Self::build(&ctx.device, loader, &layout).map_err(|e| e.to_string())?;
        Ok(Self {
            scaler: None,
            copy,
            copy_layout: layout,
            jitter_sign: std::env::var("LITHIUM_METALFX_JITTER_SIGN")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .map_or(JITTER_SIGN, f32::signum),
        })
    }

    /// A scaler for `cx`'s sizes and formats.
    fn create(&self, cx: &UpscaleContext<'_>) -> Option<Scaler> {
        let f = cx.frame;
        let i = cx.inputs;
        // SAFETY: plain property setters on a new descriptor, and the
        // device of a live wgpu device.
        let scaler = unsafe {
            let d = MTLFXTemporalScalerDescriptor::new();
            d.setColorTextureFormat(pixel_format(cx.color.texture.format()));
            d.setDepthTextureFormat(pixel_format(i.depth.texture.format()));
            d.setMotionTextureFormat(pixel_format(i.motion.texture.format()));
            d.setOutputTextureFormat(MTLPixelFormat::RGBA16Float);
            d.setInputWidth(f.internal.x as usize);
            d.setInputHeight(f.internal.y as usize);
            d.setOutputWidth(f.output.x as usize);
            d.setOutputHeight(f.output.y as usize);
            d.setAutoExposureEnabled(false);
            let device = cx.device.as_hal::<Metal>()?;
            d.newTemporalScalerWithDevice(device.raw_device())?
        };
        // The output: every usage wgpu can give a storage texture plus a
        // render target, which covers what MetalFX asks for.
        let output = cx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("metalfx.output"),
            size: wgpu::Extent3d {
                width: f.output.x,
                height: f.output.y,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: gbuffer::TAA_FORMAT,
            usage: wgpu::TextureUsages::STORAGE_BINDING
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = output.create_view(&wgpu::TextureViewDescriptor::default());
        Some(Scaler {
            scaler,
            internal: f.internal,
            output: Target {
                texture: output,
                view,
            },
        })
    }
}

impl UpscaleBackend for MetalFx {
    fn label(&self) -> &str {
        "MetalFX"
    }

    fn release(&mut self, _device: &wgpu::Device) {
        self.scaler = None;
    }

    fn availability(&self) -> Availability {
        Availability::Ready
    }

    fn rebuild(&mut self, device: &wgpu::Device, loader: &ShaderLoader) -> Result<(), ShaderError> {
        self.copy = Self::build(device, loader, &self.copy_layout)?;
        Ok(())
    }

    fn record(&mut self, cx: &mut UpscaleContext<'_>) {
        let f = cx.frame;
        let stale = self.scaler.as_ref().is_none_or(|s| {
            let o = s.output.texture.size();
            s.internal != f.internal || UVec2::new(o.width, o.height) != f.output
        });
        if stale {
            self.scaler = self.create(cx);
        }
        let Some(s) = &self.scaler else {
            log::warn!("MetalFX: no scaler for this size");
            return;
        };
        let i = cx.inputs;
        let (Some(color), Some(depth), Some(motion), Some(out)) =
            (raw(cx.color), raw(&i.depth), raw(&i.motion), raw(&s.output))
        else {
            return;
        };
        let scaler = &s.scaler;
        let sign = self.jitter_sign;
        // SAFETY: MetalFX encodes into a Metal command buffer of its own
        // (`record_raw`), submitted between the frame before and after
        // it; the textures live until submission.
        unsafe {
            scaler.setColorTexture(Some(&color));
            scaler.setDepthTexture(Some(&depth));
            scaler.setMotionTexture(Some(&motion));
            scaler.setOutputTexture(Some(&out));
            scaler.setInputContentWidth(f.internal.x as usize);
            scaler.setInputContentHeight(f.internal.y as usize);
            scaler.setJitterOffsetX(sign * f.jitter.x);
            scaler.setJitterOffsetY(sign * f.jitter.y);
            // The engine's motion is in uv; MetalFX wants pixels.
            scaler.setMotionVectorScaleX(f.internal.x as f32);
            scaler.setMotionVectorScaleY(f.internal.y as f32);
            scaler.setDepthReversed(true);
            scaler.setReset(f.reset || stale);
            cx.record_raw("metalfx", |encoder| {
                encoder.as_hal_mut::<Metal, _, _>(|enc| {
                    if let Some(cmd) = enc.and_then(|e| e.raw_command_buffer()) {
                        scaler.encodeToCommandBuffer(cmd);
                    }
                })
            });
        }
        // MetalFX's output into the engine's.
        let group = cx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("metalfx.copy"),
            layout: &self.copy_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&s.output.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&cx.output.view),
                },
            ],
        });
        let mut pass = cx.encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("metalfx copy"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.copy);
        pass.set_bind_group(0, &group, &[]);
        let (x, y) = crate::passes::dispatch_size(f.output);
        pass.dispatch_workgroups(x, y, 1);
    }
}
