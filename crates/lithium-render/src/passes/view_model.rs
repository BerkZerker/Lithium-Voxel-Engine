//! The held view's pass (`view_model.wgsl`,
//! `docs/systems/view-model.md`): after the composite pass, one small
//! render pass over each posed shape's screen rectangle that walks its
//! voxel grid in view space and blends the lit, exposed and tone mapped
//! result over the frame.
//!
//! It costs nothing while nothing is held: the shapes' buffers exist only
//! after [`ViewModelPass::set_shapes`], the pipeline is built on the
//! first frame that draws, and a frame without draws records no pass, so
//! its bytes are those of a renderer without the held view.

use glam::{UVec2, Vec3};

use crate::shader::{ShaderError, ShaderLoader, validated, wgsl_module};
use crate::view_model::{
    ShapeSlot, ViewModelFrame, ViewModelShape, ViewModelUniform, build_uniform, pack_shapes,
};

/// Shader file of this pass.
pub const SHADER: &str = "view_model.wgsl";

/// How far the sun visibility probe reaches from the camera, metres.
const SUN_PROBE_M: f32 = 96.0;
/// How fast the sun visibility eases to a new value, 1/s.
const SUN_EASE_PER_S: f32 = 6.0;

/// The pass: the shapes' buffers, the uniform, the lazily built pipeline.
#[derive(Debug, Default)]
pub struct ViewModelPass {
    /// Where each shape's voxels and palette start (`None`: left out).
    slots: Vec<Option<ShapeSlot>>,
    /// The voxels, the palette and the uniform (after `set_shapes`).
    buffers: Option<[wgpu::Buffer; 3]>,
    /// Group 2's layout and bind group (built with the pipeline).
    group: Option<(wgpu::BindGroupLayout, wgpu::BindGroup)>,
    /// The pipeline and the output format it was built for.
    pipeline: Option<(wgpu::RenderPipeline, wgpu::TextureFormat)>,
    /// The last build failed: no retry until the shaders reload.
    failed: bool,
    /// What the next frames draw.
    frame: ViewModelFrame,
    /// Draws in use in the last uniform written.
    count: u32,
    /// The sun's eased visibility at the camera, and whether it has a
    /// value yet.
    sun: Option<f32>,
}

impl ViewModelPass {
    /// Upload `shapes` (once, at load; replaces any earlier set).
    pub fn set_shapes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        shapes: &[ViewModelShape],
    ) {
        let (slots, voxels, palette) = pack_shapes(shapes);
        self.slots = slots;
        self.group = None;
        if self.slots.iter().all(Option::is_none) {
            self.buffers = None;
            return;
        }
        let storage = |label, bytes: &[u8]| {
            let b = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: (bytes.len() as u64).max(16).next_multiple_of(4),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&b, 0, bytes);
            b
        };
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("view model uniform"),
            size: size_of::<ViewModelUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.buffers = Some([
            storage("view model voxels", bytemuck::cast_slice(&voxels)),
            storage("view model palette", bytemuck::cast_slice(&palette)),
            uniform,
        ]);
        log::info!(
            "view models: {} shapes, {} voxels, {} colours uploaded",
            self.slots.iter().flatten().count(),
            voxels.len(),
            palette.len()
        );
    }

    /// What the following frames draw.
    pub fn set_frame(&mut self, frame: ViewModelFrame) {
        self.frame = frame;
    }

    /// Drop the pipeline so the next frame that draws builds it from the
    /// current shader sources (hot reload).
    pub fn invalidate(&mut self) {
        self.pipeline = None;
        self.failed = false;
    }

    /// Write this frame's uniform: true when the pass draws. `world`
    /// (absent on a held frame: the last visibility stays) answers the
    /// sun's visibility from `camera` along `key_dir`; `sky_open` is how
    /// much sky the camera sees.
    #[allow(clippy::too_many_arguments)] // reason: the frame's inputs the uniform needs
    pub fn prepare(
        &mut self,
        queue: &wgpu::Queue,
        world: Option<&lithium_core::World>,
        camera: &crate::Camera,
        key_dir: Vec3,
        sky_open: f32,
        dt: f32,
        output: UVec2,
    ) -> bool {
        self.count = 0;
        let Some([_, _, uniform]) = &self.buffers else {
            return false;
        };
        if self.failed || self.frame.is_empty() {
            return false;
        }
        if let Some(w) = world {
            let dir = key_dir.normalize_or(Vec3::Y);
            let target = if dir.y <= 0.0 {
                0.0
            } else {
                let ray = lithium_core::raycast::Ray::from_world(camera.position, dir);
                if w.raycast(ray, SUN_PROBE_M).is_none() {
                    1.0
                } else {
                    0.0
                }
            };
            let k = 1.0 - (-SUN_EASE_PER_S * dt.max(0.0)).exp();
            self.sun = Some(self.sun.map_or(target, |s| s + (target - s) * k));
        }
        let right = camera.right();
        let forward = camera.forward();
        let up = right.cross(forward).normalize_or(Vec3::Y);
        let light = [self.sun.unwrap_or(1.0), sky_open];
        let (u, n) = build_uniform(
            &self.frame,
            &self.slots,
            [right, up, forward],
            output,
            light,
        );
        if n == 0 {
            return false;
        }
        queue.write_buffer(uniform, 0, bytemuck::bytes_of(&u));
        self.count = n;
        true
    }

    /// Group 2's layout; WGSL twin: the bindings in
    /// `view_model.wgsl`.
    fn create_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        // The uniform is read by both stages (the vertex stage takes the
        // rectangles), the rest by the fragment stage only.
        let entry = |binding, ty, size: u64| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: if binding == 0 {
                wgpu::ShaderStages::VERTEX_FRAGMENT
            } else {
                wgpu::ShaderStages::FRAGMENT
            },
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(size),
            },
            count: None,
        };
        let storage = wgpu::BufferBindingType::Storage { read_only: true };
        let uniform = wgpu::BufferBindingType::Uniform;
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("view model"),
            entries: &[
                entry(0, uniform, size_of::<ViewModelUniform>() as u64),
                entry(1, storage, 4),
                entry(2, storage, 32),
                entry(
                    3,
                    uniform,
                    size_of::<crate::passes::exposure::ExposureUniform>() as u64,
                ),
                entry(4, storage, crate::passes::exposure::EXPOSURE_STATE_BYTES),
            ],
        })
    }

    /// Build the pipeline for `format` (and the bind group) if missing.
    fn ensure_pipeline(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: [&wgpu::BindGroupLayout; 2],
        exposure: &crate::passes::exposure::ExposurePass,
        format: wgpu::TextureFormat,
    ) -> Result<(), ShaderError> {
        let Some([voxels, palette, uniform]) = &self.buffers else {
            return Ok(());
        };
        if self.group.is_none() {
            let layout = Self::create_layout(device);
            let buffers = [
                uniform,
                voxels,
                palette,
                exposure.uniform(),
                exposure.state(),
            ];
            let entries: [wgpu::BindGroupEntry<'_>; 5] =
                std::array::from_fn(|i| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: buffers[i].as_entire_binding(),
                });
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("view model"),
                layout: &layout,
                entries: &entries,
            });
            self.group = Some((layout, group));
            self.pipeline = None;
        }
        if self.pipeline.as_ref().is_some_and(|(_, f)| *f == format) {
            return Ok(());
        }
        let (layout, _) = self.group.as_ref().expect("built above");
        let [frame, sky] = layouts;
        let source = loader.load(SHADER)?;
        let pipeline = validated(device, SHADER, || {
            let module = wgsl_module(device, SHADER, None, source.clone());
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(SHADER),
                bind_group_layouts: &[None, Some(frame), Some(layout), Some(sky)],
                immediate_size: 0,
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(SHADER),
                layout: Some(&pl),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: loader.pipeline_cache(),
            })
        })?;
        self.pipeline = Some((pipeline, format));
        Ok(())
    }

    /// Record the pass over `target` (after the composite pass) when the
    /// last [`ViewModelPass::prepare`] said it draws. Returns whether it
    /// recorded (a failed build logs once and draws nothing until the
    /// shaders reload).
    #[allow(clippy::too_many_arguments)] // reason: the shared layouts and groups plus the target
    pub fn record(
        &mut self,
        device: &wgpu::Device,
        loader: &ShaderLoader,
        layouts: [&wgpu::BindGroupLayout; 2],
        exposure: &crate::passes::exposure::ExposurePass,
        encoder: &mut wgpu::CommandEncoder,
        groups: [&wgpu::BindGroup; 2],
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) -> bool {
        if self.count == 0 {
            return false;
        }
        if let Err(e) = self.ensure_pipeline(device, loader, layouts, exposure, format) {
            log::error!("view model pipeline: {e}");
            self.failed = true;
            return false;
        }
        let (Some((pipeline, _)), Some((_, group))) = (&self.pipeline, &self.group) else {
            return false;
        };
        let [frame, sky] = groups;
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("view model"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timestamps,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, group, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.draw(0..6, 0..self.count);
        true
    }
}
