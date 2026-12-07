//! The held view's inputs ([`Renderer::set_view_models`],
//! [`Renderer::set_view_model_frame`]; `docs/systems/view-model.md`).

use super::Renderer;
use crate::view_model::{ViewModelFrame, ViewModelShape};

impl Renderer {
    /// Upload the held view's shapes (once, at load; a later call
    /// replaces them). Draws name them by index. Presentation only: the
    /// shapes are no world objects and never reach the world mirror.
    pub fn set_view_models(&mut self, shapes: &[ViewModelShape]) {
        self.view_model
            .set_shapes(&self.ctx.device, &self.ctx.queue, shapes);
    }

    /// What the held view draws in the following frames: posed shapes over
    /// the composited frame. [`ViewModelFrame::default`] draws nothing and
    /// records no pass, so those frames are the bytes of a renderer
    /// without the held view.
    pub fn set_view_model_frame(&mut self, frame: ViewModelFrame) {
        self.view_model.set_frame(frame);
    }
}
