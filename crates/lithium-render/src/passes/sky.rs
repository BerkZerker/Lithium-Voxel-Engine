//! Hillaire sky lookup tables (`sky_luts.wgsl`) and the bind
//! group every sky reader uses (group 3, `sky.wgsl`): primary
//! (sky albedo), lighting (GI misses, ambient), exposure and composite
//! (sky pixels, aerial perspective).
//!
//! Transmittance and multiple scattering depend only on the atmosphere
//! and the ground albedo and are rebuilt when those change; the sky view,
//! the ambient cube and the aerial perspective volume depend on the sun
//! and the camera and are rebuilt every frame, in one timed compute pass
//! ("sky") at the start of the frame.

use crate::passes::build_compute_entry;
use crate::shader::{ShaderError, ShaderLoader};

mod uniforms;

pub use uniforms::{
    AtmosphereUniform, SKY_FLAG_CLOUDS, SKY_FLAG_SMOKE, SKY_FLAG_STARS, SKY_FLAG_UNKNOWN,
    SkyFrameUniform, camera_in_unknown_space,
};

/// Shader file of the table pass.
pub const SHADER: &str = "sky_luts.wgsl";
/// Transmittance table size (WGSL twin: `TRANSMITTANCE_W`, `_H` in
/// `atmosphere.wgsl`).
pub const TRANSMITTANCE_SIZE: (u32, u32) = (256, 64);
/// Multiple scattering table edge (`MULTISCATTER_SIZE`).
pub const MULTISCATTER_SIZE: u32 = 32;
/// Sky view table size (`SKY_VIEW_W`, `SKY_VIEW_H`).
pub const SKY_VIEW_SIZE: (u32, u32) = (192, 108);
/// Aerial perspective volume edge, also its depth slices (`AERIAL_SLICES`).
pub const AERIAL_SIZE: u32 = 32;
/// Depth of the aerial perspective volume in km of (scaled) atmosphere:
/// with the default 16x distance scale it covers 4 km of world.
pub const AERIAL_MAX_KM: f32 = 64.0;
/// Format of every table.
pub const LUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Format of the cloud shadow map (one transmittance per window column,
/// read with `textureLoad`). WGSL twin: `shadow_out` in
/// `clouds.wgsl`.
pub const CLOUD_SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;

/// A table's view (it keeps its texture alive).
struct Lut {
    view: wgpu::TextureView,
}

/// The cloud levels' windows and shadow maps for `levels` levels, one
/// after the other (the maps stacked along y).
fn cloud_buffers(device: &wgpu::Device, levels: u32) -> (wgpu::Buffer, wgpu::Texture) {
    let s = crate::passes::clouds::WINDOW_CELLS;
    let shadow = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("clouds.shadow"),
        size: wgpu::Extent3d {
            width: s,
            height: s * levels,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: CLOUD_SHADOW_FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let cells = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("clouds.cells"),
        size: crate::passes::clouds::WINDOW_BYTES * levels as u64,
        usage: wgpu::BufferUsages::STORAGE
            | wgpu::BufferUsages::COPY_SRC
            | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    (cells, shadow)
}

/// Group 3, what the passes reading the sky bind: the tables, the
/// sampler, `buffers` (the atmosphere uniform, the ambient cube, the
/// frame uniform, the cloud cells), the cloud shadow map and the smoke's
/// light fields.
fn read_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    luts: &[Lut; 4],
    sampler: &wgpu::Sampler,
    buffers: [&wgpu::Buffer; 4],
    cloud_shadow: &wgpu::TextureView,
    smoke_light: &[wgpu::TextureView; 2],
) -> wgpu::BindGroup {
    use wgpu::BindingResource as R;
    let tex = |i: usize| R::TextureView(&luts[i].view);
    let [uniform, ambient, frame, cells] = buffers;
    let entries = [
        (0, tex(0)),
        (1, tex(1)),
        (2, tex(2)),
        (3, tex(3)),
        (4, R::Sampler(sampler)),
        (5, uniform.as_entire_binding()),
        (6, ambient.as_entire_binding()),
        (7, frame.as_entire_binding()),
        (8, cells.as_entire_binding()),
        (9, R::TextureView(cloud_shadow)),
        (10, R::TextureView(&smoke_light[0])),
        (11, R::TextureView(&smoke_light[1])),
    ]
    .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource });
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("sky (read)"),
        layout,
        entries: &entries,
    })
}

fn lut(device: &wgpu::Device, label: &str, size: (u32, u32, u32), d3: bool) -> Lut {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size.0,
            height: size.1,
            depth_or_array_layers: size.2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: if d3 {
            wgpu::TextureDimension::D3
        } else {
            wgpu::TextureDimension::D2
        },
        format: LUT_FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    Lut {
        view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
    }
}

const C: wgpu::ShaderStages = wgpu::ShaderStages::COMPUTE;

fn sampled(binding: u32, vis: wgpu::ShaderStages, d3: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: if d3 {
                wgpu::TextureViewDimension::D3
            } else {
                wgpu::TextureViewDimension::D2
            },
            multisampled: false,
        },
        count: None,
    }
}

fn storage(binding: u32, d3: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: C,
        ty: wgpu::BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format: LUT_FORMAT,
            view_dimension: if d3 {
                wgpu::TextureViewDimension::D3
            } else {
                wgpu::TextureViewDimension::D2
            },
        },
        count: None,
    }
}

fn sampler_entry(binding: u32, vis: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn buffer_entry(
    binding: u32,
    vis: wgpu::ShaderStages,
    ty: wgpu::BufferBindingType,
    size: u64,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: vis,
        ty: wgpu::BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

/// Bytes of the ambient cube buffer: six `vec4<f32>`.
const AMBIENT_BYTES: u64 = 6 * 16;
const UNIFORM_BYTES: u64 = size_of::<AtmosphereUniform>() as u64;
const SKY_FRAME_BYTES: u64 = size_of::<SkyFrameUniform>() as u64;

/// The entry points of [`SHADER`], in recording order.
const ENTRIES: [&str; 5] = [
    "transmittance_lut",
    "multiscatter_lut",
    "sky_view_lut",
    "ambient_cube",
    "aerial_lut",
];

/// The sky pass: the tables, their writers and the readers' group 3.
pub struct SkyPass {
    pipelines: [wgpu::ComputePipeline; 5],
    layouts: [wgpu::BindGroupLayout; 5],
    groups: [wgpu::BindGroup; 5],
    read_layout: wgpu::BindGroupLayout,
    read_group: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    /// [`SkyFrameUniform`] (group 3 binding 7).
    sky_frame: wgpu::Buffer,
    /// The uniform the transmittance and multiple scattering tables were
    /// built for (`None`: not built yet).
    built_for: Option<AtmosphereUniform>,
    // Also held by the bind groups; kept here so the tables are visibly
    // owned by the pass.
    _luts: [Lut; 4],
    _ambient: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// The voxel clouds' cell window (a byte per cell) and their
    /// transmittance map along the key light (written by `passes::clouds`,
    /// read through group 3).
    cloud_cells: wgpu::Buffer,
    cloud_shadow_texture: wgpu::Texture,
    cloud_shadow: wgpu::TextureView,
    /// Fire's smoke: the sun's transmittance from each cell of its two
    /// levels (written by `passes::smoke`, read through group 3).
    smoke_light: [wgpu::TextureView; 2],
    /// Cloud levels the window and shadow map hold.
    cloud_levels: u32,
}

impl std::fmt::Debug for SkyPass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SkyPass")
            .field("built_for", &self.built_for)
            .finish_non_exhaustive()
    }
}

impl SkyPass {
    /// Group 3 layout of every sky reader; WGSL twin: the bindings in
    /// `sky.wgsl`.
    fn create_read_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky (read)"),
            entries: &Self::read_layout_entries(),
        })
    }

    /// The entries of the read layout (static, so the binding budget test
    /// can count them without a device).
    pub(crate) fn read_layout_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
        let v = wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT;
        vec![
            sampled(0, v, false),
            sampled(1, v, false),
            sampled(2, v, false),
            sampled(3, v, true),
            sampler_entry(4, v),
            buffer_entry(5, v, wgpu::BufferBindingType::Uniform, UNIFORM_BYTES),
            buffer_entry(
                6,
                v,
                wgpu::BufferBindingType::Storage { read_only: true },
                AMBIENT_BYTES,
            ),
            buffer_entry(7, v, wgpu::BufferBindingType::Uniform, SKY_FRAME_BYTES),
            buffer_entry(
                8,
                v,
                wgpu::BufferBindingType::Storage { read_only: true },
                16,
            ),
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: v,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            crate::passes::smoke::light_read_entry(10, v),
            crate::passes::smoke::light_read_entry(11, v),
        ]
    }

    /// Group 2 layouts of the table entries; WGSL twin: the per-entry
    /// bindings in [`SHADER`].
    fn create_layouts(device: &wgpu::Device) -> [wgpu::BindGroupLayout; 5] {
        let u = wgpu::BufferBindingType::Uniform;
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        [
            layout(
                "sky transmittance",
                &[storage(0, false), buffer_entry(1, C, u, UNIFORM_BYTES)],
            ),
            layout(
                "sky multiscatter",
                &[
                    sampled(10, C, false),
                    sampler_entry(11, C),
                    buffer_entry(12, C, u, UNIFORM_BYTES),
                    storage(13, false),
                ],
            ),
            layout(
                "sky view",
                &[
                    sampled(20, C, false),
                    sampled(21, C, false),
                    sampler_entry(22, C),
                    buffer_entry(23, C, u, UNIFORM_BYTES),
                    storage(24, false),
                ],
            ),
            layout(
                "sky ambient",
                &[
                    sampled(30, C, false),
                    sampler_entry(31, C),
                    buffer_entry(32, C, u, UNIFORM_BYTES),
                    buffer_entry(
                        33,
                        C,
                        wgpu::BufferBindingType::Storage { read_only: false },
                        AMBIENT_BYTES,
                    ),
                ],
            ),
            layout(
                "sky aerial",
                &[
                    sampled(40, C, false),
                    sampled(41, C, false),
                    sampler_entry(42, C),
                    buffer_entry(43, C, u, UNIFORM_BYTES),
                    storage(44, true),
                ],
            ),
        ]
    }

    fn build(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        frame: &wgpu::BindGroupLayout,
        layouts: &[wgpu::BindGroupLayout; 5],
    ) -> Result<[wgpu::ComputePipeline; 5], ShaderError> {
        // Group 0 (the world) is unused; group 1 gives the camera and the
        // sun.
        let entry = |k: usize| {
            build_compute_entry(
                device,
                loader,
                SHADER,
                ENTRIES[k],
                &[None, Some(frame), Some(&layouts[k])],
                &[],
            )
        };
        Ok([entry(0)?, entry(1)?, entry(2)?, entry(3)?, entry(4)?])
    }

    /// Create the tables, the pipelines and both bind group sets, with
    /// room for `cloud_levels` cloud levels (`passes::clouds`, 1 to
    /// `MAX_CLOUD_LEVELS`).
    pub fn new(
        device: &wgpu::Device,
        loader: &ShaderLoader,
        frame: &wgpu::BindGroupLayout,
        cloud_levels: u32,
    ) -> Result<Self, ShaderError> {
        let cloud_levels = cloud_levels.clamp(1, crate::passes::clouds::MAX_CLOUD_LEVELS as u32);
        let (tw, th) = TRANSMITTANCE_SIZE;
        let (sw, sh) = SKY_VIEW_SIZE;
        let luts = [
            lut(device, "sky.transmittance", (tw, th, 1), false),
            lut(
                device,
                "sky.multiscatter",
                (MULTISCATTER_SIZE, MULTISCATTER_SIZE, 1),
                false,
            ),
            lut(device, "sky.view", (sw, sh, 1), false),
            lut(
                device,
                "sky.aerial",
                (AERIAL_SIZE, AERIAL_SIZE, AERIAL_SIZE),
                true,
            ),
        ];
        let (cloud_cells, cloud_shadow_texture) = cloud_buffers(device, cloud_levels);
        let cloud_shadow = cloud_shadow_texture.create_view(&Default::default());
        let smoke_light = [0, 1].map(|k| crate::passes::smoke::light_field(device, k));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sky"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky atmosphere"),
            size: UNIFORM_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sky_frame = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky frame"),
            size: SKY_FRAME_BYTES,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let ambient = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sky ambient cube"),
            size: AMBIENT_BYTES,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let layouts = Self::create_layouts(device);
        let pipelines = Self::build(device, loader, frame, &layouts)?;
        let read_layout = Self::create_read_layout(device);

        use wgpu::BindingResource as R;
        let tex = |i: usize| R::TextureView(&luts[i].view);
        let group = |label, layout: &wgpu::BindGroupLayout, entries: Vec<(u32, R<'_>)>| {
            let entries: Vec<wgpu::BindGroupEntry> = entries
                .into_iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry { binding, resource })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        };
        let u = || uniform.as_entire_binding();
        let s = || R::Sampler(&sampler);
        let groups = [
            group(
                "sky transmittance",
                &layouts[0],
                vec![(0, tex(0)), (1, u())],
            ),
            group(
                "sky multiscatter",
                &layouts[1],
                vec![(10, tex(0)), (11, s()), (12, u()), (13, tex(1))],
            ),
            group(
                "sky view",
                &layouts[2],
                vec![
                    (20, tex(0)),
                    (21, tex(1)),
                    (22, s()),
                    (23, u()),
                    (24, tex(2)),
                ],
            ),
            group(
                "sky ambient",
                &layouts[3],
                vec![
                    (30, tex(2)),
                    (31, s()),
                    (32, u()),
                    (33, ambient.as_entire_binding()),
                ],
            ),
            group(
                "sky aerial",
                &layouts[4],
                vec![
                    (40, tex(0)),
                    (41, tex(1)),
                    (42, s()),
                    (43, u()),
                    (44, tex(3)),
                ],
            ),
        ];
        let read_group = read_group(
            device,
            &read_layout,
            &luts,
            &sampler,
            [&uniform, &ambient, &sky_frame, &cloud_cells],
            &cloud_shadow,
            &smoke_light,
        );
        Ok(Self {
            pipelines,
            layouts,
            groups,
            read_layout,
            read_group,
            uniform,
            sky_frame,
            built_for: None,
            _luts: luts,
            _ambient: ambient,
            sampler,
            cloud_cells,
            cloud_shadow_texture,
            cloud_shadow,
            smoke_light,
            cloud_levels,
        })
    }

    /// Recompile; on error the old pipelines stay.
    pub fn rebuild(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        frame: &wgpu::BindGroupLayout,
    ) -> Result<(), ShaderError> {
        self.pipelines = Self::build(device, loader, frame, &self.layouts)?;
        // A changed shader may change the tables.
        self.built_for = None;
        Ok(())
    }

    /// The [`SkyFrameUniform`] buffer (the cloud pass reads the layer's
    /// placement from it).
    pub fn sky_frame_buffer(&self) -> &wgpu::Buffer {
        &self.sky_frame
    }

    /// The voxel clouds' cell window (`passes::clouds` writes it).
    pub fn cloud_cells(&self) -> &wgpu::Buffer {
        &self.cloud_cells
    }

    /// The cloud transmittance map (`passes::clouds` writes it).
    pub fn cloud_shadow(&self) -> &wgpu::TextureView {
        &self.cloud_shadow
    }

    /// The smoke's light fields, level 0 and 1 (`passes::smoke` writes
    /// them).
    pub fn smoke_light(&self) -> [&wgpu::TextureView; 2] {
        [&self.smoke_light[0], &self.smoke_light[1]]
    }

    /// Cloud levels the cloud window and shadow map hold.
    pub fn cloud_levels(&self) -> u32 {
        self.cloud_levels
    }

    /// Room for `levels` cloud levels (at most `MAX_CLOUD_LEVELS`) if it
    /// holds fewer: new windows and shadow maps holding a copy of the old
    /// levels, the added ones empty (the cloud pass must rebind and fill
    /// them, `CloudPass::ensure_levels`). Returns whether they were
    /// replaced.
    pub fn grow_cloud_levels(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        levels: u32,
    ) -> bool {
        let levels = levels.min(crate::passes::clouds::MAX_CLOUD_LEVELS as u32);
        if levels <= self.cloud_levels {
            return false;
        }
        let (cells, shadow) = cloud_buffers(device, levels);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("clouds.grow"),
        });
        let old = self.cloud_levels;
        encoder.copy_buffer_to_buffer(
            &self.cloud_cells,
            0,
            &cells,
            0,
            crate::passes::clouds::WINDOW_BYTES * old as u64,
        );
        let s = crate::passes::clouds::WINDOW_CELLS;
        encoder.copy_texture_to_texture(
            self.cloud_shadow_texture.as_image_copy(),
            shadow.as_image_copy(),
            wgpu::Extent3d {
                width: s,
                height: s * old,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        self.cloud_shadow = shadow.create_view(&Default::default());
        (self.cloud_cells, self.cloud_shadow_texture) = (cells, shadow);
        self.cloud_levels = levels;
        self.read_group = read_group(
            device,
            &self.read_layout,
            &self._luts,
            &self.sampler,
            [
                &self.uniform,
                &self._ambient,
                &self.sky_frame,
                &self.cloud_cells,
            ],
            &self.cloud_shadow,
            &self.smoke_light,
        );
        true
    }

    /// Group 3 layout of the passes that read the sky.
    pub fn read_layout(&self) -> &wgpu::BindGroupLayout {
        &self.read_layout
    }

    /// Group 3 of the passes that read the sky.
    pub fn read_group(&self) -> &wgpu::BindGroup {
        &self.read_group
    }

    /// Upload this frame's atmosphere and sky readers' uniform; returns
    /// whether the transmittance and multiple scattering tables must be
    /// rebuilt.
    pub fn update(
        &mut self,
        queue: &wgpu::Queue,
        u: &AtmosphereUniform,
        frame: &SkyFrameUniform,
    ) -> bool {
        queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(u));
        queue.write_buffer(&self.sky_frame, 0, bytemuck::bytes_of(frame));
        let rebuild = !self.built_for.is_some_and(|b| b.same_medium(u));
        if rebuild {
            self.built_for = Some(*u);
        }
        rebuild
    }

    /// Record the tables in one timed compute pass: transmittance and
    /// multiple scattering when `rebuild`, then the sky view, the ambient
    /// cube and the aerial perspective volume.
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::BindGroup,
        rebuild: bool,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("sky"),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(1, frame, &[]);
        let (tw, th) = TRANSMITTANCE_SIZE;
        let (sw, sh) = SKY_VIEW_SIZE;
        let a = AERIAL_SIZE.div_ceil(4);
        let dispatches: [(u32, u32, u32); 5] = [
            (tw.div_ceil(8), th.div_ceil(8), 1),
            (MULTISCATTER_SIZE, MULTISCATTER_SIZE, 1),
            (sw.div_ceil(8), sh.div_ceil(8), 1),
            (1, 1, 1),
            (a, a, a),
        ];
        let first = if rebuild { 0 } else { 2 };
        let entries = self.pipelines.iter().zip(&self.groups).zip(dispatches);
        for ((pipeline, group), (x, y, z)) in entries.skip(first) {
            pass.set_pipeline(pipeline);
            pass.set_bind_group(2, group, &[]);
            pass.dispatch_workgroups(x, y, z);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::RenderSettings;
    use crate::sun::{Atmosphere, SkyLights};

    #[test]
    fn uniform_layout_and_medium_comparison() {
        assert_eq!(std::mem::offset_of!(AtmosphereUniform, camera_height), 112);
        let s = RenderSettings::default();
        let l = SkyLights::new(&s, 14.0);
        let a = AtmosphereUniform::new(&s, &l, 7.0);
        let mut moved = a;
        moved.camera_height += 0.1;
        moved.sun_illuminance = [1.0; 3];
        assert!(a.same_medium(&moved));
        let mut hazy = s.clone();
        hazy.atmosphere = Atmosphere {
            mie_scattering: s.atmosphere.mie_scattering * 4.0,
            ..s.atmosphere
        };
        assert!(!a.same_medium(&AtmosphereUniform::new(&hazy, &l, 7.0)));
        // The moon's light on the sky is not the medium either.
        let mut moonlit = a;
        moonlit.counter_illuminance = [0.1; 3];
        assert!(a.same_medium(&moonlit));
        assert!((a.camera_height - 6360.007).abs() < 1e-3);
    }
}
