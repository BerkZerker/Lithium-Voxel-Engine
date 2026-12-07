//! The layout rules of the game menus, inventory, HUD and console
//! (`docs/systems/gui.md` "Layout rules"), as the helpers every screen
//! builds with instead of placing sizes by hand:
//!
//! - every size and gap is a whole number of [`Theme::unit`]s;
//! - every button, tab, field, toggle and form row is
//!   [`Theme::control_h`] high;
//! - a button is as wide as its text needs, in whole pairs of units and
//!   at least square, and the buttons of one group ([`choice`]) share the
//!   widest width and wrap into aligned columns;
//! - forms put labels in one column [`Theme::label_w`] wide and the
//!   controls after it, slider values in boxes [`Theme::value_w`] wide;
//! - widgets sit [`Theme::gap`] apart, sections are split by a line
//!   ([`section`]), and content stays [`Theme::inset`] inside its box.
//!
//! `ui_shots::rules` renders every screen and fails when a box overlaps
//! another, text crosses an outline or other text, a control is the
//! wrong height, a gap is short, or anything leaves the window.

use egui::{Align, Align2, Color32, Layout, Response, RichText, Sense, Ui, Vec2};

use super::theme::Theme;
use super::voxel::{self, Look, Part, State};

/// `v` rounded up to whole units.
pub(crate) fn units(theme: &Theme, v: f32) -> f32 {
    (v / theme.unit).ceil().max(1.0) * theme.unit
}

/// The width a button needs for `text`: the text and the padding, in
/// whole pairs of units, at least square.
pub(crate) fn fit(ui: &Ui, theme: &Theme, text: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
        .x;
    let step = 2.0 * theme.unit;
    (((w + 2.0 * ui.spacing().button_padding.x) / step).ceil() * step).max(theme.control_h)
}

/// A button spanning the column (a menu's actions), greyed out unless
/// `enabled`; whether it was clicked.
pub(crate) fn wide(ui: &mut Ui, theme: &Theme, text: &str, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let size = [ui.available_width(), theme.control_h];
        voxel::button_sized(ui, theme, size, text).clicked()
    })
    .inner
}

/// A button as wide as `text` needs; `selected` lights it.
pub(crate) fn button(ui: &mut Ui, theme: &Theme, text: &str, selected: bool) -> Response {
    let w = fit(ui, theme, text);
    voxel::button(ui, theme, text, selected, Vec2::new(w, theme.control_h))
}

/// The width of a group of `labels`: the widest one's.
pub(crate) fn width_of(ui: &Ui, theme: &Theme, labels: &[&str]) -> f32 {
    labels
        .iter()
        .map(|l| fit(ui, theme, l))
        .fold(theme.control_h, f32::max)
}

/// One button per label, all as wide as the widest, wrapping into
/// aligned columns; the one at `selected` lit. The index clicked.
pub(crate) fn choice(
    ui: &mut Ui,
    theme: &Theme,
    labels: &[&str],
    selected: Option<usize>,
) -> Option<usize> {
    choice_if(ui, theme, labels, selected, &[])
}

/// [`choice`] with each label whose `refused` entry holds a reason
/// greyed out, the reason on hover.
pub(crate) fn choice_if(
    ui: &mut Ui,
    theme: &Theme,
    labels: &[&str],
    selected: Option<usize>,
    refused: &[Option<String>],
) -> Option<usize> {
    let w = width_of(ui, theme, labels);
    let per_row = (((ui.available_width() + theme.gap) / (w + theme.gap)).floor() as usize).max(1);
    let mut clicked = None;
    ui.vertical(|ui| {
        for (r, row) in labels.chunks(per_row).enumerate() {
            ui.horizontal(|ui| {
                for (c, label) in row.iter().enumerate() {
                    let i = r * per_row + c;
                    let size = Vec2::new(w, theme.control_h);
                    let why = refused.get(i).and_then(Option::as_deref);
                    let r = ui
                        .add_enabled_ui(why.is_none(), |ui| {
                            voxel::button(ui, theme, *label, selected == Some(i), size)
                        })
                        .inner;
                    if r.clicked() {
                        clicked = Some(i);
                    }
                    if let Some(why) = why {
                        r.on_disabled_hover_text(why);
                    }
                }
            });
        }
    });
    clicked
}

/// A form row: `label` in the label column, `add`'s widgets after it,
/// the row at least one control high.
pub(crate) fn row<R>(ui: &mut Ui, theme: &Theme, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.set_min_height(theme.control_h);
        ui.allocate_ui_with_layout(
            Vec2::new(theme.label_w, theme.control_h),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_size(Vec2::new(theme.label_w, theme.control_h));
                ui.label(label);
            },
        );
        add(ui)
    })
    .inner
}

/// A square toggle one control high, a gold square inside while on;
/// the response changed when clicked.
pub(crate) fn toggle(ui: &mut Ui, theme: &Theme, on: &mut bool) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(Vec2::splat(theme.control_h), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    voxel::draw(
        ui.painter(),
        theme,
        rect,
        Look::new(Part::Button, State::of(&r, false)),
    );
    if *on {
        let gold = if r.enabled() {
            theme.accent
        } else {
            theme.accent.gamma_multiply(0.5)
        };
        ui.painter()
            .rect_filled(rect.shrink(theme.outline + theme.unit), 0.0, gold);
    }
    r
}

/// A form row with a toggle; the response changed when clicked.
pub(crate) fn check(ui: &mut Ui, theme: &Theme, label: &str, on: &mut bool) -> Response {
    row(ui, theme, label, |ui| toggle(ui, theme, on))
}

/// A form row with a toggle, greyed out unless `enabled`.
pub(crate) fn check_if(
    ui: &mut Ui,
    theme: &Theme,
    enabled: bool,
    label: &str,
    on: &mut bool,
) -> Response {
    row(ui, theme, label, |ui| {
        ui.add_enabled_ui(enabled, |ui| toggle(ui, theme, on)).inner
    })
}

/// A form row with `slider` (without its own value or text) filling the
/// control column and `value` in a box after it.
pub(crate) fn slider(
    ui: &mut Ui,
    theme: &Theme,
    label: &str,
    slider: egui::Slider<'_>,
    value: String,
) -> Response {
    row(ui, theme, label, |ui| {
        let rail = ui.available_width() - theme.value_w - theme.gap;
        ui.spacing_mut().slider_width = rail.max(theme.control_h);
        let r = ui.add(slider.show_value(false));
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(theme.value_w, theme.control_h), Sense::hover());
        voxel::draw(
            ui.painter(),
            theme,
            rect,
            Look::new(Part::Field, State::default()),
        );
        let color = ui.visuals().text_color();
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, value, font, color);
        r
    })
}

/// A screen's heading.
pub(crate) fn heading(ui: &mut Ui, theme: &Theme, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme.font(theme.heading_pt))
            .color(theme.accent),
    );
}

/// The line between two sections, a gap above and below.
pub(crate) fn section(ui: &mut Ui, theme: &Theme) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, theme.border.width), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme.border.color);
}

/// A line of small text in `color` (hints, warnings), wrapping.
pub(crate) fn note(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.label(RichText::new(text).small().color(color));
}
