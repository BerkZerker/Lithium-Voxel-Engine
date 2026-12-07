//! The foliage sway's GPU buffers: the field the field pass writes and the
//! primary pass reads, the per-frame inputs, and the state of the rewrite
//! pass (`sway_rewrite.wgsl`).

use lithium_core::World;
use lithium_core::sway::{SWAY_LEVELS, SwayParams};

use super::ChunkSwayMasks;
use crate::RenderError;
use crate::gpu_world::slots::Slots;

/// See the module docs. Bindings 14-16 of the world group are `field`,
/// `field_prev` and `uniform` (`world.wgsl`); the rest belong to
/// the sway passes' own groups (`passes::sway`).
#[derive(Debug, Clone)]
pub struct SwayBuffers {
    /// Receive masks per chunk pool slot ([`ChunkSwayMasks`]).
    pub masks: wgpu::Buffer,
    /// Rest copies of sway voxels, 68 words each (a 4-bit palette index
    /// per voxel, then 16 palette bytes).
    pub rest: wgpu::Buffer,
    /// Rest copy index per brick slot (`SWAY_NONE` without one).
    pub rest_index: wgpu::Buffer,
    /// Owner per brick slot: chunk slot `<< 9 |` index (`SWAY_NONE`).
    pub owner: wgpu::Buffer,
    /// Per receiving brick: where the rewrite linked it into its chunk
    /// (chunk slot `<< 9 |` index, `SWAY_NONE`: not linked).
    pub link: wgpu::Buffer,
    /// Absolute chunk coordinate and level per chunk slot (`[i32; 4]`,
    /// level -1: none).
    pub chunk: wgpu::Buffer,
    /// Per brick slot: the signature it was last written with (16 bytes).
    pub sig: wgpu::Buffer,
    /// Per brick slot: the leaf flutter it was last written with (a rewrite
    /// follows a change of either).
    pub flutter_sig: wgpu::Buffer,
    /// Per brick slot: the sway classes each of the nine bricks it draws
    /// from holds (3 bits each: blade, tree, leaves), found when its
    /// signature is computed whole and corrected by the rewrite, so a later
    /// check ignores what the bricks around it cannot show
    /// (`sway_rewrite.wgsl` `sway_classes`).
    pub classes: wgpu::Buffer,
    /// Per brick slot: the place its signature was last computed at while
    /// it swayed (`brick_key` in `sway_rewrite.wgsl`, `SWAY_NONE`), so the
    /// check recomputes it only where it may have changed.
    pub key: wgpu::Buffer,
    /// Per brick slot, a byte (four to a word): 1 where its stored state
    /// (`key`, `sig`, `flutter_sig`) may differ from a brick at rest's, set
    /// by the check that stores one and by a signature reset
    /// (`sway_sig_dirty`), so the check passes over the other slots that do
    /// not sway (`sway_live` in `sway_rewrite.wgsl`).
    pub live: wgpu::Buffer,
    /// The rest copies to pack: a header `(count, 0)`, then `(brick slot,
    /// rest index)` pairs (`pack` in `sway_rewrite.wgsl`).
    pub pack: wgpu::Buffer,
    /// The brick slots queued for a rewrite this frame, bit 31
    /// (`DIRTY_FULL`) set on one to redo whole rather than by changed row.
    pub dirty: wgpu::Buffer,
    /// The rewrite's indirect dispatch arguments.
    pub args: wgpu::Buffer,
    /// Bound in place of `args` while the rewrite reads them (a buffer
    /// cannot be both).
    pub dummy_args: wgpu::Buffer,
    /// The field per brick column of levels 0 and 1 (`SwayColumn`: ground,
    /// packed amplitudes).
    pub field: wgpu::Buffer,
    /// Last frame's field: what the hold and the rewrite compare with,
    /// and the motion vectors' source.
    pub field_prev: wgpu::Buffer,
    /// The field pass's corner grounds.
    pub ground: wgpu::Buffer,
    /// Per brick column: its leaf flutter and last frame's, whether it has
    /// no last frame's field and which classes' displacements changed
    /// (`column_state` in `sway_field.wgsl`), read by the check and the
    /// rewrite.
    pub column_state: wgpu::Buffer,
    /// This frame's [`SwayParams`] (`u_sway`).
    pub uniform: wgpu::Buffer,
    params: SwayParams,
}

/// Bytes of [`SwayBuffers::live`] for `slots` brick slots (whole words).
fn live_bytes(slots: u64) -> u64 {
    slots.div_ceil(4) * 4
}

/// A buffer of `size` bytes whose every byte is `fill`.
fn filled(
    device: &wgpu::Device,
    name: &'static str,
    size: u64,
    usage: wgpu::BufferUsages,
    fill: u8,
) -> wgpu::Buffer {
    let b = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(name),
        size,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: true,
    });
    match b.slice(..).get_mapped_range_mut() {
        Ok(mut view) => view.slice(..).fill(fill),
        Err(e) => log::error!("{name} init: {e}"),
    }
    b.unmap();
    b
}

impl SwayBuffers {
    /// The buffers for `world`'s chunk pool and windows and the mirror's
    /// brick `slots` (the pool's, the receiving bricks past them, the rest
    /// copies); buffers above `max_binding` bytes are refused.
    pub(in crate::gpu_world) fn new(
        device: &wgpu::Device,
        world: &World,
        slots: Slots,
        max_binding: u64,
    ) -> Result<Self, RenderError> {
        let (rest_capacity, receivers) = (slots.rest, slots.receivers);
        // Per brick slot: the pool's, then the receiving bricks'.
        let bricks = slots.total().max(1) as u64;
        let chunks = world.chunks.capacity().max(1) as u64;
        let corners = Self::counts(world, 1);
        let columns = Self::counts(world, 0);
        let corners = (corners[0] + corners[1]).max(1) as u64;
        let columns = (columns[0] + columns[1]).max(1) as u64;
        use wgpu::BufferUsages as U;
        let storage = U::STORAGE | U::COPY_SRC;
        let check = |name: &'static str, size: u64| {
            if size > max_binding {
                Err(RenderError::BufferTooLarge {
                    name,
                    size,
                    limit: max_binding,
                })
            } else {
                Ok(size)
            }
        };
        let zero = |name: &'static str, size: u64, usage: U| -> Result<wgpu::Buffer, RenderError> {
            Ok(filled(device, name, check(name, size)?, usage, 0))
        };
        let none = |name: &'static str, size: u64, usage: U| -> Result<wgpu::Buffer, RenderError> {
            Ok(filled(device, name, check(name, size)?, usage, 0xFF))
        };
        Ok(Self {
            masks: zero(
                "sway masks",
                chunks * size_of::<ChunkSwayMasks>() as u64,
                storage,
            )?,
            rest: zero(
                "sway rest",
                rest_capacity.max(1) as u64 * (super::rest::REST_WORDS * 4) as u64,
                storage,
            )?,
            rest_index: none("sway rest index", bricks * 4, storage)?,
            pack: zero("sway pack", (rest_capacity.max(1) as u64 + 1) * 8, storage)?,
            owner: none("sway owner", bricks * 4, storage)?,
            link: none("sway link", receivers.max(1) as u64 * 4, storage)?,
            chunk: none("sway chunk", chunks * 16, storage)?,
            sig: zero("sway sig", bricks * 16, storage)?,
            flutter_sig: zero("sway flutter sig", bricks * 4, storage)?,
            classes: zero("sway classes", bricks * 4, storage)?,
            key: none("sway key", bricks * 4, storage)?,
            live: filled(
                device,
                "sway live",
                check("sway live", live_bytes(bricks))?,
                storage,
                1,
            ),
            dirty: zero("sway dirty", bricks * 4, storage)?,
            args: zero("sway args", 12, storage | U::INDIRECT)?,
            dummy_args: zero("sway args (unused)", 12, storage)?,
            field: zero("sway field", columns * 8, storage | U::COPY_SRC)?,
            field_prev: zero("sway field prev", columns * 8, storage)?,
            ground: zero("sway ground", corners * 4, storage)?,
            column_state: zero("sway column state", columns * 4, storage | U::COPY_SRC)?,
            uniform: zero("sway", size_of::<SwayParams>() as u64, U::UNIFORM)?,
            params: SwayParams::OFF,
        })
    }

    /// This frame's sway inputs (written when they change), with last
    /// frame's flutter beside them for the motion vectors.
    pub fn set_params(&mut self, queue: &wgpu::Queue, params: &SwayParams) {
        let params = SwayParams {
            flutter_phase_prev: self.params.flutter_phase,
            flutter_amp_prev: self.params.flutter_amp,
            ..*params
        };
        if params != self.params {
            self.params = params;
            queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&params));
        }
    }

    /// The inputs [`SwayBuffers::set_params`] last wrote.
    pub fn params(&self) -> &SwayParams {
        &self.params
    }

    /// Brick columns (`extra` 0) or brick corners (`extra` 1) of levels 0
    /// and 1: `(dims.x * 8 + extra) * (dims.z * 8 + extra)` each, 0 for a
    /// level the world lacks (`sway_column_index` in `world.wgsl`,
    /// `sway_corner_index` in `sway_field.wgsl`).
    pub fn counts(world: &World, extra: u32) -> [u32; 2] {
        std::array::from_fn(|li| {
            world
                .levels
                .get(li)
                .filter(|_| li < SWAY_LEVELS)
                .map_or(0, |l| (l.dims.x * 8 + extra) * (l.dims.z * 8 + extra))
        })
    }

    /// Total bytes.
    pub fn bytes(&self) -> u64 {
        [
            &self.masks,
            &self.rest,
            &self.rest_index,
            &self.pack,
            &self.owner,
            &self.link,
            &self.chunk,
            &self.sig,
            &self.flutter_sig,
            &self.classes,
            &self.key,
            &self.live,
            &self.dirty,
            &self.args,
            &self.field,
            &self.field_prev,
            &self.ground,
            &self.column_state,
            &self.uniform,
        ]
        .iter()
        .map(|b| b.size())
        .sum()
    }
}
