//! Frame time history plot for the overlay: frame interval, CPU and GPU
//! time of the last `profile::HISTORY` frames, drawn with egui's painter.

use egui::{Color32, Pos2, Sense, Stroke, Vec2};

use crate::profile::FrameHistory;

/// Plot height in points.
const HEIGHT: f32 = 64.0;
/// The y axis covers at least this many milliseconds.
const MIN_SCALE_MS: f32 = 10.0;
/// Reference lines: 120 fps (the frame target) and 60 fps.
const GUIDES_MS: [f32; 2] = [1000.0 / 120.0, 1000.0 / 60.0];

const INTERVAL: Color32 = Color32::from_rgb(230, 230, 230);
const CPU: Color32 = Color32::from_rgb(90, 190, 240);
const GPU: Color32 = Color32::from_rgb(245, 160, 60);

/// Draw the plot and its legend.
pub(super) fn ui(ui: &mut egui::Ui, history: &FrameHistory) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, Color32::from_black_alpha(90));
    let peak = history
        .iter()
        .map(|f| f.interval.max(f.cpu).max(f.gpu))
        .fold(MIN_SCALE_MS, f32::max);
    // Round the scale up to a multiple of 5 ms so it does not jitter.
    let scale = (peak / 5.0).ceil() * 5.0;
    let y_of = |ms: f32| rect.bottom() - (ms / scale).min(1.0) * rect.height();
    for g in GUIDES_MS {
        if g < scale {
            let y = y_of(g);
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.0, Color32::from_white_alpha(40)),
            );
        }
    }
    let n = crate::profile::HISTORY as f32;
    let x_of = |i: usize| rect.left() + rect.width() * (i as f32 / (n - 1.0));
    let line = |pick: fn(&crate::profile::FrameRecord) -> f32, color: Color32| {
        let points: Vec<Pos2> = history
            .iter()
            .enumerate()
            .map(|(i, f)| Pos2::new(x_of(i), y_of(pick(f))))
            .collect();
        painter.add(egui::Shape::line(points, Stroke::new(1.0, color)));
    };
    line(|f| f.gpu, GPU);
    line(|f| f.cpu, CPU);
    line(|f| f.interval, INTERVAL);
    painter.text(
        rect.left_top() + Vec2::new(4.0, 2.0),
        egui::Align2::LEFT_TOP,
        format!("{scale:.0} ms"),
        egui::FontId::monospace(10.0),
        Color32::from_white_alpha(160),
    );
    ui.horizontal(|ui| {
        for (name, color) in [("frame", INTERVAL), ("CPU", CPU), ("GPU", GPU)] {
            ui.colored_label(color, name);
        }
        ui.label("(lines: 120 / 60 fps)");
    });
}
