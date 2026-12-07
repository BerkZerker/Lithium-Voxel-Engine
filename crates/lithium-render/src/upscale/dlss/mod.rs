//! NVIDIA DLSS Super Resolution and Ray Reconstruction through NGX on
//! wgpu's Vulkan backend (feature `dlss`; `docs/systems/upscaling.md`
//! "DLSS"). The NGX static library comes from NVIDIA's DLSS SDK, which
//! the user fetches (`DLSS_SDK`, `build.rs`); its licence forbids
//! redistributing it in source form, and nothing of it is in this
//! repository. The device must carry NGX's Vulkan extensions
//! ([`vk`], used by `GpuContext`); on another vendor or backend the
//! backend reports itself unavailable and the engine's TAA runs.
//!
//! Per frame the inputs are transitioned to sampled-read and the output
//! to storage-write on the frame's encoder, then NGX records into a
//! Vulkan command buffer of its own (`UpscaleContext::record_raw`: wgpu
//! forbids raw and wgpu encoding on one encoder), submitted in order
//! between the frame before and after it.
//!
//! Verified on Linux with DLSS SDK 310.9.16: the jitter sign
//! ([`JITTER_SIGN`]) and the bench; the matrices' layout in
//! [`Dlss::record`] follows NVIDIA's guide but does not change RR's
//! output.

mod ngx;
pub mod vk;

use std::ffi::{c_char, c_int, c_void};

use glam::UVec2;
use wgpu::hal::api::Vulkan;

use super::{Availability, UpscaleBackend, UpscaleContext};
use crate::context::GpuContext;
use crate::gbuffer::Target;

/// PCI vendor id of NVIDIA.
const NVIDIA_VENDOR: u32 = 0x10DE;

/// The project id NGX registers Lithium under (a fixed UUID; NVIDIA
/// assigns real ones to shipped titles).
const PROJECT_ID: &[u8] = b"5f0c1e5a-7a3b-4c1d-9e2f-11a7e0d1c0de\0";
/// Engine version reported to NGX.
const ENGINE_VERSION: &[u8] = b"0.1.0\0";

/// The sign the engine's jitter is handed to DLSS with: the engine's
/// pixel centre `i + 0.5` shows the scene at `i + 0.5 - jitter` (FSR's
/// convention); DLSS's guide describes the jitter as the offset of the
/// sample from the pixel centre, the same sign. Verified on an NVIDIA GPU:
/// `LITHIUM_DLSS_JITTER_SIGN=-1` gives a visibly softer image.
pub const JITTER_SIGN: f32 = 1.0;

fn jitter_sign() -> f32 {
    std::env::var("LITHIUM_DLSS_JITTER_SIGN")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .map_or(JITTER_SIGN, f32::signum)
}

fn name(n: &[u8]) -> *const c_char {
    n.as_ptr().cast()
}

/// The NGX feature for one (render, output) size.
struct Feature {
    handle: *mut ngx::NgxHandle,
    internal: UVec2,
    output: UVec2,
}

/// The DLSS backend (Super Resolution, or Ray Reconstruction when `rr`).
pub struct Dlss {
    rr: bool,
    device: ash::vk::Device,
    params: *mut ngx::NgxParameter,
    feature: Option<Feature>,
    jitter_sign: f32,
}

impl std::fmt::Debug for Dlss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dlss")
            .field("rr", &self.rr)
            .finish_non_exhaustive()
    }
}

/// `wchar_t` string of `s`, NUL-terminated.
fn wide(s: &str) -> Vec<ngx::WChar> {
    s.chars()
        .map(|c| c as ngx::WChar)
        .chain(std::iter::once(0))
        .collect()
}

impl Dlss {
    /// Initialise NGX on `ctx`'s Vulkan device and check that the driver
    /// offers DLSS (or Ray Reconstruction when `rr`); `Err` names why not.
    pub fn new(ctx: &GpuContext, rr: bool) -> Result<Self, String> {
        let info = ctx.adapter.get_info();
        if info.backend != wgpu::Backend::Vulkan || info.vendor != NVIDIA_VENDOR {
            return Err(super::NEEDS_NVIDIA_VULKAN.to_owned());
        }
        // SAFETY: the guards only read raw handles, which outlive NGX's
        // use of them (the context outlives the renderer's backends).
        let (instance, gipa, gdpa, physical, device) = unsafe {
            let inst = ctx
                .instance
                .as_hal::<Vulkan>()
                .ok_or("the instance is not Vulkan")?;
            let shared = inst.shared_instance();
            let entry = shared.entry();
            let raw = shared.raw_instance();
            let physical = ctx
                .adapter
                .as_hal::<Vulkan>()
                .ok_or("the adapter is not Vulkan")?
                .raw_physical_device();
            let device = ctx
                .device
                .as_hal::<Vulkan>()
                .ok_or("the device is not Vulkan")?
                .raw_device()
                .handle();
            (
                raw.handle(),
                entry.static_fn().get_instance_proc_addr,
                raw.fp_v1_0().get_device_proc_addr,
                physical,
                device,
            )
        };
        let data = wide(&std::env::temp_dir().to_string_lossy());
        // The DLSS runtime libraries: the SDK's release folder when
        // DLSS_SDK is set at run time, else beside the executable.
        let rel = if cfg!(windows) {
            "lib/Windows_x86_64/rel"
        } else {
            "lib/Linux_x86_64/rel"
        };
        let sdk_dir = std::env::var("DLSS_SDK")
            .ok()
            .map(|d| wide(&format!("{d}/{rel}")));
        let paths: Vec<*const ngx::WChar> = sdk_dir.iter().map(|p| p.as_ptr()).collect();
        let feature_info = ngx::FeatureCommonInfo {
            path_list_info: ngx::PathListInfo {
                path: if paths.is_empty() {
                    std::ptr::null()
                } else {
                    paths.as_ptr()
                },
                length: paths.len() as u32,
            },
            internal_data: std::ptr::null_mut(),
            logging_info: ngx::LoggingInfo {
                logging_callback: None,
                minimum_logging_level: 0,
                disable_other_logging_sinks: false,
            },
        };
        // SAFETY: valid handles of a live device; strings outlive the call.
        let r = unsafe {
            ngx::NVSDK_NGX_VULKAN_Init_with_ProjectID(
                name(PROJECT_ID),
                ngx::ENGINE_TYPE_CUSTOM,
                name(ENGINE_VERSION),
                data.as_ptr(),
                instance,
                physical,
                device,
                gipa,
                gdpa,
                &feature_info,
                ngx::NGX_VERSION_API,
            )
        };
        if !ngx::succeeded(r) {
            return Err(format!(
                "NGX did not initialise ({r:#x}): driver too old, or the device lacks NGX's extensions"
            ));
        }
        let mut caps = std::ptr::null_mut();
        // SAFETY: NGX is initialised; `caps` receives its parameter block.
        let available = unsafe {
            if !ngx::succeeded(ngx::NVSDK_NGX_VULKAN_GetCapabilityParameters(&mut caps)) {
                0
            } else {
                let mut v: c_int = 0;
                let key = if rr {
                    ngx::name::SUPER_SAMPLING_DENOISING_AVAILABLE
                } else {
                    ngx::name::SUPER_SAMPLING_AVAILABLE
                };
                ngx::NVSDK_NGX_Parameter_GetI(caps, name(key), &mut v);
                let mut old: c_int = 0;
                ngx::NVSDK_NGX_Parameter_GetI(
                    caps,
                    name(ngx::name::SUPER_SAMPLING_NEEDS_UPDATED_DRIVER),
                    &mut old,
                );
                ngx::NVSDK_NGX_VULKAN_DestroyParameters(caps);
                if old != 0 { -1 } else { v }
            }
        };
        let fail = |why: &str| {
            // SAFETY: shuts down what Init started.
            unsafe { ngx::NVSDK_NGX_VULKAN_Shutdown1(device) };
            Err(why.to_owned())
        };
        match available {
            1 => {}
            -1 => return fail("DLSS needs a newer NVIDIA driver"),
            _ if rr => return fail("the driver offers no DLSS Ray Reconstruction"),
            _ => return fail("the driver offers no DLSS Super Resolution"),
        }
        let mut params = std::ptr::null_mut();
        // SAFETY: NGX is initialised.
        if !ngx::succeeded(unsafe { ngx::NVSDK_NGX_VULKAN_AllocateParameters(&mut params) }) {
            return fail("NGX could not allocate parameters");
        }
        log::info!(
            "DLSS: NGX ready ({})",
            if rr {
                "Ray Reconstruction"
            } else {
                "Super Resolution"
            }
        );
        Ok(Self {
            rr,
            device,
            params,
            feature: None,
            jitter_sign: jitter_sign(),
        })
    }

    fn set_ui(&self, n: &[u8], v: u32) {
        // SAFETY: `params` is NGX's live parameter block; `n` NUL-terminated.
        unsafe { ngx::NVSDK_NGX_Parameter_SetUI(self.params, name(n), v) }
    }

    fn set_i(&self, n: &[u8], v: i32) {
        // SAFETY: as `set_ui`.
        unsafe { ngx::NVSDK_NGX_Parameter_SetI(self.params, name(n), v) }
    }

    fn set_f(&self, n: &[u8], v: f32) {
        // SAFETY: as `set_ui`.
        unsafe { ngx::NVSDK_NGX_Parameter_SetF(self.params, name(n), v) }
    }

    fn set_ptr(&self, n: &[u8], v: *mut c_void) {
        // SAFETY: as `set_ui`; `v` lives until the evaluation is recorded.
        unsafe { ngx::NVSDK_NGX_Parameter_SetVoidPointer(self.params, name(n), v) }
    }

    /// Release the feature (after the GPU finished with it).
    fn release_feature(&mut self, device: &wgpu::Device) {
        if let Some(f) = self.feature.take() {
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            // SAFETY: the GPU is idle; the handle came from CreateFeature1.
            unsafe { ngx::NVSDK_NGX_VULKAN_ReleaseFeature(f.handle) };
        }
    }
}

impl Drop for Dlss {
    fn drop(&mut self) {
        // SAFETY: the renderer drops its backends before the device; the
        // handles came from NGX.
        unsafe {
            if let Some(f) = self.feature.take() {
                ngx::NVSDK_NGX_VULKAN_ReleaseFeature(f.handle);
            }
            ngx::NVSDK_NGX_VULKAN_DestroyParameters(self.params);
            ngx::NVSDK_NGX_VULKAN_Shutdown1(self.device);
        }
    }
}

/// NGX's description of `t` (an image view of a single-mip 2D texture).
fn resource(t: &Target, read_write: bool) -> Option<ngx::ResourceVk> {
    let format = match t.texture.format() {
        wgpu::TextureFormat::Rgba16Float => ash::vk::Format::R16G16B16A16_SFLOAT,
        wgpu::TextureFormat::R32Float => ash::vk::Format::R32_SFLOAT,
        wgpu::TextureFormat::Rg32Float => ash::vk::Format::R32G32_SFLOAT,
        _ => return None,
    };
    let size = t.texture.size();
    // SAFETY: raw handles of live textures, read only.
    let (image, view) = unsafe {
        (
            t.texture.as_hal::<Vulkan>()?.raw_handle(),
            t.view.as_hal::<Vulkan>()?.raw_handle(),
        )
    };
    Some(ngx::ResourceVk {
        resource: ngx::ResourceInfoVk {
            image_view: ngx::ImageViewInfoVk {
                image_view: view,
                image,
                subresource_range: ash::vk::ImageSubresourceRange {
                    aspect_mask: ash::vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                },
                format,
                width: size.width,
                height: size.height,
            },
        },
        ty: ngx::RESOURCE_VK_TYPE_IMAGEVIEW,
        read_write,
    })
}

impl UpscaleBackend for Dlss {
    fn label(&self) -> &str {
        if self.rr { "DLSS RR" } else { "DLSS" }
    }

    fn release(&mut self, device: &wgpu::Device) {
        self.release_feature(device);
    }

    fn availability(&self) -> Availability {
        Availability::Ready
    }

    fn record(&mut self, cx: &mut UpscaleContext<'_>) {
        let f = cx.frame;
        if self
            .feature
            .as_ref()
            .is_some_and(|ft| ft.internal != f.internal || ft.output != f.output)
        {
            self.release_feature(cx.device);
        }
        let i = cx.inputs;
        let mut inputs = vec![cx.color, &i.depth, &i.motion, &i.masks];
        if self.rr {
            inputs.extend([&i.diffuse_albedo, &i.specular_albedo, &i.normal_roughness]);
        }
        cx.encoder.transition_resources(
            std::iter::empty(),
            inputs
                .iter()
                .map(|t| wgpu::TextureTransition {
                    texture: &t.texture,
                    selector: None,
                    state: wgpu::TextureUses::RESOURCE,
                })
                .chain(std::iter::once(wgpu::TextureTransition {
                    texture: &cx.output.texture,
                    selector: None,
                    state: wgpu::TextureUses::STORAGE_READ_WRITE,
                })),
        );
        let mut res: Vec<ngx::ResourceVk> = Vec::with_capacity(inputs.len() + 1);
        for t in &inputs {
            match resource(t, false) {
                Some(r) => res.push(r),
                None => return,
            }
        }
        let Some(out) = resource(cx.output, true) else {
            return;
        };
        res.push(out);
        let ratio = f.internal.x as f32 / f.output.x.max(1) as f32;
        let quality = if ratio >= 0.99 {
            ngx::PERF_DLAA
        } else if ratio >= 0.65 {
            ngx::PERF_MAX_QUALITY
        } else if ratio >= 0.55 {
            ngx::PERF_BALANCED
        } else {
            ngx::PERF_MAX_PERF
        };
        let needs_feature = self.feature.is_none();
        let rr = self.rr;
        let device = self.device;
        let mut created = std::ptr::null_mut();
        if needs_feature {
            self.set_ui(ngx::name::CREATION_NODE_MASK, 1);
            self.set_ui(ngx::name::VISIBILITY_NODE_MASK, 1);
            self.set_ui(ngx::name::WIDTH, f.internal.x);
            self.set_ui(ngx::name::HEIGHT, f.internal.y);
            self.set_ui(ngx::name::OUT_WIDTH, f.output.x);
            self.set_ui(ngx::name::OUT_HEIGHT, f.output.y);
            self.set_i(ngx::name::PERF_QUALITY_VALUE, quality);
            self.set_i(
                ngx::name::FEATURE_CREATE_FLAGS,
                ngx::FLAG_MV_LOW_RES | ngx::FLAG_DEPTH_INVERTED,
            );
            self.set_i(ngx::name::ENABLE_OUTPUT_SUBRECTS, 0);
            if rr {
                self.set_i(ngx::name::DENOISE_MODE, ngx::DENOISE_MODE_DL_UNIFIED);
                // Roughness packed in the normals' w.
                self.set_ui(ngx::name::ROUGHNESS_MODE, 1);
                self.set_ui(ngx::name::USE_HW_DEPTH, 1);
            }
        }
        // Evaluation parameters (NGX_VULKAN_EVALUATE_DLSS_EXT).
        let ptr = |r: &mut ngx::ResourceVk| (r as *mut ngx::ResourceVk).cast::<c_void>();
        let [color, depth, motion, mask] = [0, 1, 2, 3];
        let out_i = res.len() - 1;
        self.set_ptr(ngx::name::COLOR, ptr(&mut res[color]));
        self.set_ptr(ngx::name::OUTPUT, ptr(&mut res[out_i]));
        self.set_ptr(ngx::name::DEPTH, ptr(&mut res[depth]));
        self.set_ptr(ngx::name::MOTION_VECTORS, ptr(&mut res[motion]));
        self.set_ptr(ngx::name::BIAS_CURRENT_COLOR_MASK, ptr(&mut res[mask]));
        self.set_f(ngx::name::JITTER_OFFSET_X, self.jitter_sign * f.jitter.x);
        self.set_f(ngx::name::JITTER_OFFSET_Y, self.jitter_sign * f.jitter.y);
        self.set_f(ngx::name::SHARPNESS, 0.0);
        self.set_i(ngx::name::RESET, i32::from(f.reset || needs_feature));
        // The engine's motion is in uv; DLSS wants render pixels.
        self.set_f(ngx::name::MV_SCALE_X, f.internal.x as f32);
        self.set_f(ngx::name::MV_SCALE_Y, f.internal.y as f32);
        self.set_ui(ngx::name::RENDER_SUBRECT_WIDTH, f.internal.x);
        self.set_ui(ngx::name::RENDER_SUBRECT_HEIGHT, f.internal.y);
        self.set_f(ngx::name::PRE_EXPOSURE, 1.0);
        self.set_f(ngx::name::EXPOSURE_SCALE, 1.0);
        self.set_f(ngx::name::FRAME_TIME_DELTA_MS, f.delta_time * 1000.0);
        // Row-major float[16] for row vectors (`v * M`; the RR guide,
        // 3.4.9): the transpose of glam's column-vector matrix, row-major,
        // is glam's own column-major array. RR reads them only with a
        // specular hit distance, which the engine does not pass, so
        // either layout produces the same output bytes.
        let mut world_to_view = f.world_to_view.to_cols_array();
        let mut view_to_clip = f.view_to_clip.to_cols_array();
        if rr {
            self.set_ptr(ngx::name::DIFFUSE_ALBEDO, ptr(&mut res[4]));
            self.set_ptr(ngx::name::SPECULAR_ALBEDO, ptr(&mut res[5]));
            self.set_ptr(ngx::name::GBUFFER_NORMALS, ptr(&mut res[6]));
            self.set_ptr(ngx::name::GBUFFER_ROUGHNESS, ptr(&mut res[6]));
            self.set_ptr(
                ngx::name::WORLD_TO_VIEW_MATRIX,
                world_to_view.as_mut_ptr().cast(),
            );
            self.set_ptr(
                ngx::name::VIEW_TO_CLIP_MATRIX,
                view_to_clip.as_mut_ptr().cast(),
            );
        }
        let params = self.params;
        let handle = self.feature.as_ref().map(|ft| ft.handle);
        let feature_id = if rr {
            ngx::FEATURE_RAY_RECONSTRUCTION
        } else {
            ngx::FEATURE_SUPER_SAMPLING
        };
        // SAFETY: NGX records into a Vulkan command buffer of its own,
        // submitted after the frame's encoder that transitioned the
        // resources above; they live until submission; the parameter
        // block and `res` outlive the calls.
        let ok = cx.record_raw("dlss", |raw| unsafe {
            raw.as_hal_mut::<Vulkan, _, _>(|enc| {
                let Some(enc) = enc else {
                    return false;
                };
                let cmd = enc.raw_handle();
                let handle = match handle {
                    Some(h) => h,
                    None => {
                        let r = ngx::NVSDK_NGX_VULKAN_CreateFeature1(
                            device,
                            cmd,
                            feature_id,
                            params,
                            &mut created,
                        );
                        if !ngx::succeeded(r) {
                            log::error!("DLSS: creating the feature failed ({r:#x})");
                            return false;
                        }
                        created
                    }
                };
                let r =
                    ngx::NVSDK_NGX_VULKAN_EvaluateFeature_C(cmd, handle, params, std::ptr::null());
                if !ngx::succeeded(r) {
                    log::error!("DLSS: evaluation failed ({r:#x})");
                    return false;
                }
                true
            })
        });
        if needs_feature && !created.is_null() {
            self.feature = Some(Feature {
                handle: created,
                internal: f.internal,
                output: f.output,
            });
        }
        if !ok {
            log::warn!("DLSS: this frame's output is undefined");
        }
    }
}
