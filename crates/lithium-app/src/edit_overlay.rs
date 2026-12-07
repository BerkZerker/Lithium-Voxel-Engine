//! Editing UI: the brush panel (pick info, brush, history, save/load) and
//! the brush preview drawn with egui's painter over the image (no shader
//! involvement; ARCHITECTURE §9 "Editing").

use egui::{Color32, Pos2, Stroke};
use glam::{Vec3, Vec4Swizzles};
use lithium_core::consts::VOXELS_PER_METER;
use lithium_core::destruct::{MAX_FORCE, MAX_REACH_M};
use lithium_core::stats::MIB;
use lithium_core::{Edit, MaterialRegistry, World};
use lithium_render::Camera;
use lithium_stream::StreamerStats;

use crate::brush::{BrushShape, EditMode, MAX_RADIUS, MIN_FORCE, MIN_RADIUS};
use crate::editing::EditTool;

/// Segments of a preview circle.
const CIRCLE_SEGMENTS: usize = 48;

/// Buttons pressed in the panel this frame (the app performs them).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PanelActions {
    /// Undo pressed.
    pub undo: bool,
    /// Redo pressed.
    pub redo: bool,
    /// Save pressed.
    pub save: bool,
    /// Load pressed.
    pub load: bool,
}

/// What the panel shows besides the tool.
pub(crate) struct PanelInputs<'a> {
    /// The world (palette, edited chunk counts).
    pub world: &'a World,
    /// Streaming statistics (restored chunk count).
    pub stream: &'a StreamerStats,
    /// Walking (true) or flying.
    pub walking: bool,
    /// Save file path shown next to the buttons.
    pub save_path: &'a str,
}

/// sRGB colour of a palette entry, for swatches and the preview.
pub(crate) fn material_color(palette: &MaterialRegistry, id: u8) -> Color32 {
    srgb(palette.get(id).albedo)
}

/// A linear RGB colour as an opaque sRGB [`Color32`].
pub(crate) fn srgb(a: [f32; 3]) -> Color32 {
    let enc = |c: f32| {
        let s = if c <= 0.003_130_8 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    Color32::from_rgb(enc(a[0]), enc(a[1]), enc(a[2]))
}

/// The editing panel. Brush settings are changed in place; buttons are
/// returned as actions.
pub(crate) fn panel(
    ctx: &egui::Context,
    tool: &mut EditTool,
    inputs: &PanelInputs<'_>,
) -> PanelActions {
    let mut actions = PanelActions::default();
    let palette = &inputs.world.materials;
    egui::Window::new("Editing")
        .default_pos([ctx.viewport_rect().right() - 300.0, 12.0])
        .default_width(280.0)
        .resizable(false)
        .show(ctx, |ui| {
            ui.label(format!(
                "mode: {} (F)",
                if inputs.walking { "walk" } else { "fly" }
            ));
            match &tool.pick {
                Some(p) => {
                    ui.label(format!(
                        "pick {:.2} {:.2} {:.2}  {:.1} m",
                        p.point.x, p.point.y, p.point.z, p.hit.t
                    ));
                    ui.label(format!(
                        "  normal {}  {}  (L{})",
                        p.hit.normal,
                        palette.name(p.hit.material).unwrap_or("?"),
                        p.hit.level
                    ));
                }
                None => {
                    ui.label("pick: nothing within reach");
                }
            }
            if let Some(p) = &tool.pick {
                ui.label(crate::build_overlay::inspector_line(inputs.world, p));
            }
            ui.separator();

            crate::build_overlay::panel_section(ui, &mut tool.build, inputs.world);
            ui.separator();

            break_section(ui, tool);
            ui.separator();

            let b = &mut tool.brush;
            ui.horizontal(|ui| {
                ui.label("shape (Q)");
                for s in BrushShape::ALL {
                    ui.selectable_value(&mut b.shape, s, s.name());
                }
            });
            ui.add(
                egui::Slider::new(&mut b.radius, MIN_RADIUS..=MAX_RADIUS)
                    .logarithmic(true)
                    .text("radius m (Alt+wheel)"),
            );
            ui.label(format!(
                "material: {}  (left: remove, right: place)",
                palette.name(b.material).unwrap_or("?")
            ));
            ui.separator();

            let h = tool.history.local();
            ui.label(format!(
                "undo {} / redo {} steps, {:.1} MB",
                h.undo_depth(),
                h.redo_depth(),
                h.bytes() as f64 / MIB
            ));
            ui.horizontal(|ui| {
                actions.undo = ui.button("undo (Ctrl+Z)").clicked();
                actions.redo = ui.button("redo (Ctrl+Y)").clicked();
            });
            ui.label(format!(
                "last edit {:.2} ms ({} edits)",
                tool.last_edit_ms, tool.edits_applied
            ));
            let e = &inputs.world.edited;
            ui.label(format!(
                "edited chunks: {} live, {} stored ({:.1} MB), {} restored",
                e.live_count(),
                e.stored_count(),
                e.stored_bytes() as f64 / MIB,
                inputs.stream.restored_total
            ));
            ui.horizontal(|ui| {
                actions.save = ui.button("save (F5)").clicked();
                actions.load = ui.button("load (F9)").clicked();
                ui.label(inputs.save_path);
            });
            if !tool.status.is_empty() {
                ui.label(&tool.status);
            }
        });
    actions
}

/// The break tool's part of the panel (shown while a break item is held):
/// preset, force, the last event.
fn break_section(ui: &mut egui::Ui, tool: &mut EditTool) {
    if !tool.brush.breaking.active {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("preset");
        for i in 0..tool.tools.len() {
            let Some(p) = tool.tools.at(i) else {
                continue;
            };
            let selected = tool.brush.breaking.preset == i;
            if ui.selectable_label(selected, &p.name).clicked() && !selected {
                tool.brush.breaking.preset = i;
                tool.brush.breaking.force = p.force;
            }
        }
    });
    ui.add(
        egui::Slider::new(&mut tool.brush.breaking.force, MIN_FORCE..=MAX_FORCE)
            .logarithmic(true)
            .text("force (Alt+wheel)"),
    );
    let p = tool.preset();
    ui.label(format!(
        "reach {:.2} m, bias {}, per click",
        (1.5 * tool.brush.breaking.force).min(MAX_REACH_M),
        p.bias,
    ));
    if let Some(last) = &tool.destroyer.last {
        let r = &last.report;
        ui.label(format!(
            "last: {} broken, {} damaged, {} bricks whole",
            r.broken, r.damaged, r.interior_bricks
        ));
        ui.label(format!(
            "  copy {:.2} ms, fill {:.2} ms, apply {:.2} ms{}",
            last.copy_ms,
            r.compute_ms,
            last.apply_ms,
            if r.capped { ", capped" } else { "" }
        ));
    }
    let pending = tool.destroyer.pending();
    if pending > 0 {
        ui.label(format!("{pending} event(s) pending"));
    }
}

/// Project world point `p` to egui points, or `None` behind the camera.
pub(crate) struct Projector {
    view_proj: glam::Mat4,
    origin: glam::DVec3,
    rect: egui::Rect,
}

impl Projector {
    pub(crate) fn new(ctx: &egui::Context, camera: &Camera) -> Self {
        let rect = ctx.viewport_rect();
        let aspect = rect.width() / rect.height().max(1.0);
        Self {
            view_proj: camera.view_proj_centered(aspect),
            origin: camera.position,
            rect,
        }
    }

    /// World point `p` relative to the camera (what [`Projector::project`]
    /// takes, so the overlay holds still far from the origin).
    pub(crate) fn rel(&self, p: glam::DVec3) -> Vec3 {
        (p - self.origin).as_vec3()
    }

    /// Screen position of camera-relative point `p`.
    pub(crate) fn project(&self, p: Vec3) -> Option<Pos2> {
        let clip = self.view_proj * p.extend(1.0);
        if clip.w <= 1e-4 {
            return None;
        }
        let ndc = clip.xy() / clip.w;
        Some(Pos2::new(
            self.rect.left() + (ndc.x * 0.5 + 0.5) * self.rect.width(),
            self.rect.top() + (0.5 - ndc.y * 0.5) * self.rect.height(),
        ))
    }
}

/// Draw `points` as a polyline (closed if `closed`), with a dark halo for
/// contrast; segments with a point behind the camera are skipped.
pub(crate) fn polyline(
    painter: &egui::Painter,
    proj: &Projector,
    points: &[Vec3],
    closed: bool,
    color: Color32,
) {
    let n = points.len();
    let segs = if closed { n } else { n.saturating_sub(1) };
    for pass in [
        Stroke::new(3.5, Color32::from_black_alpha(140)),
        Stroke::new(1.5, color),
    ] {
        for i in 0..segs {
            let (a, b) = (points[i], points[(i + 1) % n]);
            if let (Some(a), Some(b)) = (proj.project(a), proj.project(b)) {
                painter.line_segment([a, b], pass);
            }
        }
    }
}

/// A circle of `radius` around `center` in the plane normal to `axis`.
fn circle(center: Vec3, axis: Vec3, radius: f32) -> [Vec3; CIRCLE_SEGMENTS] {
    let (u, v) = axis.normalize().any_orthonormal_pair();
    std::array::from_fn(|i| {
        let a = i as f32 / CIRCLE_SEGMENTS as f32 * std::f32::consts::TAU;
        center + (u * a.cos() + v * a.sin()) * radius
    })
}

/// Draw the outline of the edit a click would make: the sphere's circle
/// on the hit surface, the box's edges, or the cylinder's end circles.
pub(crate) fn preview(
    ctx: &egui::Context,
    camera: &Camera,
    tool: &EditTool,
    palette: &MaterialRegistry,
) {
    if tool.brush.breaking.active || tool.destroyer.pending() > 0 {
        break_preview(ctx, camera, tool);
    }
    if tool.brush.breaking.active || tool.build.active {
        return;
    }
    let Some(pick) = tool.pick else {
        return;
    };
    let mode = tool.held_mode().unwrap_or(EditMode::Place);
    let edit = tool.brush.edit(&pick, mode);
    let color = if mode == EditMode::Remove {
        Color32::from_rgb(255, 120, 100)
    } else {
        material_color(palette, tool.brush.material)
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("brush_preview"),
    ));
    let proj = Projector::new(ctx, camera);
    match edit {
        Edit::Sphere { radius, .. } => {
            polyline(
                &painter,
                &proj,
                &circle(proj.rel(pick.point), pick.normal, radius),
                true,
                color,
            );
        }
        Edit::Cylinder {
            center,
            axis,
            radius,
            half_height,
            ..
        } => {
            let center = proj.rel(center);
            let a = circle(center - axis * half_height, axis, radius);
            let b = circle(center + axis * half_height, axis, radius);
            polyline(&painter, &proj, &a, true, color);
            polyline(&painter, &proj, &b, true, color);
            for i in (0..CIRCLE_SEGMENTS).step_by(CIRCLE_SEGMENTS / 4) {
                polyline(&painter, &proj, &[a[i], b[i]], false, color);
            }
        }
        Edit::Box { min, max, .. } => {
            let c = |i: usize| {
                proj.rel(glam::DVec3::new(
                    if i & 1 == 0 { min.x } else { max.x },
                    if i & 2 == 0 { min.y } else { max.y },
                    if i & 4 == 0 { min.z } else { max.z },
                ))
            };
            for (a, b) in [
                (0, 1),
                (2, 3),
                (4, 5),
                (6, 7),
                (0, 2),
                (1, 3),
                (4, 6),
                (5, 7),
                (0, 4),
                (1, 5),
                (2, 6),
                (3, 7),
            ] {
                polyline(&painter, &proj, &[c(a), c(b)], false, color);
            }
        }
    }
    // Mark the hit point itself.
    if let Some(p) = proj.project(proj.rel(pick.point)) {
        painter.circle_filled(p, 2.5, color);
    }
}

/// The break tool's preview: the reach circle on the hit surface, and a
/// pulsing ring on every pending event (one computing on the worker).
fn break_preview(ctx: &egui::Context, camera: &Camera, tool: &EditTool) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("break_preview"),
    ));
    let proj = Projector::new(ctx, camera);
    let vpm = VOXELS_PER_METER as f32;
    for (origin, age) in tool.destroyer.pending_origins() {
        let c = proj.rel((origin.as_dvec3() + 0.5) / vpm as f64);
        let pulse = 0.5 + 0.5 * (age * 18.0).sin();
        let color = Color32::from_rgb(255, (80.0 + 120.0 * pulse) as u8, 40);
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            polyline(
                &painter,
                &proj,
                &circle(c, axis, 0.15 + 0.25 * pulse),
                true,
                color,
            );
        }
        ctx.request_repaint();
    }
    if !tool.brush.breaking.active {
        return;
    }
    let Some(pick) = tool.pick else {
        return;
    };
    let color = Color32::from_rgb(255, 170, 60);
    let reach = (1.5 * tool.brush.breaking.force).min(MAX_REACH_M);
    polyline(
        &painter,
        &proj,
        &circle(proj.rel(pick.point), pick.normal, reach),
        true,
        color,
    );
    if let Some(p) = proj.project(proj.rel(pick.point)) {
        painter.circle_filled(p, 3.0, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::DVec3;

    #[test]
    fn preview_projects_the_look_point_to_the_screen_centre() {
        let camera = Camera::new(DVec3::new(10.0, 5.0, -3.0), 0.7, -0.3);
        let rect = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let proj = Projector {
            view_proj: camera.view_proj_centered(16.0 / 9.0),
            origin: camera.position,
            rect,
        };
        let ahead = camera.forward() * 20.0;
        let p = proj.project(ahead).unwrap();
        assert!((p - rect.center()).length() < 0.01, "{p:?}");
        // Right of the camera is right on screen; behind is culled.
        let right = proj.project(ahead + camera.right()).unwrap();
        assert!(right.x > p.x + 1.0);
        assert!(proj.project(-camera.forward()).is_none());
        let c = circle(Vec3::ZERO, Vec3::Y, 2.0);
        assert!(
            c.iter()
                .all(|q| (q.length() - 2.0).abs() < 1e-5 && q.y.abs() < 1e-6)
        );
    }
}
