//! The light pages' upkeep and samples in the frame's recording (split from
//! `frame.rs`): the timed pass "cache", and with split timing
//! `cache_update` and the emitters' samples in a pass of their own inside
//! it.

use super::Renderer;
use crate::passes::WorldGroups;
use crate::timing::pass;

impl Renderer {
    /// Build and queue the pages, trace their samples (`cache_update`,
    /// then `cache_emissive` while `emissive` lights run) and fold them
    /// in; an empty timed pass while the pages are off (`cache_on`).
    #[allow(clippy::too_many_arguments)] // the frame's groups and switches
    pub(super) fn record_light_pages(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        worlds: WorldGroups<'_>,
        fbl: &wgpu::BindGroup,
        sky: &wgpu::BindGroup,
        variant: usize,
        parity: usize,
        emissive: bool,
        cache_on: bool,
    ) {
        let t = &self.timer;
        let wb = worlds.compute;
        if cache_on && t.split() {
            let inner = t.compute_writes(pass::CACHE_UPDATE);
            let end = t.bracket_writes(pass::CACHE, false);
            let parts: [(&str, Option<wgpu::ComputePassTimestampWrites<'_>>); 3] = [
                ("cache", t.bracket_writes(pass::CACHE, true)),
                ("cache update", inner),
                ("cache apply", end),
            ];
            for (i, (label, writes)) in parts.into_iter().enumerate() {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(label),
                    timestamp_writes: writes,
                });
                pass.set_bind_group(0, wb, &[]);
                pass.set_bind_group(1, fbl, &[]);
                match i {
                    0 => self.cache.record_compact(&mut pass),
                    1 => {
                        self.record_page_samples(&mut pass, worlds, sky, variant, parity, emissive)
                    }
                    _ => self.cache.record_apply(&mut pass),
                }
            }
            return;
        }
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cache"),
            timestamp_writes: t.compute_writes(pass::CACHE),
        });
        if cache_on {
            pass.set_bind_group(0, wb, &[]);
            pass.set_bind_group(1, fbl, &[]);
            self.cache.record_compact(&mut pass);
            self.record_page_samples(&mut pass, worlds, sky, variant, parity, emissive);
            self.cache.record_apply(&mut pass);
        }
    }

    /// The queued page samples: their bounce rays, then their emitter
    /// sample while `emissive` lights run.
    fn record_page_samples(
        &self,
        pass: &mut wgpu::ComputePass<'_>,
        worlds: WorldGroups<'_>,
        sky: &wgpu::BindGroup,
        variant: usize,
        parity: usize,
        emissive: bool,
    ) {
        self.cache
            .record_update(pass, worlds, &self.lighting, sky, variant);
        if emissive {
            let args = self.cache.dispatch_args();
            self.emissive
                .record_cache(pass, worlds, parity, variant, args);
        }
    }
}
