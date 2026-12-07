//! The boxes the game menus and HUD are drawn with, in the theme's style
//! (`ui.toml` `shape.style`, `docs/systems/gui.md` "Theme"): flat
//! rounded fills, or sharp: a solid fill inside a square outline, both
//! snapped to whole screen pixels and built from rectangles that never
//! overlap, so edges are crisp with no anti-aliasing.
//!
//! A box's size never depends on its state, and it never draws outside
//! its rectangle. In the sharp style only the outline changes: a lighter
//! brown under the pointer, gold when pressed or selected. The widget
//! helpers draw egui's own button, label or text field without its frame
//! and put the box behind it, so the layout is egui's and stays fixed.

use egui::epaint::{Mesh, Shape};
use egui::{Color32, Rect, Response, Ui, Vec2, WidgetText};
use lithium_content::UiStyle;

use super::theme::Theme;

/// What a box is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    /// A menu or inventory panel.
    Panel,
    /// A button or tab.
    Button,
    /// A text field.
    Field,
    /// A hotbar or inventory slot (the HUD's colours).
    Slot,
    /// A HUD strip: the top line, a toast, the hotbar's back.
    Strip,
}

/// A box's state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct State {
    /// Under the pointer.
    pub hovered: bool,
    /// Pressed now.
    pub pressed: bool,
    /// Selected: the open tab, the held slot, a focused field.
    pub selected: bool,
    /// Greyed out.
    pub disabled: bool,
}

impl State {
    /// The state of widget `r`, `selected` when it is the chosen one.
    pub(crate) fn of(r: &Response, selected: bool) -> Self {
        Self {
            hovered: r.hovered(),
            pressed: r.is_pointer_button_down_on(),
            selected,
            disabled: !r.enabled(),
        }
    }

    /// Gold.
    fn lit(self) -> bool {
        self.pressed || self.selected
    }
}

/// `c` moved towards `to` by `t`, keeping its alpha.
fn mix(c: Color32, to: [u8; 3], t: f32) -> Color32 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(m(r, to[0]), m(g, to[1]), m(b, to[2]), a)
}

/// What to draw: the part, its state and an opacity (a fading toast).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look {
    /// What the box is.
    pub part: Part,
    /// Its state.
    pub state: State,
    /// Opacity, 0 to 1.
    pub alpha: f32,
}

impl Look {
    /// `part` in `state`, opaque.
    pub(crate) fn new(part: Part, state: State) -> Self {
        Self {
            part,
            state,
            alpha: 1.0,
        }
    }
}

/// Append the shapes of a box at `rect` to `out`.
pub(crate) fn paint(
    ctx: &egui::Context,
    theme: &Theme,
    rect: Rect,
    look: Look,
    out: &mut Vec<Shape>,
) {
    match theme.look {
        UiStyle::Flat => flat(theme, rect, look, out),
        UiStyle::Sharp => sharp(ctx.pixels_per_point(), theme, rect, look, out),
    }
}

/// A box drawn (a swatch as `None`), its rectangle and the part of it
/// inside its clip.
#[cfg(test)]
pub(crate) type Drawn = (Option<Part>, Rect, Rect);

#[cfg(test)]
thread_local! {
    /// While `Some`, every box drawn: what `ui_shots::rules` checks.
    pub(crate) static DRAWN: std::cell::RefCell<Option<Vec<Drawn>>> =
        const { std::cell::RefCell::new(None) };
}

/// Note a box drawn at `rect` clipped to `clip` (test builds only).
#[cfg(test)]
fn record(part: Option<Part>, rect: Rect, clip: Rect) {
    DRAWN.with(|d| {
        if let Some(v) = d.borrow_mut().as_mut() {
            v.push((part, rect, rect.intersect(clip)));
        }
    });
}

#[cfg(not(test))]
fn record(_: Option<Part>, _: Rect, _: Rect) {}

/// Paint a box at `rect` with `painter` (the HUD, without widgets).
pub(crate) fn draw(painter: &egui::Painter, theme: &Theme, rect: Rect, look: Look) {
    record(Some(look.part), rect, painter.clip_rect());
    let mut v = Vec::with_capacity(2);
    paint(painter.ctx(), theme, rect, look, &mut v);
    painter.extend(v);
}

/// `rect` snapped to whole screen pixels at `ppp` pixels per point.
fn snap(rect: Rect, ppp: f32) -> Rect {
    let s = |v: f32| (v * ppp).round() / ppp;
    Rect::from_min_max(
        [s(rect.min.x), s(rect.min.y)].into(),
        [s(rect.max.x), s(rect.max.y)].into(),
    )
}

/// `rect` as four edges `b` wide and the inside, rectangles that never
/// overlap: top, bottom, left, right, inside.
fn frame(rect: Rect, b: f32) -> [Rect; 5] {
    let (x0, y0, x1, y1) = (rect.min.x, rect.min.y, rect.max.x, rect.max.y);
    let r = |a: f32, b: f32, c: f32, d: f32| Rect::from_min_max([a, b].into(), [c, d].into());
    [
        r(x0, y0, x1, y0 + b),
        r(x0, y1 - b, x1, y1),
        r(x0, y0 + b, x0 + b, y1 - b),
        r(x1 - b, y0 + b, x1, y1 - b),
        r(x0 + b, y0 + b, x1 - b, y1 - b),
    ]
}

/// A swatch of `color` at `rect`: a raised block (light top-left, dark
/// bottom-right edges a border wide) in the sharp style, a rounded fill
/// in the flat.
pub(crate) fn block(painter: &egui::Painter, theme: &Theme, rect: Rect, color: Color32) {
    record(None, rect, painter.clip_rect());
    if theme.look == UiStyle::Flat {
        painter.rect_filled(rect, 2.0 * theme.scale, color);
        return;
    }
    let ppp = painter.ctx().pixels_per_point();
    let rect = snap(rect, ppp);
    let b = edge(theme, rect, ppp);
    let (light, dark) = (mix(color, [255; 3], 0.25), mix(color, [0; 3], 0.35));
    let [top, bottom, left, right, inside] = frame(rect, b);
    let mut mesh = Mesh::default();
    for (r, c) in [
        (top, light),
        (left, light),
        (bottom, dark),
        (right, dark),
        (inside, color),
    ] {
        mesh.add_colored_rect(r, c);
    }
    painter.add(Shape::mesh(mesh));
}

/// The width of one band of the sharp style's two-band outline for
/// `rect`: whole screen pixels, at least one, at most a sixth of the
/// shorter side.
fn edge(theme: &Theme, rect: Rect, ppp: f32) -> f32 {
    let b = (theme.border.width * ppp).round().max(1.0) / ppp;
    let most = ((rect.width().min(rect.height()) / 6.0) * ppp)
        .floor()
        .max(1.0)
        / ppp;
    b.min(most)
}

/// The flat style: a rounded fill and an even border.
fn flat(theme: &Theme, rect: Rect, look: Look, out: &mut Vec<Shape>) {
    let s = look.state;
    let hud = matches!(look.part, Part::Slot | Part::Strip);
    let mut fill = match look.part {
        Part::Panel => theme.panel,
        Part::Field => theme.field,
        Part::Button if s.lit() => theme.button_active,
        Part::Button if s.hovered => theme.button_hover,
        Part::Button => theme.button,
        Part::Slot if s.hovered => mix(theme.hud.panel, [255; 3], 0.14),
        Part::Slot | Part::Strip => theme.hud.panel,
    };
    if s.disabled {
        fill = mix(fill, [0; 3], 0.35).gamma_multiply(0.7);
    }
    let ring = match (s.lit(), hud) {
        (true, true) => theme.hud.selected,
        (true, false) => theme.accent,
        (false, _) => theme.border.color,
    };
    let radius = match look.part {
        Part::Panel => theme.panel_radius,
        _ => theme.button_radius,
    };
    out.push(Shape::rect_filled(
        rect,
        radius,
        fill.gamma_multiply(look.alpha),
    ));
    if (look.part != Part::Strip || s.lit()) && theme.border.width > 0.0 {
        out.push(Shape::rect_stroke(
            rect,
            radius,
            egui::Stroke::new(theme.border.width, ring.gamma_multiply(look.alpha)),
            egui::StrokeKind::Inside,
        ));
    }
}

/// The sharp style: the part's solid fill inside a square outline, brown
/// at rest, lighter under the pointer, gold when pressed or selected;
/// one mesh of rectangles snapped to whole screen pixels.
fn sharp(ppp: f32, theme: &Theme, rect: Rect, look: Look, out: &mut Vec<Shape>) {
    let rect = snap(rect, ppp);
    if rect.width() < 2.0 / ppp || rect.height() < 2.0 / ppp {
        return;
    }
    let s = look.state;
    let gold = match look.part {
        Part::Slot | Part::Strip => theme.hud.selected,
        _ => theme.accent,
    };
    let mut outline = if s.lit() {
        gold
    } else if s.hovered {
        theme.button_hover
    } else {
        theme.border.color
    };
    let mut fill = match look.part {
        Part::Panel => theme.panel,
        Part::Button => theme.button,
        Part::Field => theme.field,
        Part::Slot | Part::Strip => theme.hud.panel,
    };
    if s.disabled {
        outline = outline.gamma_multiply(0.5);
        fill = mix(fill, [0; 3], 0.25);
    }
    let (outline, fill) = (
        outline.gamma_multiply(look.alpha),
        fill.gamma_multiply(look.alpha),
    );
    let b = edge(theme, rect, ppp);
    let shade = mix(outline, [0; 3], SHADE);
    let mut mesh = Mesh::default();
    groove(&mut mesh, rect, b, shade, outline);
    groove(&mut mesh, rect.shrink(b), b, outline, shade);
    mesh.add_colored_rect(rect.shrink(2.0 * b), fill);
    out.push(Shape::mesh(mesh));
}

/// How much darker the shaded side of an outline band is.
const SHADE: f32 = 0.42;

/// One band of a sharp outline, `b` wide around the inside of `rect`:
/// `far` on the top and right (the top-left corner goes with the top,
/// the bottom-right with the right), `near` on the left and bottom.
/// The outer band is shaded on the top and right and the inner band on
/// the left and bottom, so the outline reads as a groove lit from the
/// top right.
fn groove(mesh: &mut Mesh, rect: Rect, b: f32, far: Color32, near: Color32) {
    let (x0, y0, x1, y1) = (rect.min.x, rect.min.y, rect.max.x, rect.max.y);
    let r = |a: f32, b: f32, c: f32, d: f32| Rect::from_min_max([a, b].into(), [c, d].into());
    mesh.add_colored_rect(r(x0, y0, x1, y0 + b), far);
    mesh.add_colored_rect(r(x1 - b, y0 + b, x1, y1), far);
    mesh.add_colored_rect(r(x0, y0 + b, x0 + b, y1), near);
    mesh.add_colored_rect(r(x0 + b, y1 - b, x1 - b, y1), near);
}

/// Reserve the place behind the widget about to be added.
fn behind(ui: &Ui) -> egui::layers::ShapeIdx {
    ui.painter().add(Shape::Noop)
}

/// Fill the place `idx` with the box of `r`.
fn fill_behind(ui: &Ui, idx: egui::layers::ShapeIdx, theme: &Theme, r: &Response, look: Look) {
    record(Some(look.part), r.rect, ui.clip_rect());
    let mut v = Vec::with_capacity(2);
    paint(ui.ctx(), theme, r.rect, look, &mut v);
    ui.painter().set(idx, Shape::Vec(v));
}

/// egui's button with an invisible frame (kept for its padding); the box
/// is drawn behind it.
fn bare<'a>(text: impl Into<WidgetText>) -> egui::Button<'a> {
    egui::Button::new(text)
        .fill(Color32::TRANSPARENT)
        .stroke(egui::Stroke::NONE)
}

/// A button, `selected` when it is the chosen one (a tab, a binding
/// waiting for its key); at least `min` points.
pub(crate) fn button(
    ui: &mut Ui,
    theme: &Theme,
    text: impl Into<WidgetText>,
    selected: bool,
    min: Vec2,
) -> Response {
    let idx = behind(ui);
    let r = ui.add(bare(text).min_size(min));
    fill_behind(
        ui,
        idx,
        theme,
        &r,
        Look::new(Part::Button, State::of(&r, selected)),
    );
    r
}

/// A button exactly `size` points.
pub(crate) fn button_sized(
    ui: &mut Ui,
    theme: &Theme,
    size: impl Into<Vec2>,
    text: impl Into<WidgetText>,
) -> Response {
    let idx = behind(ui);
    let r = ui.add_sized(size, bare(text));
    fill_behind(
        ui,
        idx,
        theme,
        &r,
        Look::new(Part::Button, State::of(&r, false)),
    );
    r
}

/// A single-line text field one control high; focused, its outline is
/// gold.
pub(crate) fn text_edit(ui: &mut Ui, theme: &Theme, edit: egui::TextEdit<'_>) -> Response {
    let idx = behind(ui);
    let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(
        theme.inset.round().clamp(0.0, 127.0) as i8,
        0,
    ));
    let edit = edit
        .frame(frame)
        .min_size(Vec2::new(0.0, theme.control_h))
        .vertical_align(egui::Align::Center);
    let r = ui.add(edit);
    let focused = r.has_focus();
    fill_behind(
        ui,
        idx,
        theme,
        &r,
        Look::new(
            Part::Field,
            State {
                selected: focused,
                ..State::default()
            },
        ),
    );
    r
}

/// A panel around `add`'s contents, with the theme's margin.
pub(crate) fn panel<R>(ui: &mut Ui, theme: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    let idx = behind(ui);
    let margin = egui::Margin::same(theme.margin.round().clamp(0.0, 127.0) as i8);
    let inner = egui::Frame::new().inner_margin(margin).show(ui, add);
    fill_behind(
        ui,
        idx,
        theme,
        &inner.response,
        Look::new(Part::Panel, State::default()),
    );
    inner.inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::theme::Fonts;
    use lithium_content::UiTheme;

    /// The rectangle a box draws in, in `look` and `state`.
    fn bounds(look: UiStyle, state: State, rect: Rect) -> Rect {
        let mut t = UiTheme::default();
        t.shape.style = look;
        t.colors.button = lithium_content::Rgba::with_alpha(10, 10, 10, 128);
        let theme = Theme::new(&t, "pack", Fonts::default());
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        ctx.run_ui(egui::RawInput::default(), |_| {
            paint(&ctx, &theme, rect, Look::new(Part::Button, state), &mut out);
        })
        .textures_delta
        .clear();
        out.iter()
            .map(Shape::visual_bounding_rect)
            .fold(Rect::NOTHING, |a, b| a.union(b))
    }

    /// Rest, hover, press, selection and disabled all draw inside the
    /// widget's rectangle (snapped to whole pixels), in every style.
    #[test]
    fn a_box_stays_inside_its_rectangle_in_every_state() {
        let rect = Rect::from_min_size([10.0, 20.0].into(), [120.0, 32.0].into());
        for look in UiStyle::ALL {
            for s in [
                State::default(),
                State {
                    hovered: true,
                    ..State::default()
                },
                State {
                    pressed: true,
                    hovered: true,
                    ..State::default()
                },
                State {
                    selected: true,
                    ..State::default()
                },
                State {
                    disabled: true,
                    ..State::default()
                },
            ] {
                let b = bounds(look, s, rect);
                assert!(
                    rect.expand(0.5).contains_rect(b),
                    "{look:?} {s:?}: {b:?} outside {rect:?}"
                );
            }
        }
    }
}
