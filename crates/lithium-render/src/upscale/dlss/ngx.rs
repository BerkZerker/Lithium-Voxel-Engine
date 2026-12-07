//! The part of NVIDIA's NGX C API (DLSS SDK `include/nvsdk_ngx*.h`) the
//! DLSS backend calls, declared by hand from the SDK headers (no bindgen,
//! no C compiler, no Vulkan headers needed to build), linked from the
//! SDK's static library (`build.rs`). The headers' inline helpers
//! (`NGX_VULKAN_CREATE_DLSS_EXT1`, `NGX_VULKAN_EVALUATE_DLSS_EXT`, the
//! DLSS-D ones) are reimplemented in `super` with the parameter names
//! below.

#![allow(non_camel_case_types)] // reason: the C API's names, for grep

use std::ffi::{c_char, c_int, c_uint, c_void};

use ash::vk;

/// `NVSDK_NGX_Result`.
pub(crate) type NgxResult = c_uint;

/// `NVSDK_NGX_SUCCEED`.
pub(crate) fn succeeded(r: NgxResult) -> bool {
    (r & 0xFFF0_0000) != 0xBAD0_0000
}

/// `NVSDK_NGX_Version_API` (SDK 310.x: 1.5.0).
pub(crate) const NGX_VERSION_API: c_uint = 0x0000_0015;
/// `NVSDK_NGX_Feature_SuperSampling`.
pub(crate) const FEATURE_SUPER_SAMPLING: c_uint = 1;
/// `NVSDK_NGX_Feature_RayReconstruction`.
pub(crate) const FEATURE_RAY_RECONSTRUCTION: c_uint = 13;
/// `NVSDK_NGX_ENGINE_TYPE_CUSTOM`.
pub(crate) const ENGINE_TYPE_CUSTOM: c_uint = 0;
/// `NVSDK_NGX_PerfQuality_Value_*`.
pub(crate) const PERF_MAX_PERF: c_int = 0;
pub(crate) const PERF_BALANCED: c_int = 1;
pub(crate) const PERF_MAX_QUALITY: c_int = 2;
pub(crate) const PERF_DLAA: c_int = 5;
/// `NVSDK_NGX_DLSS_Feature_Flags_*`.
pub(crate) const FLAG_MV_LOW_RES: c_int = 1 << 1;
pub(crate) const FLAG_DEPTH_INVERTED: c_int = 1 << 3;
/// `NVSDK_NGX_DLSS_Denoise_Mode_DLUnified`.
pub(crate) const DENOISE_MODE_DL_UNIFIED: c_int = 1;
/// `NVSDK_NGX_Resource_VK_Type`.
pub(crate) const RESOURCE_VK_TYPE_IMAGEVIEW: c_uint = 0;

/// `wchar_t`.
#[cfg(windows)]
pub(crate) type WChar = u16;
/// `wchar_t`.
#[cfg(not(windows))]
pub(crate) type WChar = u32;

/// Opaque `NVSDK_NGX_Parameter`.
#[repr(C)]
pub(crate) struct NgxParameter {
    _private: [u8; 0],
}

/// Opaque `NVSDK_NGX_Handle`.
#[repr(C)]
pub(crate) struct NgxHandle {
    _private: [u8; 0],
}

/// `NVSDK_NGX_ImageViewInfo_VK`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ImageViewInfoVk {
    pub(crate) image_view: vk::ImageView,
    pub(crate) image: vk::Image,
    pub(crate) subresource_range: vk::ImageSubresourceRange,
    pub(crate) format: vk::Format,
    pub(crate) width: c_uint,
    pub(crate) height: c_uint,
}

/// `NVSDK_NGX_BufferInfo_VK`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct BufferInfoVk {
    pub(crate) buffer: vk::Buffer,
    pub(crate) size_in_bytes: c_uint,
}

/// The union of `NVSDK_NGX_Resource_VK`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union ResourceInfoVk {
    pub(crate) image_view: ImageViewInfoVk,
    pub(crate) buffer: BufferInfoVk,
}

/// `NVSDK_NGX_Resource_VK`.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct ResourceVk {
    pub(crate) resource: ResourceInfoVk,
    pub(crate) ty: c_uint,
    pub(crate) read_write: bool,
}

/// `NVSDK_NGX_PathListInfo`.
#[repr(C)]
pub(crate) struct PathListInfo {
    pub(crate) path: *const *const WChar,
    pub(crate) length: c_uint,
}

/// `NVSDK_NGX_LoggingInfo`.
#[repr(C)]
pub(crate) struct LoggingInfo {
    pub(crate) logging_callback: Option<unsafe extern "C" fn(*const c_char, c_uint, c_uint)>,
    pub(crate) minimum_logging_level: c_uint,
    pub(crate) disable_other_logging_sinks: bool,
}

/// `NVSDK_NGX_FeatureCommonInfo`.
#[repr(C)]
pub(crate) struct FeatureCommonInfo {
    pub(crate) path_list_info: PathListInfo,
    pub(crate) internal_data: *mut c_void,
    pub(crate) logging_info: LoggingInfo,
}

unsafe extern "C" {
    pub(crate) fn NVSDK_NGX_VULKAN_RequiredExtensions(
        out_instance_ext_count: *mut c_uint,
        out_instance_exts: *mut *const *const c_char,
        out_device_ext_count: *mut c_uint,
        out_device_exts: *mut *const *const c_char,
    ) -> NgxResult;
    #[allow(clippy::too_many_arguments)] // reason: the C signature
    pub(crate) fn NVSDK_NGX_VULKAN_Init_with_ProjectID(
        project_id: *const c_char,
        engine_type: c_uint,
        engine_version: *const c_char,
        application_data_path: *const WChar,
        instance: vk::Instance,
        physical_device: vk::PhysicalDevice,
        device: vk::Device,
        gipa: vk::PFN_vkGetInstanceProcAddr,
        gdpa: vk::PFN_vkGetDeviceProcAddr,
        feature_info: *const FeatureCommonInfo,
        sdk_version: c_uint,
    ) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_Shutdown1(device: vk::Device) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_GetCapabilityParameters(
        out: *mut *mut NgxParameter,
    ) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_AllocateParameters(out: *mut *mut NgxParameter) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_DestroyParameters(params: *mut NgxParameter) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_CreateFeature1(
        device: vk::Device,
        cmd: vk::CommandBuffer,
        feature: c_uint,
        params: *mut NgxParameter,
        out_handle: *mut *mut NgxHandle,
    ) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_EvaluateFeature_C(
        cmd: vk::CommandBuffer,
        handle: *const NgxHandle,
        params: *const NgxParameter,
        callback: *const c_void,
    ) -> NgxResult;
    pub(crate) fn NVSDK_NGX_VULKAN_ReleaseFeature(handle: *mut NgxHandle) -> NgxResult;
    pub(crate) fn NVSDK_NGX_Parameter_SetUI(p: *mut NgxParameter, name: *const c_char, v: c_uint);
    pub(crate) fn NVSDK_NGX_Parameter_SetI(p: *mut NgxParameter, name: *const c_char, v: c_int);
    pub(crate) fn NVSDK_NGX_Parameter_SetF(p: *mut NgxParameter, name: *const c_char, v: f32);
    pub(crate) fn NVSDK_NGX_Parameter_SetVoidPointer(
        p: *mut NgxParameter,
        name: *const c_char,
        v: *mut c_void,
    );
    pub(crate) fn NVSDK_NGX_Parameter_GetI(
        p: *mut NgxParameter,
        name: *const c_char,
        out: *mut c_int,
    ) -> NgxResult;
}

/// Parameter names (`NVSDK_NGX_Parameter_*`, NUL-terminated).
pub(crate) mod name {
    pub(crate) const SUPER_SAMPLING_AVAILABLE: &[u8] = b"SuperSampling.Available\0";
    pub(crate) const SUPER_SAMPLING_NEEDS_UPDATED_DRIVER: &[u8] =
        b"SuperSampling.NeedsUpdatedDriver\0";
    pub(crate) const SUPER_SAMPLING_DENOISING_AVAILABLE: &[u8] =
        b"SuperSamplingDenoising.Available\0";
    pub(crate) const CREATION_NODE_MASK: &[u8] = b"CreationNodeMask\0";
    pub(crate) const VISIBILITY_NODE_MASK: &[u8] = b"VisibilityNodeMask\0";
    pub(crate) const WIDTH: &[u8] = b"Width\0";
    pub(crate) const HEIGHT: &[u8] = b"Height\0";
    pub(crate) const OUT_WIDTH: &[u8] = b"OutWidth\0";
    pub(crate) const OUT_HEIGHT: &[u8] = b"OutHeight\0";
    pub(crate) const PERF_QUALITY_VALUE: &[u8] = b"PerfQualityValue\0";
    pub(crate) const FEATURE_CREATE_FLAGS: &[u8] = b"DLSS.Feature.Create.Flags\0";
    pub(crate) const ENABLE_OUTPUT_SUBRECTS: &[u8] = b"DLSS.Enable.Output.Subrects\0";
    pub(crate) const DENOISE_MODE: &[u8] = b"DLSS.Denoise.Mode\0";
    pub(crate) const ROUGHNESS_MODE: &[u8] = b"DLSS.Roughness.Mode\0";
    pub(crate) const USE_HW_DEPTH: &[u8] = b"DLSS.Use.HW.Depth\0";
    pub(crate) const COLOR: &[u8] = b"Color\0";
    pub(crate) const OUTPUT: &[u8] = b"Output\0";
    pub(crate) const DEPTH: &[u8] = b"Depth\0";
    pub(crate) const MOTION_VECTORS: &[u8] = b"MotionVectors\0";
    pub(crate) const JITTER_OFFSET_X: &[u8] = b"Jitter.Offset.X\0";
    pub(crate) const JITTER_OFFSET_Y: &[u8] = b"Jitter.Offset.Y\0";
    pub(crate) const SHARPNESS: &[u8] = b"Sharpness\0";
    pub(crate) const RESET: &[u8] = b"Reset\0";
    pub(crate) const MV_SCALE_X: &[u8] = b"MV.Scale.X\0";
    pub(crate) const MV_SCALE_Y: &[u8] = b"MV.Scale.Y\0";
    pub(crate) const BIAS_CURRENT_COLOR_MASK: &[u8] = b"DLSS.Input.Bias.Current.Color.Mask\0";
    pub(crate) const RENDER_SUBRECT_WIDTH: &[u8] = b"DLSS.Render.Subrect.Dimensions.Width\0";
    pub(crate) const RENDER_SUBRECT_HEIGHT: &[u8] = b"DLSS.Render.Subrect.Dimensions.Height\0";
    pub(crate) const PRE_EXPOSURE: &[u8] = b"DLSS.Pre.Exposure\0";
    pub(crate) const EXPOSURE_SCALE: &[u8] = b"DLSS.Exposure.Scale\0";
    pub(crate) const FRAME_TIME_DELTA_MS: &[u8] = b"FrameTimeDeltaInMsec\0";
    pub(crate) const DIFFUSE_ALBEDO: &[u8] = b"DLSS.Input.DiffuseAlbedo\0";
    pub(crate) const SPECULAR_ALBEDO: &[u8] = b"DLSS.Input.SpecularAlbedo\0";
    pub(crate) const GBUFFER_NORMALS: &[u8] = b"GBuffer.Normals\0";
    pub(crate) const GBUFFER_ROUGHNESS: &[u8] = b"GBuffer.Roughness\0";
    pub(crate) const WORLD_TO_VIEW_MATRIX: &[u8] = b"WorldToViewMatrix\0";
    pub(crate) const VIEW_TO_CLIP_MATRIX: &[u8] = b"ViewToClipMatrix\0";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_layouts_match_the_headers() {
        // NVSDK_NGX_ImageViewInfo_VK: two handles, the range (5 x u32),
        // the format and two u32: 48 bytes with 8-byte alignment.
        assert_eq!(size_of::<ImageViewInfoVk>(), 48);
        // NVSDK_NGX_Resource_VK: the union, the type, a C bool.
        assert_eq!(size_of::<ResourceVk>(), 56);
        assert!(succeeded(0x1));
        assert!(!succeeded(0xBAD0_0001));
    }
}
