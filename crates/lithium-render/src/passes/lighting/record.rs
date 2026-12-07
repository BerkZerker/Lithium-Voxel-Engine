//! Recording the lighting pass: the direct, sun queue, bounce and deferred
//! dispatches of one frame, and the pass's other entries (`cache_update`,
//! `specular`, `ao`) dispatched by their own passes.

use super::LightingPass;
use super::defer::DeferPipelines;
use crate::passes::{TraceBackend, WORKGROUP, WorldGroups, dispatch_size, opaque_index};
use crate::settings::gi_interleave;

impl LightingPass {
    /// Dispatch the radiance cache's samples (entry `cache_update`, an
    /// indirect dispatch with the arguments in `args`) into `pass` (groups
    /// 0 and 1 already set, group 0 to `world.compute`, which it is again
    /// afterwards); `variant` selects the tracing variant
    /// (`passes::variant`).
    pub fn record_cache_update(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        world: WorldGroups<'_>,
        sky: &wgpu::BindGroup,
        variant: usize,
        args: &wgpu::Buffer,
    ) {
        let rq = self.backend == TraceBackend::RayQuery;
        if rq {
            pass.set_bind_group(0, world.of(self.backend), &[]);
        }
        pass.set_pipeline(&self.cache_update[variant]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.dispatch_workgroups_indirect(args, 0);
        if rq {
            pass.set_bind_group(0, world.compute, &[]);
        }
    }

    /// Dispatch entry `specular` into `pass` (groups 0 and 1 already
    /// set, group 0 to `world.compute`, which it is again afterwards) with
    /// the indirect arguments in `args`; `variant` selects the tracing
    /// variant.
    pub fn record_specular(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        world: WorldGroups<'_>,
        sky: &wgpu::BindGroup,
        variant: usize,
        args: &wgpu::Buffer,
    ) {
        let rq = self.backend == TraceBackend::RayQuery;
        if rq {
            pass.set_bind_group(0, world.of(self.backend), &[]);
        }
        let pipeline = match self.moving_water && variant & 2 != 0 {
            true => &self.specular_water[opaque_index(variant)],
            false => &self.specular[variant],
        };
        pass.set_pipeline(pipeline);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass.dispatch_workgroups_indirect(args, 0);
        if rq {
            pass.set_bind_group(0, world.compute, &[]);
        }
    }

    /// Dispatch entry `ao` over `size` pixels into `pass` (groups 0 and 1
    /// already set, group 0 to `world.compute`, which it is again
    /// afterwards); `variant` selects the tracing variant.
    pub fn record_ao(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        world: WorldGroups<'_>,
        sky: &wgpu::BindGroup,
        variant: usize,
        size: glam::UVec2,
    ) {
        let rq = self.backend == TraceBackend::RayQuery;
        if rq {
            pass.set_bind_group(0, world.of(self.backend), &[]);
        }
        pass.set_pipeline(&self.ao[variant]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        let (x, y) = dispatch_size(size);
        pass.dispatch_workgroups(x, y, 1);
        if rq {
            pass.set_bind_group(0, world.compute, &[]);
        }
    }

    /// Record the pass: the direct dispatch over every pixel and the
    /// `main_sun` dispatch over the sun rays it queued, and with `gi` the
    /// bounce dispatch over blocks of `interleave` pixels, over half the
    /// pixels with `checkerboard`; `variant` selects the tracing variant
    /// (`passes::variant`). With translucent voxels (its translucent bit)
    /// `main`, and with `gi_rays` 1 `bounce`, defer the pixels that need
    /// the crossing walk to the `deferred` dispatch after them
    /// (the `defer` module). With `split` (split timing) the bounce dispatch gets a
    /// compute pass of its own with `split.inner`'s timestamps and the
    /// deferred dispatch the last one, `timestamps` holds only the begin
    /// and `split.end` the end of the whole pass. With `full` (lighting
    /// below the internal resolution, the sun at it) `main_full` lights
    /// the internal pixels' sun after `main_sun`.
    #[allow(clippy::too_many_arguments)] // reason: mirrors the other passes plus the GI switches
    pub fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        size: glam::UVec2,
        gi: bool,
        interleave: u32,
        gi_rays: u32,
        variant: usize,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
        split: Option<SplitWrites<'_>>,
        full: Option<FullDirect<'_>>,
    ) {
        let defer = self.defer.as_ref().filter(|_| variant & 2 != 0);
        let defer_bounce = defer.filter(|_| gi && gi_rays == 1);
        self.queue.clear(encoder);
        let mut pass = self.begin(encoder, "lighting", world, frame, sky, timestamps);
        let (x, y) = dispatch_size(size);
        pass.set_pipeline(match defer {
            Some(d) => &d.main[opaque_index(variant)],
            None => &self.direct[variant],
        });
        pass.dispatch_workgroups(x, y, 1);
        pass.set_pipeline(match defer {
            Some(d) => &d.main_sun[opaque_index(variant)],
            None => &self.main_sun[variant],
        });
        pass.set_bind_group(2, &self.sun_group, &[]);
        pass.dispatch_workgroups_indirect(self.queue.sun_args(), 0);
        if let (Some(f), Some(group)) = (full, &self.full_group) {
            pass.set_pipeline(&self.main_full[variant]);
            pass.set_bind_group(1, f.frame, &[]);
            pass.set_bind_group(2, group, &[]);
            let (x, y) = dispatch_size(f.size);
            pass.dispatch_workgroups(x, y, 1);
            pass.set_bind_group(1, frame, &[]);
        }
        pass.set_bind_group(2, &self.bind_group, &[]);
        let Some(split) = split else {
            if gi {
                self.dispatch_bounce(&mut pass, size, interleave, variant, gi_rays, defer_bounce);
            }
            if let Some(d) = defer {
                self.dispatch_deferred(&mut pass, d, opaque_index(variant));
            }
            return;
        };
        drop(pass);
        let mut pass = self.begin(encoder, "lighting bounce", world, frame, sky, split.inner);
        if gi {
            self.dispatch_bounce(&mut pass, size, interleave, variant, gi_rays, defer_bounce);
        }
        drop(pass);
        let mut pass = self.begin(encoder, "lighting end", world, frame, sky, split.end);
        if let Some(d) = defer {
            self.dispatch_deferred(&mut pass, d, opaque_index(variant));
        }
    }

    /// A compute pass with this pass's four bind groups set.
    fn begin<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        label: &str,
        world: WorldGroups<'_>,
        frame: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        timestamps: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) -> wgpu::ComputePass<'e> {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: timestamps,
        });
        pass.set_bind_group(0, world.of(self.backend), &[]);
        pass.set_bind_group(1, frame, &[]);
        pass.set_bind_group(2, &self.bind_group, &[]);
        pass.set_bind_group(3, sky, &[]);
        pass
    }

    /// The indirect dispatch of the `deferred` entry (opaque index `k`)
    /// over both queues, or on Metal of `deferred_direct` and
    /// `deferred_bounce` over the same arguments.
    fn dispatch_deferred(&self, pass: &mut wgpu::ComputePass<'_>, d: &DeferPipelines, k: usize) {
        pass.set_bind_group(2, &self.deferred_group, &[]);
        let first = match self.moving_water {
            true => &d.deferred_water[k],
            false => &d.deferred[k],
        };
        pass.set_pipeline(first);
        pass.dispatch_workgroups_indirect(self.queue.args(), 0);
        if let Some(bounce) = &d.deferred_bounce {
            pass.set_pipeline(&bounce[k]);
            pass.dispatch_workgroups_indirect(self.queue.args(), 0);
        }
        pass.set_bind_group(2, &self.bind_group, &[]);
    }

    /// The bounce dispatch of `gi_rays` rays per pixel over blocks of
    /// `interleave` pixels of the traced `size`, deferring with `defer`
    /// (one ray only).
    #[allow(clippy::too_many_arguments)] // reason: the record arguments the bounce needs
    fn dispatch_bounce(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        size: glam::UVec2,
        interleave: u32,
        variant: usize,
        gi_rays: u32,
        defer: Option<&DeferPipelines>,
    ) {
        let block = match gi_interleave(interleave) {
            1 => glam::UVec2::ONE,
            2 => glam::UVec2::new(2, 1),
            _ => glam::UVec2::splat(2),
        };
        let blocks = (size + block - glam::UVec2::ONE) / block;
        pass.set_pipeline(match defer {
            Some(d) => &d.bounce[opaque_index(variant)],
            None if gi_rays == 1 => &self.bounce[variant],
            None => &self.bounce_multi[variant],
        });
        pass.dispatch_workgroups(
            blocks.x.div_ceil(WORKGROUP),
            blocks.y.div_ceil(WORKGROUP),
            1,
        );
    }
}

/// The internal resolution's side of `main_full`: its frame group and
/// size.
#[derive(Clone, Copy, Debug)]
pub struct FullDirect<'a> {
    /// The internal frame group.
    pub frame: &'a wgpu::BindGroup,
    /// The internal size.
    pub size: glam::UVec2,
}

/// Timestamp writes of a pass split for timing ([`crate::timing::GpuTimer::set_split`]):
/// the sub-pass's own pair, and the end of the whole pass (whose begin
/// the first part writes).
#[derive(Debug)]
pub struct SplitWrites<'a> {
    /// The sub-pass's begin and end.
    pub inner: Option<wgpu::ComputePassTimestampWrites<'a>>,
    /// The end of the whole pass (the last compute pass: the deferred
    /// dispatch, or empty).
    pub end: Option<wgpu::ComputePassTimestampWrites<'a>>,
}
