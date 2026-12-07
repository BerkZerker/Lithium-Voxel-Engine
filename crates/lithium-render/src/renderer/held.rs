//! Frames drawn while a long step holds the world
//! ([`Renderer::render_held`], ARCHITECTURE §9): the GPU mirror as the
//! last frame left it, with what a frame reads of the CPU world kept from
//! that frame.

use glam::{DVec3, UVec3};
use lithium_core::World;
use lithium_core::wind::PrevailingWind;

use super::{RenderTarget, Renderer};
use crate::camera::Camera;
use crate::settings::RenderSettings;

/// What the last frame drawn with the world read of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct HeldWorld {
    pub(super) origin: DVec3,
    pub(super) sway_dims: [UVec3; 2],
    pub(super) hour: f64,
    pub(super) wind: PrevailingWind,
    pub(super) view_m: f32,
    /// The camera's: the water above it, no level loaded there, the sky
    /// its surroundings see, cover towards the sun.
    pub(super) water_depth: f32,
    pub(super) unknown: bool,
    pub(super) aerial_open: f32,
    pub(super) covered: bool,
    /// The world's levels (the waves' maps cover the first of them).
    pub(super) levels: usize,
}

impl Renderer {
    /// The world is about to go to the simulation thread: keep the
    /// palette the frames drawn without it read (the rest comes from the
    /// last frame).
    pub fn hold_world(&mut self, world: &World) {
        if self.held_materials != world.materials {
            self.held_materials.clone_from(&world.materials);
        }
    }

    /// Draw a frame without the world (a long step holds it):
    /// no upload, the world's inputs of the last frame drawn with it, the
    /// camera and settings of this one. Does nothing before a first frame
    /// with the world.
    pub fn render_held(
        &mut self,
        camera: &Camera,
        settings: &RenderSettings,
        target: RenderTarget<'_>,
    ) {
        if self.held.is_some() {
            self.draw(None, camera, settings, target);
        }
    }
}
