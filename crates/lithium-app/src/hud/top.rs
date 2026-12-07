//! The top line: time of day with the sun or the moon, walking or flying,
//! and the biome under the camera, centred at the top on one translucent
//! strip; status messages fade in under it (toasts). Health and air join
//! the line when the player entity has them. While the renderer warns about
//! memory (too far a view for the machine, or out of GPU memory), the
//! warning stays under the strip.

use std::fmt::Write as _;
use std::time::Instant;

use egui::{Color32, Id, LayerId, Order, Pos2, Rect, Vec2};
use glam::DVec3;
use lithium_core::World;
use lithium_core::sky::SkySettings;
use lithium_gen::GeneratorPipeline;

use super::{Hud, TOAST, fade};
use crate::menu::layout;
use crate::menu::voxel::{self, Look, Part, State};

/// The biome is looked up again when the camera has moved this far
/// (metres, horizontally).
const BIOME_REFRESH_M: f64 = 4.0;
/// Text size of the top line (points).
const LINE_PT: f32 = 15.0;
/// Text size of the toast (points).
const TOAST_PT: f32 = 13.0;

/// What the top line reads.
pub(crate) struct TopInputs<'a> {
    /// Time of day.
    pub world: &'a World,
    /// The sun's path (sun or moon).
    pub sky: &'a SkySettings,
    /// The biome lookup.
    pub generator: &'a GeneratorPipeline,
    /// The camera position.
    pub camera: DVec3,
    /// Walking (true) or flying.
    pub walking: bool,
    /// The renderer's memory warning (`RendererStats::memory_warning`).
    pub memory: Option<lithium_render::memory::MemoryWarning>,
}

/// The strip's fill: the panels' flat translucent dark (no chrome); the
/// default of `ui.toml`'s `hud_panel`, and the performance overlay's (a
/// dev overlay, unthemed).
pub(super) const PANEL: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 150);
/// Text on panels (`hud_text`'s default, the performance overlay's).
pub(super) const TEXT: Color32 = Color32::from_rgb(235, 235, 230);
/// The memory warning's text.
const WARNING: Color32 = Color32::from_rgb(255, 196, 64);

/// Draw the top line and the toast.
/// `tool` is the building tool's line (empty while it is off).
pub(super) fn ui(ctx: &egui::Context, hud: &mut Hud, t: &TopInputs<'_>, tool: &str, now: Instant) {
    refresh_biome(hud, t);
    let s = &mut hud.scratch;
    s.clear();
    let hour = t.world.clock.hour();
    let minutes = (hour * 60.0).round() as u32 % (24 * 60);
    let up = t.sky.sun.sun_dir(hour as f32).y > 0.0;
    let _ = write!(
        s,
        "{:02}:{:02} {}",
        minutes / 60,
        minutes % 60,
        if up { "sun" } else { "moon" }
    );
    let _ = write!(s, "   ·   {}", if t.walking { "walking" } else { "flying" });
    if let Some((_, name)) = &hud.biome {
        let _ = write!(s, "   ·   {name}");
    }
    if !tool.is_empty() {
        let _ = write!(s, "   ·   {tool}");
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Background, Id::new("hud-top")));
    let centre_x = ctx.viewport_rect().center().x;
    let theme = hud.theme.clone();
    let k = theme.scale;
    let top = ctx.viewport_rect().top() + theme.gap;
    // A strip one control high, as wide as its text needs.
    let strip_at = |y: f32, w: f32| {
        let w = layout::units(&theme, w + 2.0 * (theme.inset + theme.unit));
        Rect::from_min_size(
            Pos2::new(centre_x - w * 0.5, y),
            Vec2::new(w, theme.control_h),
        )
    };
    let text = theme.hud.text;
    let font = |pt: f32| theme.font(pt * k);
    let strip = |rect, alpha| {
        voxel::draw(
            &painter,
            &theme,
            rect,
            Look {
                part: Part::Strip,
                state: State::default(),
                alpha,
            },
        );
    };
    let galley = painter.layout_no_wrap(s.clone(), font(LINE_PT), text);
    let rect = strip_at(top, galley.size().x);
    strip(rect, 1.0);
    painter.galley(rect.center() - galley.size() * 0.5, galley, text);
    let mut below = rect.bottom() + theme.gap;
    if let Some(w) = t.memory {
        let galley = painter.layout_no_wrap(w.to_string(), font(TOAST_PT), WARNING);
        let r = strip_at(below, galley.size().x);
        strip(r, 1.0);
        painter.galley(r.center() - galley.size() * 0.5, galley, WARNING);
        below = r.bottom() + theme.gap;
    }
    let alpha = fade(hud.toast_at, TOAST, now);
    if alpha > 0.0 && !hud.toast.is_empty() {
        let galley = painter.layout_no_wrap(
            hud.toast.clone(),
            font(TOAST_PT),
            text.gamma_multiply(alpha),
        );
        let r = strip_at(below, galley.size().x);
        strip(r, alpha);
        painter.galley(r.center() - galley.size() * 0.5, galley, text);
    }
}

/// Look the biome up again when the camera moved [`BIOME_REFRESH_M`].
fn refresh_biome(hud: &mut Hud, t: &TopInputs<'_>) {
    let moved = hud.biome.as_ref().is_none_or(|(at, _)| {
        let d = *at - t.camera;
        d.x * d.x + d.z * d.z > BIOME_REFRESH_M * BIOME_REFRESH_M
    });
    if !moved {
        return;
    }
    let terrain = t.generator.terrain();
    let Some(table) = terrain.biomes.as_deref() else {
        hud.biome = None;
        return;
    };
    let (x, z) = (t.camera.x as f32, t.camera.z as f32);
    let ground = t.generator.surface_at(x, z).ground;
    let mix = table.at(&terrain.fields, x, z, ground);
    let i = if mix.w < 0.5 { mix.a } else { mix.b };
    let name = table
        .biomes
        .get(i as usize)
        .map_or_else(String::new, |b| b.name.replace('_', " "));
    hud.biome = Some((t.camera, name));
}
