//! The renderer's upscaler API (`crate::upscale`): registering a game's
//! backend, asking what runs here, and the frame's choice.

use super::Renderer;
use crate::upscale::{Availability, UpscaleBackend, Upscaler};

impl Renderer {
    /// Add a game's upscaler backend; select it with the returned
    /// [`Upscaler::Custom`] in [`crate::RenderSettings::upscaler`]
    /// (`docs/systems/extending.md` "Upscalers").
    pub fn register_upscaler(&mut self, backend: Box<dyn UpscaleBackend>) -> Upscaler {
        Upscaler::Custom(self.upscale.register(backend))
    }

    /// Whether upscaler `u` runs on this device, and why not (creates its
    /// backend on first ask: DLSS initialises NGX).
    pub fn upscaler_availability(&mut self, u: Upscaler) -> Availability {
        self.upscale.availability(&self.ctx, &self.loader, u)
    }

    /// The upscaler a frame asking for `wanted` runs: `wanted` if it can
    /// run here, else the engine's TAA (logged once by the stage).
    pub(super) fn effective_upscaler(&mut self, wanted: Upscaler) -> Upscaler {
        if wanted == Upscaler::Taau || self.upscaler_availability(wanted).ready() {
            wanted
        } else {
            Upscaler::Taau
        }
    }
}
