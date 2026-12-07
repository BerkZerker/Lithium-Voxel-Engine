//! A wgpu instance and device NGX can run on (feature `dlss`): the
//! Vulkan instance and device extensions NGX asks for
//! (`NVSDK_NGX_VULKAN_RequiredExtensions`) are added through wgpu-hal's
//! creation callbacks, the extensions the driver lacks left out.
//! `crate::context::GpuContext` uses these on Vulkan; elsewhere, or when
//! anything fails, it creates the instance and device as without DLSS.
//! `LITHIUM_DLSS=0` skips them (the device is then exactly wgpu's own).

use std::ffi::{CStr, CString, c_char, c_uint};
use std::sync::OnceLock;

use wgpu::hal::api::Vulkan;

use super::ngx;

/// The extensions NGX needs: (instance, device), leaked once.
type Extensions = (Vec<&'static CStr>, Vec<&'static CStr>);

/// NGX's required extensions (`None` when the query fails).
fn required_extensions() -> Option<&'static Extensions> {
    static EXTENSIONS: OnceLock<Option<Extensions>> = OnceLock::new();
    EXTENSIONS
        .get_or_init(|| {
            let (mut ni, mut nd): (c_uint, c_uint) = (0, 0);
            let (mut pi, mut pd): (*const *const c_char, *const *const c_char) =
                (std::ptr::null(), std::ptr::null());
            // SAFETY: NGX fills the counts and pointers to arrays of
            // NUL-terminated names it owns; they are copied at once.
            let r = unsafe {
                ngx::NVSDK_NGX_VULKAN_RequiredExtensions(&mut ni, &mut pi, &mut nd, &mut pd)
            };
            if !ngx::succeeded(r) {
                log::warn!("DLSS: NGX could not list its Vulkan extensions ({r:#x})");
                return None;
            }
            let copy = |n: c_uint, p: *const *const c_char| -> Vec<&'static CStr> {
                (0..n as usize)
                    .filter_map(|i| {
                        // SAFETY: `p` holds `n` valid C strings (above).
                        let s = unsafe { *p.add(i) };
                        if s.is_null() {
                            return None;
                        }
                        // SAFETY: a NUL-terminated name.
                        let owned: CString = unsafe { CStr::from_ptr(s) }.into();
                        Some(&*Box::leak(owned.into_boxed_c_str()))
                    })
                    .collect()
            };
            Some((copy(ni, pi), copy(nd, pd)))
        })
        .as_ref()
}

/// Whether the DLSS paths are wanted (`LITHIUM_DLSS=0` turns them off).
fn enabled() -> bool {
    std::env::var_os("LITHIUM_DLSS").is_none_or(|v| v != "0")
}

/// A Vulkan-only instance with NGX's instance extensions, or `None` to
/// create the instance as usual.
pub fn create_instance(desc: &wgpu::InstanceDescriptor) -> Option<wgpu::Instance> {
    if !enabled() || !desc.backends.contains(wgpu::Backends::VULKAN) {
        return None;
    }
    let (instance_exts, _) = required_extensions()?;
    let hal_desc = wgpu::hal::InstanceDescriptor {
        name: "lithium",
        flags: desc.flags,
        memory_budget_thresholds: desc.memory_budget_thresholds,
        backend_options: desc.backend_options.clone(),
        telemetry: None,
        display: None,
    };
    let wanted = instance_exts.clone();
    let callback = Box::new(move |args: wgpu::hal::vulkan::CreateInstanceCallbackArgs| {
        // SAFETY: a plain query of the loader.
        let available =
            unsafe { args.entry.enumerate_instance_extension_properties(None) }.unwrap_or_default();
        for e in wanted {
            let offered = available
                .iter()
                .any(|p| p.extension_name_as_c_str().is_ok_and(|n| n == e));
            if offered && !args.extensions.contains(&e) {
                args.extensions.push(e);
            }
        }
    });
    // SAFETY: the callback only adds extensions the loader offers.
    match unsafe { wgpu::hal::vulkan::Instance::init_with_callback(&hal_desc, Some(callback)) } {
        Ok(hal) => {
            log::info!("DLSS: Vulkan instance with NGX's extensions");
            // SAFETY: a freshly created hal instance handed over whole.
            Some(unsafe { wgpu::Instance::from_hal::<Vulkan>(hal) })
        }
        Err(e) => {
            log::warn!("DLSS: Vulkan instance with NGX's extensions failed ({e}); without DLSS");
            None
        }
    }
}

/// A device with NGX's device extensions on an NVIDIA Vulkan adapter, or
/// `None` to request the device as usual.
pub fn request_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Option<Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError>> {
    let info = adapter.get_info();
    if !enabled() || info.backend != wgpu::Backend::Vulkan || info.vendor != super::NVIDIA_VENDOR {
        return None;
    }
    let (_, device_exts) = required_extensions()?;
    // SAFETY: the guard is dropped before the device is created.
    let open = unsafe {
        let hal = adapter.as_hal::<Vulkan>()?;
        let exts: Vec<&'static CStr> = device_exts
            .iter()
            .copied()
            .filter(|e| hal.physical_device_capabilities().supports_extension(e))
            .collect();
        let callback = Box::new(move |args: wgpu::hal::vulkan::CreateDeviceCallbackArgs| {
            for e in exts {
                if !args.extensions.contains(&e) {
                    args.extensions.push(e);
                }
            }
        });
        hal.open_with_callback(
            desc.required_features,
            &desc.required_limits,
            &desc.memory_hints,
            Some(callback),
        )
    };
    match open {
        Ok(open) => {
            log::info!("DLSS: Vulkan device with NGX's extensions");
            // SAFETY: `open` was created from this adapter with the
            // features `desc` asks for.
            Some(unsafe { adapter.create_device_from_hal(open, desc) })
        }
        Err(e) => {
            log::warn!("DLSS: device with NGX's extensions failed ({e}); without DLSS");
            None
        }
    }
}
