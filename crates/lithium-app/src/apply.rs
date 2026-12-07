//! The settings menu's Apply (docs/systems/settings.md): the streaming
//! knobs change in the running world; a view distance, window or simulation
//! distance needs windows and pools of another size, so the world is
//! reloaded at it (`Scene::resize_world`). And the settings that size the
//! render targets, which go back to the last ones that fitted when the GPU
//! runs out of memory ([`Targets`]).

use lithium_render::RenderSettings;
use lithium_render::upscale::Upscaler;

use crate::scene::Scene;
use crate::settings::MachineSettings;

/// Take the knobs of `new` that need no reload in `scene` (and its GPU
/// mirror, when there is one): the upload budgets, the streaming worker
/// count and the edited store's cap.
pub(crate) fn apply_live(
    scene: &mut Scene,
    gpu: Option<&mut lithium_render::GpuWorld>,
    old: &MachineSettings,
    new: &MachineSettings,
) {
    let (was, now) = (&old.streaming, &new.streaming);
    if let Some(gw) = gpu {
        gw.budget_bytes = new.upload_budget_bytes();
        gw.budget_ms = new.upload_budget_ms();
    }
    if was.worker_threads != now.worker_threads {
        scene
            .streamer
            .set_worker_threads(now.worker_threads as usize);
    }
    scene.world.config.edited_store_cap_bytes = new.world_config_edited_cap();
}

/// Whether going from `old` to `new` changes the size of the world's
/// windows or pools: the world is reloaded then.
pub(crate) fn needs_reload(old: &MachineSettings, new: &MachineSettings) -> bool {
    let size = |m: &MachineSettings| {
        (
            m.view.levels.clone(),
            m.view.window,
            m.view.sim_distance_m,
            m.streaming.brick_pool_capacity,
            m.streaming.chunk_pool_capacity,
        )
    };
    size(old) != size(new)
}

/// The draw-time settings that size the render targets: the resolution,
/// the lighting resolution and the upscaler.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Targets {
    resolution_scale: f32,
    lighting_scale: f32,
    lighting_checker: bool,
    taa: bool,
    upscaler: Upscaler,
}

impl Targets {
    /// Those of `s`.
    pub(crate) fn of(s: &RenderSettings) -> Self {
        Self {
            resolution_scale: s.resolution_scale,
            lighting_scale: s.lighting_scale,
            lighting_checker: s.lighting_checker,
            taa: s.taa,
            upscaler: s.upscaler,
        }
    }

    fn apply(self, s: &mut RenderSettings) {
        s.resolution_scale = self.resolution_scale;
        s.lighting_scale = self.lighting_scale;
        s.lighting_checker = self.lighting_checker;
        s.taa = self.taa;
        s.upscaler = self.upscaler;
    }
}

/// After a frame drawn with `render`: one that fitted makes its target
/// settings the last good ones; one that ran out of GPU memory
/// (`RendererStats::out_of_memory`) puts the last good ones back into
/// `render`, if they differ (a resolution or upscaler just picked did not
/// fit). Whether it put them back. Nothing to go back to (the window
/// grew, or other programs took the memory): the renderer keeps skipping
/// frames and its warning stands.
pub(crate) fn check_targets(
    good: &mut Option<Targets>,
    render: &mut RenderSettings,
    out_of_memory: bool,
) -> bool {
    let now = Targets::of(render);
    if !out_of_memory {
        *good = Some(now);
        return false;
    }
    match *good {
        Some(g) if g != now => {
            g.apply(render);
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ViewSettings;

    #[test]
    fn target_settings_that_do_not_fit_go_back_to_the_last_that_did() {
        let mut good = None;
        let mut r = RenderSettings {
            resolution_scale: 0.5,
            ..Default::default()
        };
        // Out of memory with nothing known to fit: nothing to go back to.
        assert!(!check_targets(&mut good, &mut r, true));
        assert_eq!((good, r.resolution_scale), (None, 0.5));
        assert!(!check_targets(&mut good, &mut r, false));
        // A larger resolution and another upscaler that do not fit.
        r.resolution_scale = 1.0;
        r.upscaler = Upscaler::Fsr1;
        r.gi_rays += 1;
        assert!(check_targets(&mut good, &mut r, true));
        assert_eq!((r.resolution_scale, r.upscaler), (0.5, Upscaler::Taau));
        assert_eq!(
            r.gi_rays,
            RenderSettings::default().gi_rays + 1,
            "the rest stays"
        );
        // Still out of memory at the good settings (the window grew):
        // they stay.
        assert!(!check_targets(&mut good, &mut r, true));
        assert_eq!(good, Some(Targets::of(&r)));
        // A change that fits becomes the one to go back to.
        r.resolution_scale = 0.75;
        assert!(!check_targets(&mut good, &mut r, false));
        assert_eq!(good, Some(Targets::of(&r)));
    }

    #[test]
    fn only_a_change_of_world_size_needs_a_reload() {
        let old = MachineSettings::default();
        let mut new = old.clone();
        new.streaming.upload_budget_mib += 8;
        new.render.gi_rays += 1;
        assert!(!needs_reload(&old, &new));
        new.view.sim_distance_m += 32;
        assert!(needs_reload(&old, &new));
        let mut levels = old.clone();
        levels.view = ViewSettings::with_level_count(old.view.levels.len() - 1);
        assert!(needs_reload(&old, &levels));
    }
}
