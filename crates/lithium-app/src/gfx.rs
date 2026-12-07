//! Everything that exists only while the window does: the window, its
//! wgpu surface, the renderer and the egui glue; drawing the overlay and
//! F12 screenshots of the swapchain image.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use glam::UVec2;
use lithium_core::World;
use lithium_render::pipeline_cache::DiskPipelineCache;
use lithium_render::present::choose_surface_format;
use lithium_render::readback::{read_texture_rgba8, write_png};
use lithium_render::wgpu;
use lithium_render::{GpuContext, Renderer, ShaderLoader};
use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

/// egui context plus its winit and wgpu glue.
pub(crate) struct Egui {
    /// The egui context.
    pub ctx: egui::Context,
    /// winit input glue.
    pub state: egui_winit::State,
    /// wgpu drawing glue.
    pub renderer: egui_wgpu::Renderer,
    /// The last painted GUI and its points per pixel, drawn again by the
    /// frames that run no GUI ([`repaint_egui`]).
    last: (Vec<egui::ClippedPrimitive>, f32),
}

/// Everything that exists only while the window does.
pub(crate) struct Gfx {
    /// The window.
    pub window: Arc<Window>,
    /// Its surface.
    pub surface: wgpu::Surface<'static>,
    /// The surface configuration (size, format, present mode).
    pub config: wgpu::SurfaceConfiguration,
    /// The renderer (owns the GPU context).
    pub renderer: Renderer,
    /// The overlay's egui state.
    pub egui: Egui,
    /// Vsync state the surface is configured with.
    pub applied_vsync: bool,
}

/// A [`Gfx`] between renderers (`Gfx::remake_renderer`): the window,
/// its surface and the overlay's state, and the GPU context to make the
/// next renderer on.
pub(crate) struct GfxShell {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    egui: Egui,
    applied_vsync: bool,
    ctx: GpuContext,
}

impl GfxShell {
    /// A renderer for `world` on this shell's device, under one
    /// out-of-memory scope: an error when its buffers do not fit.
    pub(crate) fn renderer(
        &self,
        world: &mut World,
        shader_dir: Option<PathBuf>,
    ) -> Result<Renderer> {
        let device = self.ctx.device.clone();
        let scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let made = make_renderer(self.ctx.clone(), world, shader_dir, &self.config);
        let short = pollster::block_on(scope.pop());
        match (made, short) {
            (Ok(_), Some(e)) => Err(anyhow::anyhow!("not enough GPU memory: {e}")),
            (made, _) => made,
        }
    }

    /// The [`Gfx`] with `renderer`.
    pub(crate) fn with(self, renderer: Renderer) -> Gfx {
        Gfx {
            window: self.window,
            surface: self.surface,
            config: self.config,
            renderer,
            egui: self.egui,
            applied_vsync: self.applied_vsync,
        }
    }
}

/// A renderer on `ctx` for `world`, drawing to a surface of `config`.
fn make_renderer(
    ctx: GpuContext,
    world: &mut World,
    shader_dir: Option<PathBuf>,
    config: &wgpu::SurfaceConfiguration,
) -> Result<Renderer> {
    let loader = ShaderLoader::new(shader_dir).with_pipeline_cache(pipeline_cache(&ctx));
    Renderer::new(
        ctx,
        world,
        loader,
        UVec2::new(config.width, config.height),
        config.format,
    )
    .context("creating the renderer")
}

/// The surface's frame latency: five swapchain images. The compositor keeps
/// the image on screen and may keep the next one until its own frame
/// (Wayland's buffer release); with three images the acquire then waited
/// for it, 15-21 ms, while the GPU ran dry. With four, gnome-shell's
/// garbage collection every 10 s (16-20 ms on the compositor's thread, no
/// buffer released) still used them all and stalled one frame a run 10-18
/// ms; the fifth lets the frames go on through it. The spare images add no
/// latency: [`FRAMES_AHEAD`] still bounds the frames in flight. Vulkan
/// only: wgpu caps Metal's latency at 2 (three drawables).
const SWAPCHAIN_LATENCY: u32 = 4;

/// Frames the CPU may run ahead of the GPU: at its start a frame waits
/// for the one this many frames back, as a three-image swapchain's
/// acquire did.
pub(crate) const FRAMES_AHEAD: usize = 3;

/// The app's pipeline cache in the OS cache directory, where the backend
/// has one.
pub(crate) fn pipeline_cache(ctx: &GpuContext) -> Option<Arc<DiskPipelineCache>> {
    let dirs = directories::ProjectDirs::from("", "", "Lithium")?;
    DiskPipelineCache::open(ctx, &dirs.cache_dir().join("pipelines"))
}

/// The present mode for a vsync setting.
pub(crate) fn present_mode(vsync: bool) -> wgpu::PresentMode {
    if vsync {
        wgpu::PresentMode::AutoVsync
    } else {
        wgpu::PresentMode::AutoNoVsync
    }
}

impl Gfx {
    /// Open the window and create the surface, GPU context, egui and the
    /// renderer (which uploads `world`).
    pub(crate) fn create(
        event_loop: &ActiveEventLoop,
        size: UVec2,
        vsync: bool,
        shader_dir: Option<PathBuf>,
        trace: lithium_render::context::TraceBackendChoice,
        world: &mut World,
    ) -> Result<Self> {
        let attrs = Window::default_attributes()
            .with_title(crate::game().name)
            .with_inner_size(PhysicalSize::new(size.x, size.y));
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .context("creating the window")?,
        );
        let instance = GpuContext::instance_for(None);
        let surface = instance
            .create_surface(window.clone())
            .context("creating the surface")?;
        let ctx = GpuContext::new(
            wgpu::InstanceDescriptor::new_without_display_handle(),
            Some((&instance, &surface)),
            trace,
        )
        .context("creating the GPU context")?;

        let inner = window.inner_size();
        let caps = surface.get_capabilities(&ctx.adapter);
        let mut config = surface
            .get_default_config(&ctx.adapter, inner.width.max(1), inner.height.max(1))
            .context("surface not supported by the adapter")?;
        // A non-sRGB UNORM format when offered: the composite pass encodes
        // sRGB itself, and egui-wgpu expects a non-sRGB target. Otherwise an
        // sRGB or float format, for which the composite pass writes linear
        // values (`present::composite_encodes_srgb`).
        if let Some(c) = choose_surface_format(&caps.formats) {
            if c.fallback {
                log::warn!(
                    "surface offers no non-sRGB UNORM format; using {:?} (offered {:?})",
                    c.format,
                    caps.formats
                );
            }
            config.format = c.format;
        }
        if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
            config.usage |= wgpu::TextureUsages::COPY_SRC; // F12 screenshots
        }
        config.present_mode = present_mode(vsync);
        config.desired_maximum_frame_latency = SWAPCHAIN_LATENCY;
        surface.configure(&ctx.device, &config);
        log::info!(
            "surface: {:?} {:?} {}x{}",
            config.format,
            config.present_mode,
            config.width,
            config.height
        );

        let egui_ctx = egui::Context::default();
        let max_tex = ctx.limits.max_texture_dimension_2d as usize;
        let state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            Some(max_tex),
        );
        let egui_renderer = egui_wgpu::Renderer::new(
            &ctx.device,
            config.format,
            egui_wgpu::RendererOptions::default(),
        );

        let renderer = make_renderer(ctx, world, shader_dir, &config)?;
        Ok(Self {
            applied_vsync: vsync,
            window,
            surface,
            config,
            renderer,
            egui: Egui {
                ctx: egui_ctx,
                state,
                renderer: egui_renderer,
                last: (Vec::new(), 1.0),
            },
        })
    }

    /// Make the renderer again for `world`, whose windows or pools changed
    /// size (the settings' Apply): the old one is dropped and the GPU left
    /// to free its memory before the new one allocates, so the change needs
    /// the memory of one size, not of both. On error (the new size does not
    /// fit this GPU) there is no renderer: the caller makes one for a size
    /// that fits or stops.
    pub(crate) fn remake_renderer(
        self,
        world: &mut World,
        shader_dir: Option<PathBuf>,
    ) -> (GfxShell, Result<Renderer>) {
        let Self {
            window,
            surface,
            config,
            renderer,
            egui,
            applied_vsync,
        } = self;
        let ctx = renderer.ctx().clone();
        drop(renderer);
        if let Err(e) = ctx.device.poll(wgpu::PollType::wait_indefinitely()) {
            log::warn!("device poll: {e}");
        }
        let shell = GfxShell {
            window,
            surface,
            config,
            egui,
            applied_vsync,
            ctx,
        };
        let made = shell.renderer(world, shader_dir);
        (shell, made)
    }

    /// Apply `config` to the surface (after a resize or vsync change) and
    /// resize the renderer's output.
    pub(crate) fn reconfigure(&mut self) {
        self.surface
            .configure(&self.renderer.ctx().device, &self.config);
        self.renderer
            .resize(UVec2::new(self.config.width, self.config.height));
    }
}

/// Run `ui` (the overlay windows and the brush preview) and draw it on top
/// of `view`.
pub(crate) fn paint_egui(
    gfx: &mut Gfx,
    view: &wgpu::TextureView,
    mut ui: impl FnMut(&egui::Context),
) {
    let egui = &mut gfx.egui;
    let raw = egui.state.take_egui_input(&gfx.window);
    let out = egui.ctx.run_ui(raw, |root| ui(root.ctx()));
    egui.state
        .handle_platform_output(&gfx.window, out.platform_output);
    egui.last = (
        egui.ctx.tessellate(out.shapes, out.pixels_per_point),
        out.pixels_per_point,
    );
    let ctx = gfx.renderer.ctx();
    let (device, queue) = (&ctx.device, &ctx.queue);
    for (id, deltas) in &out.textures_delta.set {
        for delta in deltas {
            egui.renderer.update_texture(device, queue, *id, delta);
        }
    }
    draw_egui(gfx, view);
    for id in &out.textures_delta.free {
        gfx.egui.renderer.free_texture(id);
    }
}

/// Draw the last painted GUI again on top of `view` (a frame drawn while
/// a long step holds the world runs no GUI; its input waits).
pub(crate) fn repaint_egui(gfx: &mut Gfx, view: &wgpu::TextureView) {
    draw_egui(gfx, view);
}

/// Draw [`Egui::last`] on top of `view`.
fn draw_egui(gfx: &mut Gfx, view: &wgpu::TextureView) {
    let egui = &mut gfx.egui;
    let (jobs, pixels_per_point) = (&egui.last.0, egui.last.1);
    let ctx = gfx.renderer.ctx();
    let (device, queue) = (&ctx.device, &ctx.queue);
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [gfx.config.width, gfx.config.height],
        pixels_per_point,
    };
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("egui"),
    });
    let extra = egui
        .renderer
        .update_buffers(device, queue, &mut encoder, jobs, &screen);
    {
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime();
        egui.renderer.render(&mut pass, jobs, &screen);
    }
    queue.submit(extra.into_iter().chain([encoder.finish()]));
}

/// Write the swapchain texture (before the overlay is drawn) to
/// `screenshots/<unix millis>.png`.
pub(crate) fn save_screenshot(renderer: &Renderer, texture: &wgpu::Texture) {
    let ctx = renderer.ctx();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = PathBuf::from("screenshots").join(format!("{stamp}.png"));
    let result = read_texture_rgba8(&ctx.device, &ctx.queue, texture)
        .and_then(|rgba| write_png(&path, UVec2::new(texture.width(), texture.height()), &rgba));
    match result {
        Ok(()) => log::info!("screenshot written to {}", path.display()),
        Err(e) => log::error!("screenshot failed (surface may lack COPY_SRC): {e}"),
    }
}
