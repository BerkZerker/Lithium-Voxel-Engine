//! Offscreen render target and PNG readback (ARCHITECTURE §7.2).

use std::path::Path;

use glam::UVec2;

use crate::RenderError;

/// Format of offscreen targets (the composite pass encodes sRGB itself).
pub const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// A texture the composite pass can render into without a window.
#[derive(Debug)]
pub struct OffscreenTarget {
    /// The colour texture.
    pub texture: wgpu::Texture,
    /// Its view.
    pub view: wgpu::TextureView,
    /// Size in pixels.
    pub size: UVec2,
}

impl OffscreenTarget {
    /// A `size` target in [`OFFSCREEN_FORMAT`].
    pub fn new(device: &wgpu::Device, size: UVec2) -> Self {
        let size = size.max(UVec2::ONE);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d {
                width: size.x,
                height: size.y,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: OFFSCREEN_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            texture,
            view,
            size,
        }
    }

    /// Copy the texture to the CPU (blocking) as tightly packed RGBA8 rows.
    pub fn read_rgba(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<Vec<u8>, RenderError> {
        read_texture_rgba8(device, queue, &self.texture)
    }

    /// Read the texture back and write it as a PNG at `path` (parent
    /// directories are created).
    pub fn save_png(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &Path,
    ) -> Result<(), RenderError> {
        let rgba = self.read_rgba(device, queue)?;
        write_png(path, self.size, &rgba)
    }
}

/// Copy an 8-bit RGBA or BGRA (sRGB or not) texture with `COPY_SRC` usage
/// to the CPU, blocking, as tightly packed RGBA8 rows (BGRA is swizzled).
/// Used for offscreen targets and swapchain screenshots.
pub fn read_texture_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<Vec<u8>, RenderError> {
    use wgpu::TextureFormat as F;
    let bgra = match texture.format() {
        F::Rgba8Unorm | F::Rgba8UnormSrgb => false,
        F::Bgra8Unorm | F::Bgra8UnormSrgb => true,
        other => {
            return Err(RenderError::Readback(format!(
                "unsupported format {other:?}"
            )));
        }
    };
    let mut out = read_texture_bytes(device, queue, texture, 4)?;
    if bgra {
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
    }
    Ok(out)
}

/// Copy an `r32uint` texture with `COPY_SRC` usage to the CPU (blocking),
/// row-major.
pub fn read_texture_u32(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<Vec<u32>, RenderError> {
    if texture.format() != wgpu::TextureFormat::R32Uint {
        return Err(RenderError::Readback(format!(
            "expected R32Uint, got {:?}",
            texture.format()
        )));
    }
    let bytes = read_texture_bytes(device, queue, texture, 4)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect())
}

/// Copy a single-mip 2D or 3D texture with `COPY_SRC` usage to the CPU,
/// blocking, as tightly packed rows (slice after slice) of its raw texel
/// bytes (any uncompressed format).
pub fn read_texture_raw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Result<Vec<u8>, RenderError> {
    let bpp = texture.format().block_copy_size(None).ok_or_else(|| {
        RenderError::Readback(format!("no texel size for {:?}", texture.format()))
    })?;
    read_texture_bytes(device, queue, texture, bpp)
}

/// Copy a single-mip 2D or 3D texture of `bytes_per_pixel` texels to the
/// CPU, blocking, as tightly packed rows (slice after slice).
fn read_texture_bytes(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    bytes_per_pixel: u32,
) -> Result<Vec<u8>, RenderError> {
    let (w, h) = (texture.width(), texture.height());
    let d = match texture.dimension() {
        wgpu::TextureDimension::D3 => texture.depth_or_array_layers(),
        _ => 1,
    };
    let row = w * bytes_per_pixel;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("texture readback"),
        size: padded as u64 * h as u64 * d as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("readback"),
    });
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(h),
            },
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: d,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.map_async(wgpu::MapMode::Read, .., move |r| {
        // The receiver outlives this callback (we block on it below).
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| RenderError::Readback(e.to_string()))?;
    rx.recv()
        .map_err(|e| RenderError::Readback(e.to_string()))?
        .map_err(|e| RenderError::Readback(e.to_string()))?;
    let mut out = Vec::with_capacity((row * h * d) as usize);
    {
        let view = buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| RenderError::Readback(e.to_string()))?;
        for y in 0..(h * d) as usize {
            let start = y * padded as usize;
            out.extend_from_slice(&view[start..start + row as usize]);
        }
    }
    buffer.unmap();
    Ok(out)
}

/// Write tightly packed RGBA8 pixels as a PNG.
pub fn write_png(path: &Path, size: UVec2, rgba: &[u8]) -> Result<(), RenderError> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| RenderError::Png(e.to_string()))?;
    }
    image::save_buffer(path, rgba, size.x, size.y, image::ExtendedColorType::Rgba8)
        .map_err(|e| RenderError::Png(e.to_string()))
}
