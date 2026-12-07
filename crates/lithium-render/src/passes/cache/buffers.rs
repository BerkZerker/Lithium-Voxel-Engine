//! The light pages' GPU buffers (split from `passes/cache.rs`): the word
//! buffer, the data buffer (the pages' headers and blocks), the
//! parameters and the dispatch arguments.

use super::{CacheParams, word_layout};
use crate::passes::light_pages::LightLayout;

/// The GPU buffers: the word buffer, the data and the parameters
/// (bindings 48, 49 and 53), then the indirect arguments.
pub(super) struct CacheBuffers {
    pub(super) words: wgpu::Buffer,
    pub(super) entries: wgpu::Buffer,
    pub(super) params: wgpu::Buffer,
    pub(super) args: wgpu::Buffer,
}

impl CacheBuffers {
    /// The buffers, with the light pages' regions after the queue's when
    /// `light` is given (a placeholder data buffer before).
    pub(super) fn new(device: &wgpu::Device, light: Option<&LightLayout>) -> Self {
        use wgpu::BufferUsages as U;
        let buffer = |label, size: u64, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let storage = U::STORAGE | U::COPY_DST | U::COPY_SRC;
        let words = light.map_or(word_layout().end, |l| l.words_end) as u64 * 4;
        let data = light.map_or(16, |l| l.data_end * 4);
        Self {
            words: buffer("cache words", words, storage),
            entries: buffer("cache data", data, storage),
            params: buffer(
                "cache params",
                size_of::<CacheParams>() as u64,
                U::UNIFORM | U::COPY_DST,
            ),
            args: buffer(
                "cache dispatch args",
                crate::passes::light_pages::ARGS_BYTES,
                U::STORAGE | U::INDIRECT | U::COPY_DST,
            ),
        }
    }

    pub(super) fn bind_entries(&self) -> [wgpu::BindGroupEntry<'_>; 3] {
        fn e(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }
        }
        [
            e(48, &self.words),
            e(49, &self.entries),
            e(53, &self.params),
        ]
    }
}
