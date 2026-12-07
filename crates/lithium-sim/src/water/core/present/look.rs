//! How the core's moving water is drawn (`docs/systems/water.md`): the
//! foam threshold and the foam drop. Presentation only: the drawing and
//! the presentation events read it, while the simulation never does, so
//! no state or settings hash sees it.

/// The moving water's drawing choices (see the module docs);
/// a game or the A/B panel sets it through
/// `Simulation::set_water_draw_look`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovingWaterLook {
    /// A span foams (and throws fast-surface spray) at this speed, m/s;
    /// `None`: the liquid's `foam_threshold`. A liquid without foam has
    /// none either way.
    pub foam_speed_m_s: Option<f32>,
    /// Drop of the surface from a span to a neighbouring span it shares a
    /// face with at which both foam, fill units ([`crate::water::FILL`] a voxel).
    pub foam_drop: i32,
}

impl Default for MovingWaterLook {
    fn default() -> Self {
        Self {
            foam_speed_m_s: None,
            foam_drop: super::FOAM_DROP as i32,
        }
    }
}

impl MovingWaterLook {
    /// The foam threshold squared, (m/s)^2, given the liquid's
    /// `liquid_speed2` (0: the liquid never foams, and then neither does
    /// the drawing).
    pub fn foam_speed2(&self, liquid_speed2: f32) -> f32 {
        match self.foam_speed_m_s {
            Some(v) if liquid_speed2 > 0.0 => (v * v).max(f32::MIN_POSITIVE),
            _ => liquid_speed2,
        }
    }

    /// [`MovingWaterLook::foam_drop`], at least one fill unit.
    pub(crate) fn foam_drop(&self) -> i64 {
        self.foam_drop.max(1) as i64
    }
}
