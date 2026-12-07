//! Painting the console (`docs/systems/console.md`): the output log
//! bottom left above the hotbar, fading ten seconds after a line while
//! the console is closed; while open the log in full, the usage of the
//! command being typed, the Tab candidates and the input line, in the
//! pack's theme (`ui.toml`: the HUD's strip and text, the accent, the
//! error colour).

use std::time::Instant;

use egui::{Align2, Color32, Key, Modifiers, Order, Pos2, Vec2};

use super::{ConsoleState, LineKind, SHOWN};
use crate::menu::theme::Theme;

/// Width of the console (points).
const WIDTH_PT: f32 = 640.0;
/// Text size (points).
const TEXT_PT: f32 = 14.0;
/// Gap from the left and from the bottom of the window (points): above
/// the hotbar and its item name.
const LEFT_PT: f32 = 12.0;
const BOTTOM_PT: f32 = 96.0;
/// Log lines shown while closed, and while open.
const CLOSED_LINES: usize = 8;
const OPEN_LINES: usize = 20;
/// The last part of [`SHOWN`] a line takes to fade out (seconds).
const FADE_S: f32 = 1.5;

/// What the console asked for this frame.
#[derive(Debug, Default)]
pub(crate) struct ConsoleAction {
    /// Enter: run this line.
    pub submit: Option<String>,
    /// Esc: close the console.
    pub close: bool,
}

/// How opaque a line written at `at` is while the console is closed.
fn alpha(at: Instant, now: Instant) -> f32 {
    let age = (now - at).as_secs_f32();
    let left = SHOWN.as_secs_f32() - age;
    (left / FADE_S).clamp(0.0, 1.0)
}

fn faded(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a)
}

/// Paint the console; while open, take the keys it uses (Enter, Esc,
/// Tab, Up, Down) before the input line sees them.
pub(crate) fn paint(
    ctx: &egui::Context,
    console: &mut ConsoleState,
    theme: &Theme,
    now: Instant,
) -> ConsoleAction {
    let mut action = ConsoleAction::default();
    if console.open {
        let key = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if key(Key::Escape) {
            action.close = true;
        }
        if key(Key::Enter) {
            action.submit = console.take_line();
            action.close = true;
        }
        if key(Key::Tab) {
            console.tab();
        }
        if key(Key::ArrowUp) {
            console.history_up();
        }
        if key(Key::ArrowDown) {
            console.history_down();
        }
    }
    let r = ctx.viewport_rect();
    let k = theme.scale;
    let width = (WIDTH_PT * k).min(r.width() - 2.0 * LEFT_PT * k);
    let bottom_left = Pos2::new(r.left() + LEFT_PT * k, r.bottom() - BOTTOM_PT * k);
    let font = theme.font(TEXT_PT * k);
    let panel = theme.hud.panel;
    let open = console.open && !action.close;
    egui::Area::new(egui::Id::new("console"))
        .order(Order::Foreground)
        .anchor(Align2::LEFT_BOTTOM, bottom_left - r.left_bottom())
        .interactable(open)
        .show(ctx, |ui| {
            ui.set_width(width);
            let lines = if open { OPEN_LINES } else { CLOSED_LINES };
            let skip = console.log.len().saturating_sub(lines);
            for l in console.log.iter().skip(skip) {
                let a = if open { 1.0 } else { alpha(l.at, now) };
                if a <= 0.0 {
                    continue;
                }
                let color = match l.kind {
                    LineKind::Echo => theme.text_weak,
                    LineKind::Output => theme.hud.text,
                    LineKind::Error => theme.error,
                };
                egui::Frame::new()
                    .fill(faded(panel, a))
                    .inner_margin(Vec2::new(6.0, 1.0) * k)
                    .show(ui, |ui| {
                        ui.set_width(width - 12.0 * k);
                        ui.label(
                            egui::RichText::new(&l.text)
                                .font(font.clone())
                                .color(faded(color, a)),
                        );
                    });
            }
            if !open {
                return;
            }
            let weak = |t: &str| {
                egui::RichText::new(t)
                    .font(theme.font((TEXT_PT - 1.0) * k))
                    .color(theme.text_weak)
            };
            if !console.candidates.is_empty() {
                ui.label(weak(&console.candidates.join("  ")));
            }
            for h in console.hint().iter().take(6) {
                ui.label(weak(h));
            }
            let field = ui.painter().add(egui::Shape::Noop);
            let input = egui::Frame::new()
                .inner_margin(Vec2::new(theme.inset, 0.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(theme.control_h);
                        ui.label(
                            egui::RichText::new("/")
                                .font(font.clone())
                                .color(theme.accent),
                        );
                        let edit = egui::TextEdit::singleline(&mut console.input)
                            .frame(egui::Frame::NONE)
                            .font(font.clone())
                            .text_color(theme.hud.text)
                            .desired_width(f32::INFINITY)
                            .hint_text("help");
                        let out = edit.show(ui);
                        let resp = &out.response;
                        if std::mem::take(&mut console.focus) || !resp.has_focus() {
                            resp.request_focus();
                        }
                        if resp.changed() {
                            console.candidates.clear();
                        }
                        if std::mem::take(&mut console.cursor_end) {
                            // Tab and the history replaced the text: the
                            // cursor goes after it.
                            let mut state = out.state.clone();
                            let end = egui::text::CCursor::new(console.input.chars().count());
                            state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(end)));
                            state.store(ui.ctx(), resp.id);
                        }
                    });
                });
            // The input line is a focused field: sunk, gold ring.
            let mut v = Vec::with_capacity(2);
            crate::menu::voxel::paint(
                ui.ctx(),
                theme,
                input.response.rect,
                crate::menu::voxel::Look::new(
                    crate::menu::voxel::Part::Field,
                    crate::menu::voxel::State {
                        selected: true,
                        ..Default::default()
                    },
                ),
                &mut v,
            );
            ui.painter().set(field, egui::Shape::Vec(v));
        });
    action
}
