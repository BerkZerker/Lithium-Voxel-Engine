//! The fog's sky grid (`fog_emissive.wgsl`): with `[fog] sky_occlusion`
//! every froxel needs to know how much of the sky its air sees, and the world is
//! static, so the answer is traced once per metre of air and kept. A window of
//! [`GRID`] 1 m cells round the camera (toroidal; each cell tagged with its wrap,
//! so a moved window never reads another cell's value) holds the share of eight
//! rays from the cell that escape. A froxel whose cell is unknown traces its own
//! ray and bids for the cell; `fog_sky_update` traces each of [`BUCKETS`]
//! buckets' highest bid the frame after (a maximum, so the cells traced do not
//! depend on the order the GPU ran the froxels in). Changed bricks forget
//! the cells round them (below them as far as the probe reaches); a history reset
//! (a load) or more changes than [`MAX_CHANGES`] forget them all.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, UVec3};

/// Cells of the window per axis (1 m each). WGSL twins: `SKY_GRID_X`,
/// `SKY_GRID_Y`, `SKY_GRID_Z`.
pub const GRID: UVec3 = UVec3::new(128, 64, 128);
/// Cells of the window. WGSL twin: `SKY_CELLS`.
pub const CELLS: u32 = GRID.x * GRID.y * GRID.z;
/// Buckets of the bids (a cell's is its slot's low bits), so the most
/// cells traced a frame for a froxel's bid. WGSL twin: `SKY_BUCKETS`
/// (and `SKY_BUCKET_BITS`, its log2).
pub const BUCKETS: u32 = 16384;
/// Known cells re-traced a frame in turn, so a cell traced before its
/// bricks streamed in, or that an edit beyond the forgetting box changed,
/// is right within a few seconds (the window in 256 frames). WGSL twin:
/// `SKY_SWEEP`.
pub const SWEEP: u32 = 4096;
/// Most changed bricks a frame forgets cells round; more forget them
/// all. WGSL twin: `SKY_MAX_CHANGES`.
pub const MAX_CHANGES: usize = 256;
/// Cells a changed brick forgets (WGSL `SKY_FORGET_*`: 7 x 36 x 7).
const FORGET_PER_CHANGE: u32 = 7 * 36 * 7;

/// The grid's uniform. WGSL twin: `SkyGridParams` in
/// `fog_emissive.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SkyGridParams {
    /// The window's min cell (absolute metres); w: changed bricks listed.
    pub origin: [i32; 4],
    /// x: the first slot of this frame's sweep ([`SWEEP`] slots on).
    pub sweep: [u32; 4],
    /// Changed level 0 bricks (absolute brick coordinates, w unused).
    pub changes: [[i32; 4]; MAX_CHANGES],
}

const _: () = assert!(size_of::<SkyGridParams>() == 16 * (2 + MAX_CHANGES));
const _: () = assert!(CELLS == 1 << 20);
// A bid keeps the slot's bits above the bucket's in six bits.
const _: () = assert!(BUCKETS.is_power_of_two() && CELLS / BUCKETS <= 64);

/// See the module docs.
#[derive(Debug)]
pub(super) struct SkyGrid {
    /// Cells, then the buckets' bids.
    pub(super) cells: wgpu::Buffer,
    pub(super) params: wgpu::Buffer,
    /// Scratch for this frame's uniform.
    staged: Box<SkyGridParams>,
}

impl SkyGrid {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self {
            cells: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fog.sky_grid"),
                size: (CELLS as u64 + BUCKETS as u64) * 4,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            params: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fog.sky_grid params"),
                size: size_of::<SkyGridParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            staged: Box::new(Zeroable::zeroed()),
        }
    }

    /// This frame's window round `camera` (absolute metres) and the
    /// bricks that changed (`complete` false: too many to list;
    /// `reset`: the world was replaced).
    pub(super) fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        camera: DVec3,
        changed: &[(u8, IVec3)],
        complete: bool,
        reset: bool,
    ) {
        let cell = camera.floor().as_ivec3();
        let origin = cell - (GRID / 2).as_ivec3();
        let mut n = 0;
        let mut clear = !complete || reset;
        for &(level, b) in changed {
            if level != 0 {
                continue;
            }
            if n == MAX_CHANGES {
                clear = true;
                break;
            }
            self.staged.changes[n] = [b.x, b.y, b.z, 0];
            n += 1;
        }
        if clear {
            // Rare (a load, a huge edit): forget every cell, the bids too.
            n = 0;
            let size = (CELLS as usize + BUCKETS as usize) * 4;
            queue.write_buffer(&self.cells, 0, &vec![0u8; size]);
        }
        self.staged.origin = [origin.x, origin.y, origin.z, n as i32];
        self.staged.sweep[0] = (self.staged.sweep[0] + SWEEP) % CELLS;
        // Only the listed changes need uploading.
        let bytes = 16 * (2 + n);
        queue.write_buffer(&self.params, 0, &bytemuck::bytes_of(&*self.staged)[..bytes]);
    }

    /// Changed bricks listed this frame.
    pub(super) fn changes(&self) -> u32 {
        self.staged.origin[3] as u32
    }

    /// Threads of `fog_sky_invalidate` for this frame's changes.
    pub(super) fn invalidate_threads(&self) -> u32 {
        self.changes() * FORGET_PER_CHANGE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window is centred on the camera's metre.
    #[test]
    fn the_window_is_centred_on_the_camera() {
        let cell = DVec3::new(-0.5, 10.2, 300.9).floor().as_ivec3();
        assert_eq!(cell, IVec3::new(-1, 10, 300));
        let origin = cell - (GRID / 2).as_ivec3();
        assert_eq!(origin, IVec3::new(-65, -22, 236));
    }
}
