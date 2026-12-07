//! The water's look choices the A/B panel tweaks live
//! (`docs/systems/settings.md` "A/B panel"): the GPU spray, the white
//! rings, the falls and the moving water's drawing. The scene owns one
//! [`WaterLive`], started from the water flags; every frame
//! `crate::water::present` copies it into the renderer's looks and the
//! simulation's drawing (presentation only: none of it reaches the
//! simulation's state or its settings hash). The fields are in
//! `ab/water_fields.rs`.

use lithium_render::Renderer;
use lithium_render::passes::spray::water::{
    WATER_SPRAY_CAP, WATER_SPRAY_MAX, WATER_SPRAY_MIN, WaterSprayLook,
};
use lithium_render::water::WaterSurfaceLook;
use lithium_sim::Simulation;
use lithium_sim::water::{FILL, MovingWaterLook};

/// The water's live look (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterLive {
    /// The GPU spray's look, its rates at density 1.
    pub spray: WaterSprayLook,
    /// One multiplier over the spray's arc, landing, impact and fast
    /// rates.
    pub spray_density: f32,
    /// The white rings' and the falls' look.
    pub surface: WaterSurfaceLook,
    /// A span foams at this speed, m/s (`None`: the liquid's).
    pub foam_speed_m_s: Option<f32>,
    /// Surface drop to a neighbour at which both foam, voxels.
    pub foam_drop_voxels: f32,
    /// The running liquid's foam threshold, m/s (read from the
    /// simulation each frame; 0: it never foams).
    pub liquid_foam_m_s: f32,
}

impl WaterLive {
    /// The look the water flags start with.
    pub(crate) fn from_args(args: &crate::water::WaterArgs) -> Self {
        let draw = MovingWaterLook::default();
        Self {
            spray: WaterSprayLook {
                enabled: args.water_spray,
                cap: args
                    .water_spray_cap
                    .unwrap_or(WATER_SPRAY_CAP)
                    .clamp(WATER_SPRAY_MIN, WATER_SPRAY_MAX),
                ..WaterSprayLook::default()
            },
            spray_density: 1.0,
            surface: WaterSurfaceLook::default(),
            foam_speed_m_s: draw.foam_speed_m_s,
            foam_drop_voxels: draw.foam_drop as f32 / FILL as f32,
            liquid_foam_m_s: 2.0,
        }
    }

    /// The spray's look with the density applied.
    pub fn spray_look(&self) -> WaterSprayLook {
        let d = self.spray_density.max(0.0);
        WaterSprayLook {
            arc_rate: self.spray.arc_rate * d,
            landing_rate: self.spray.landing_rate * d,
            impact_per_voxel: self.spray.impact_per_voxel * d,
            fast_rate: self.spray.fast_rate * d,
            ..self.spray
        }
    }

    /// The surface look.
    pub fn surface_look(&self) -> WaterSurfaceLook {
        self.surface
    }

    /// The simulation's moving-water drawing.
    pub fn draw_look(&self) -> MovingWaterLook {
        let fill = FILL as f32;
        MovingWaterLook {
            foam_speed_m_s: self.foam_speed_m_s,
            foam_drop: (self.foam_drop_voxels * fill).round() as i32,
        }
    }

    /// Hand the looks to `renderer`.
    pub(crate) fn write_renderer(&self, renderer: &mut Renderer) {
        *renderer.water_spray_look() = self.spray_look();
        *renderer.water_surface_look() = self.surface_look();
    }

    /// Hand the drawing to `sim` and read back what the panel shows of
    /// it (the liquid's foam threshold).
    pub(crate) fn sync_sim(&mut self, sim: &mut Simulation) {
        sim.set_water_draw_look(self.draw_look());
        self.liquid_foam_m_s = sim.water().foam_speed_m_s();
    }
}
