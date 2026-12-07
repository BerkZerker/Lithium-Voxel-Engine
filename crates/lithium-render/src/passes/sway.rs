//! The foliage sway's passes (`docs/systems/wind.md` §6):
//!
//! - the **field** (`sway_field.wgsl`): per brick column of
//!   levels 0 and 1, the ground and the sway amplitudes, held against last
//!   frame's field (`sway::hold_amplitudes`), last frame's copy kept for
//!   the hold and the primary pass's motion vectors (the corner grounds
//!   only when the mirror changed);
//! - the **rewrite** (`sway_rewrite.wgsl`): the pool bricks whose
//!   rows' displacements changed are rewritten to the swayed voxels, so
//!   every tracing pass walks the mirror as it is.
//!
//! One timed compute pass ("sway"), recorded only while the sway is drawn,
//! and once more after it stops (every brick back at rest).
//!
//! The check and the rewrite ignore what a brick cannot show: per brick it
//! keeps which sway classes the nine bricks it draws from hold, so a
//! column's blade bend, tree bend or leaf flutter changes it only where
//! that class is around; and a brick queued only because its columns
//! changed rewrites only the voxel rows at the heights where one of them
//! differs from last frame's field (the rest of its content is what that
//! field made of it).

use bytemuck::{Pod, Zeroable};
use lithium_core::sway::SwayParams;

use crate::gpu_world::GpuWorld;
use crate::passes::{build_compute_entry, storage_entry};
use crate::shader::{ShaderError, ShaderLoader};

/// Shader file of the field.
pub const FIELD_SHADER: &str = "sway_field.wgsl";
/// Shader file of the rewrite.
pub const REWRITE_SHADER: &str = "sway_rewrite.wgsl";

/// Workgroups of the check dispatch per row (brick slots `x + y * 65536`).
const CHECK_ROW: u32 = 1024;
/// Workgroups of the pack dispatch per row (WGSL `PACK_ROW`).
const PACK_ROW: u32 = 1024;

/// Where last frame's field lies, for the field pass's hold.
///
/// WGSL twin: `SwayHold` in `sway_field.wgsl` (48 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
struct SwayHold {
    /// Per level, this frame's window origin minus last frame's in brick
    /// columns (x, z; the rest padding).
    shift: [[i32; 4]; 2],
    /// 1: `field_prev` holds last frame's swayed field in windows of this
    /// frame's size.
    valid: u32,
    /// 1: every column counts as changed, so the check recomputes every
    /// swaying brick's signature.
    all: u32,
    _pad: [u32; 2],
}

const _: () = assert!(size_of::<SwayHold>() == 48);

/// The field and rewrite pipelines and their groups.
#[derive(Debug)]
pub struct SwayPass {
    ground: wgpu::ComputePipeline,
    field: wgpu::ComputePipeline,
    check: wgpu::ComputePipeline,
    rewrite: wgpu::ComputePipeline,
    pack: wgpu::ComputePipeline,
    field_layout: wgpu::BindGroupLayout,
    rewrite_layout: wgpu::BindGroupLayout,
    field_group: wgpu::BindGroup,
    /// The check's group (the arguments written) and the rewrite's (a
    /// dummy in their place: they are its indirect arguments).
    check_group: wgpu::BindGroup,
    rewrite_group: wgpu::BindGroup,
    /// The field pass's hold uniform ([`SwayHold`]).
    hold_buf: wgpu::Buffer,
    /// This frame's hold, set by [`SwayPass::prepare`].
    hold: SwayHold,
    /// The field holds the field of the last recorded frame, which drew the
    /// sway, at `origins` and `dims`.
    written: bool,
    /// The level windows' dims the field was last computed for.
    dims: [glam::UVec3; 2],
    /// Whether the last recorded frame drew the sway (the next frame
    /// without it puts every brick back at rest).
    active: bool,
    /// The corner grounds are current.
    ground_valid: bool,
    /// The window origins the field was last computed for (a moved window
    /// shifts its indices: the hold reads last frame's field shifted, and
    /// motion vectors take none for a frame).
    origins: [[i32; 3]; 2],
    /// This frame's windows moved (or changed size) since the field was
    /// last computed.
    moved: bool,
    /// The displacement's parameters of the last prepared frame
    /// ([`displacement_shape`]).
    shape: [i32; 15],
}

/// The [`SwayParams`] fields besides the field's amplitudes that a brick
/// row's displacement depends on (`SwayParams::displacement`), the sway
/// flag and the flutter axis (which neighbour leaves can reach a brick):
/// while they stay, a brick's signature changes only with its columns.
fn displacement_shape(p: &SwayParams) -> [i32; 15] {
    let axis = p.flutter_axis();
    [
        p.blade_height_r,
        p.blade_height_q6,
        p.blade_max,
        p.blade_curve as i32,
        p.blade_height1_r,
        p.blade_height1_q6,
        p.tree_height_r,
        p.tree_height_q6,
        p.tree_max,
        p.tree_curve as i32,
        p.tree_height1_r,
        p.tree_height1_q6,
        p.flags as i32,
        axis.x,
        axis.y,
    ]
}

/// Whether `brick_key` (`sway_rewrite.wgsl`: column index `<< 10 |` brick
/// row) is unique for windows of `dims` (chunks) and never `SWAY_NONE`.
fn keys_fit(dims: [glam::UVec3; 2]) -> bool {
    let columns: u64 = dims.iter().map(|d| d.x as u64 * d.z as u64 * 64).sum();
    dims.iter().all(|d| d.y * 8 <= 1024) && columns < 1 << 22
}

/// A layout entry of the rewrite group: storage (read-only or not) or a
/// uniform.
fn entry(binding: u32, kind: Option<bool>) -> wgpu::BindGroupLayoutEntry {
    match kind {
        Some(read_only) => storage_entry(binding, read_only, 0),
        None => wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    }
}

impl SwayPass {
    /// The field pass's group 2: the field and the corner grounds,
    /// written (WGSL twin: group 2 of `sway_field.wgsl`).
    fn create_field_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sway field"),
            entries: &[
                storage_entry(0, false, 0),
                storage_entry(1, false, 0),
                storage_entry(2, true, 0),
                entry(3, None),
                storage_entry(4, false, 0),
            ],
        })
    }

    /// The rewrite's group 0 (WGSL twin: the bindings of
    /// `sway_rewrite.wgsl`).
    fn create_rewrite_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let (ro, rw) = (Some(true), Some(false));
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sway rewrite"),
            entries: &[
                entry(0, rw),
                entry(1, rw),
                entry(2, ro),
                entry(3, None),
                entry(4, ro),
                entry(5, ro),
                entry(6, None),
                entry(7, rw),
                entry(8, rw),
                entry(9, ro),
                entry(10, ro),
                entry(11, ro),
                entry(12, rw),
                entry(13, rw),
                entry(14, rw),
                entry(15, ro),
                entry(16, rw),
                entry(17, ro),
                entry(18, rw),
                entry(19, rw),
                entry(20, rw),
                entry(21, rw),
                entry(23, rw),
            ],
        })
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &GpuWorld,
        field_layout: &wgpu::BindGroupLayout,
        rewrite_layout: &wgpu::BindGroupLayout,
    ) -> Result<[wgpu::ComputePipeline; 5], ShaderError> {
        let f = [Some(world.base_layout()), None, Some(field_layout)];
        let r = [Some(rewrite_layout)];
        Ok([
            build_compute_entry(device, loader, FIELD_SHADER, "ground", &f, &[])?,
            build_compute_entry(device, loader, FIELD_SHADER, "field", &f, &[])?,
            build_compute_entry(device, loader, REWRITE_SHADER, "check", &r, &[])?,
            build_compute_entry(device, loader, REWRITE_SHADER, "rewrite", &r, &[])?,
            build_compute_entry(device, loader, REWRITE_SHADER, "pack", &r, &[])?,
        ])
    }

    /// Build the pipelines and bind `world`'s buffers.
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &GpuWorld,
    ) -> Result<Self, ShaderError> {
        let field_layout = Self::create_field_layout(device);
        let rewrite_layout = Self::create_rewrite_layout(device);
        let [ground, field, check, rewrite, pack] =
            Self::build(device, loader, world, &field_layout, &rewrite_layout)?;
        let s = &world.sway;
        let bind = |layout: &wgpu::BindGroupLayout, label, entries: &[(u32, &wgpu::Buffer)]| {
            let entries: Vec<_> = entries
                .iter()
                .map(|&(binding, b)| wgpu::BindGroupEntry {
                    binding,
                    resource: b.as_entire_binding(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        };
        let hold_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sway hold"),
            size: size_of::<SwayHold>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let field_group = bind(
            &field_layout,
            "sway field",
            &[
                (0, &s.field),
                (1, &s.ground),
                (2, &s.field_prev),
                (3, &hold_buf),
                (4, &s.column_state),
            ],
        );
        let [check_group, rewrite_group] = Self::rewrite_groups(device, &rewrite_layout, world);
        Ok(Self {
            ground,
            field,
            check,
            rewrite,
            pack,
            field_layout,
            rewrite_layout,
            field_group,
            check_group,
            rewrite_group,
            hold_buf,
            hold: SwayHold::default(),
            written: false,
            dims: [glam::UVec3::ZERO; 2],
            active: false,
            ground_valid: false,
            origins: [[i32::MIN; 3]; 2],
            moved: true,
            shape: [0; 15],
        })
    }

    /// The check's and the rewrite's groups over `world`'s buffers.
    fn rewrite_groups(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        world: &GpuWorld,
    ) -> [wgpu::BindGroup; 2] {
        let s = &world.sway;
        let group = |label, args| {
            let buffers: [(u32, &wgpu::Buffer); 23] = [
                (0, &world.bricks),
                (1, &world.chunks),
                (2, &world.level_tables),
                (3, &world.levels),
                (4, &s.field_prev),
                (5, &s.field),
                (6, &s.uniform),
                (7, &s.rest),
                (8, &s.rest_index),
                (9, &s.owner),
                (10, &s.chunk),
                (11, &s.masks),
                (12, &s.sig),
                (13, &s.dirty),
                (14, args),
                (15, &s.pack),
                (16, &s.flutter_sig),
                (17, &s.column_state),
                (18, &s.key),
                (19, &s.link),
                (20, &world.chunk_boxes),
                (21, &s.classes),
                (23, &s.live),
            ];
            let entries = buffers.map(|(binding, b)| wgpu::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        };
        [
            group("sway check", &s.args),
            group("sway rewrite", &s.dummy_args),
        ]
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        world: &GpuWorld,
    ) -> Result<(), ShaderError> {
        [self.ground, self.field, self.check, self.rewrite, self.pack] = Self::build(
            device,
            loader,
            world,
            &self.field_layout,
            &self.rewrite_layout,
        )?;
        Ok(())
    }

    /// Whether this frame records the pass: while the sway is drawn
    /// (`drawn`), on the first frame after it stops, and whenever rest
    /// copies wait to be packed (`GpuWorld::sway_packs`).
    pub fn wanted(&self, drawn: bool, packs: u32) -> bool {
        drawn || self.active || packs > 0
    }

    /// The mirror changed this frame (an upload): the corner grounds are
    /// scanned again.
    pub fn world_changed(&mut self) {
        self.ground_valid = false;
    }

    /// The next frame's field is fresh, not held against this one's (tests
    /// that compare a frame with the CPU's fresh field,
    /// `World::swayed_voxel`).
    pub fn forget_hold(&mut self) {
        self.written = false;
    }

    /// Prepare this frame's queue state: the rewrite's dispatch count, the
    /// pack list's count, and the field's hold for `world`'s levels 0 and 1
    /// (`dims` of their windows in chunks; `drawn`: the sway is drawn this
    /// frame, as [`SwayPass::record`]).
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        world: &GpuWorld,
        dims: [glam::UVec3; 2],
        drawn: bool,
    ) {
        if drawn || self.active {
            let origins = world.sway_origins();
            let old = std::mem::replace(&mut self.origins, origins);
            let old_dims = std::mem::replace(&mut self.dims, dims);
            self.moved = old != origins || old_dims != dims;
            let valid = self.written && drawn && old_dims == dims;
            let shape = displacement_shape(world.sway.params());
            let reshaped = std::mem::replace(&mut self.shape, shape) != shape;
            let all = !valid || self.moved || reshaped || !keys_fit(dims);
            self.hold = SwayHold {
                // Only a valid field has old origins (the first frame's are
                // the i32::MIN sentinel, which overflows the subtraction).
                shift: std::array::from_fn(|li| {
                    if !valid {
                        return [0; 4];
                    }
                    let d = (glam::IVec3::from(origins[li]) - glam::IVec3::from(old[li])) * 8;
                    [d.x, d.z, 0, 0]
                }),
                valid: valid as u32,
                all: all as u32,
                _pad: [0; 2],
            };
            queue.write_buffer(&self.hold_buf, 0, bytemuck::bytes_of(&self.hold));
        }
        queue.write_buffer(&world.sway.args, 0, bytemuck::cast_slice(&[0u32, 1, 1]));
        // The pack list's header: its count and the receiving bricks the
        // check covers past the pool.
        let receivers = world.sway_slots() - world.brick_capacity();
        queue.write_buffer(
            &world.sway.pack,
            0,
            bytemuck::cast_slice(&[world.sway_packs(), receivers]),
        );
    }

    /// Record the frame's sway (after [`SwayPass::prepare`]): pack the
    /// queued rest copies; keep last frame's field and compute the field,
    /// held against it (and the corner grounds when stale), for `world`'s
    /// levels 0 and 1 (`dims` of their windows in
    /// chunks) while the sway is drawn or going back to rest; queue the
    /// changed bricks and rewrite them. `drawn`: the
    /// sway is drawn this frame (else the parameters are off and every
    /// brick goes back to rest). The caller then calls
    /// `GpuWorld::sway_packed`.
    pub fn record(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        world: &GpuWorld,
        dims: [glam::UVec3; 2],
        drawn: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let s = &world.sway;
        let bytes = s.field.size();
        let packs = world.sway_packs();
        let field = drawn || self.active;
        let rewrite = drawn || self.active;
        // Last frame's field, for the hold and the rewrite's row compare
        // (and the motion vectors unless the windows moved).
        let held = field && self.hold.valid != 0;
        if held {
            encoder.copy_buffer_to_buffer(&s.field, 0, &s.field_prev, 0, bytes);
        }
        let corners = dims.map(|d| glam::UVec2::new(d.x * 8 + 1, d.z * 8 + 1));
        let size = corners[0].max(corners[1]);
        let columns = (size - glam::UVec2::ONE).max(glam::UVec2::ONE);
        let levels = if dims[1] == glam::UVec3::ZERO { 1 } else { 2 };
        let slots = world.sway_checked().div_ceil(64);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("sway"),
                timestamp_writes: timestamps,
            });
            if packs > 0 {
                pass.set_bind_group(0, &self.check_group, &[]);
                pass.set_pipeline(&self.pack);
                pass.dispatch_workgroups(packs.min(PACK_ROW), packs.div_ceil(PACK_ROW), 1);
            }
            if field {
                pass.set_bind_group(0, world.base_bind_group(), &[]);
                pass.set_bind_group(2, &self.field_group, &[]);
                if !self.ground_valid {
                    pass.set_pipeline(&self.ground);
                    pass.dispatch_workgroups(size.x.div_ceil(8), size.y.div_ceil(8), levels);
                    self.ground_valid = true;
                }
                pass.set_pipeline(&self.field);
                pass.dispatch_workgroups(columns.x.div_ceil(8), columns.y.div_ceil(8), levels);
            }
            if rewrite {
                pass.set_bind_group(0, &self.check_group, &[]);
                pass.set_pipeline(&self.check);
                pass.dispatch_workgroups(slots.min(CHECK_ROW), slots.div_ceil(CHECK_ROW), 1);
                pass.set_bind_group(0, &self.rewrite_group, &[]);
                pass.set_pipeline(&self.rewrite);
                pass.dispatch_workgroups_indirect(&s.args, 0);
            }
        }
        if field && (!held || self.moved) {
            // No usable previous field for the motion vectors: none for a
            // frame.
            encoder.copy_buffer_to_buffer(&s.field, 0, &s.field_prev, 0, bytes);
        }
        self.active = drawn;
        self.written = field && drawn;
    }
}
