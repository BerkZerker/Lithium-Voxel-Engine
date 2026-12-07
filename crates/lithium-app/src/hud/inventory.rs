//! The inventory (E): every item of the pack in a grid, one tab per
//! category, a search field, the brush's shape, radius and flatten, the
//! break force, and buttons to the A/B panel, the performance overlay
//! and the F1 overlay. Click an item to put it in the selected slot, drag
//! it onto any slot; drag a slot onto another to swap them or off the
//! hotbar to clear it; right click a slot to clear it. The mouse is free
//! while it is open (the app releases and re-grabs it).

use egui::{Align2, DragAndDrop, Id, LayerId, Order, Rect, Sense, Vec2};
use lithium_content::ItemUse;
use lithium_core::destruct::MAX_FORCE;

use super::hotbar::{SLOT_PT, item_line, name_rect, paint_keys, paint_slot, slot_rects};
use super::{Hud, HudActions, HudInputs};
use crate::brush::{BrushShape, MAX_RADIUS, MIN_FORCE, MIN_RADIUS};
use crate::menu::layout;
use crate::menu::voxel::{self, Look, Part, State};

/// Grid slot side (points).
const CELL_PT: f32 = 40.0;
/// Width of the inventory panel (points): four category tabs a row.
const WIDTH_PT: f32 = 640.0;

/// What is being dragged: an item, from the grid or from a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drag {
    /// The item (an index into the registry's items).
    item: usize,
    /// The hotbar slot it left, if it came from one.
    from: Option<usize>,
}

/// Draw the inventory and the hotbar's slots as widgets.
pub(super) fn ui(
    ctx: &egui::Context,
    hud: &mut Hud,
    inputs: &mut HudInputs<'_>,
    actions: &mut HudActions,
) {
    let vp = ctx.viewport_rect();
    let theme = hud.theme.clone();
    let k = theme.scale;
    let (strip, _) = slot_rects(vp, &theme);
    // The panel sits a gap above the held item's name and a gap below
    // the window's top (the top line hides while it is open); the item
    // grid takes what the rest (as tall as it was last frame) leaves.
    let bottom = strip.top() - 2.0 * theme.gap - theme.control_h;
    let room = bottom - (vp.top() + theme.gap);
    let chrome_id = Id::new("hud-inventory-chrome");
    let chrome = ctx
        .data(|d| d.get_temp::<f32>(chrome_id))
        .unwrap_or(300.0 * k);
    let cell = layout::units(&theme, CELL_PT * k);
    let max_grid = (room - chrome).clamp(cell, 400.0 * k);
    let width = layout::units(&theme, WIDTH_PT * k).min(vp.width() - 2.0 * theme.margin);
    let mut grid_h = 0.0;
    let area = egui::Area::new(Id::new("hud-inventory"))
        .order(Order::Middle)
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, bottom - vp.bottom()))
        .show(ctx, |ui| {
            ui.set_style(theme.style.clone());
            voxel::panel(ui, &theme, |ui| {
                ui.set_width(width - 2.0 * theme.margin);
                header(ui, hud);
                grid_h = grid(ui, hud, inputs, actions, max_grid);
                layout::section(ui, &theme);
                brush_row(ui, &theme, inputs);
                layout::section(ui, &theme);
                buttons(ui, &theme, hud, actions);
            });
        });
    let chrome = area.response.rect.height() - grid_h;
    ctx.data_mut(|d| d.insert_temp(chrome_id, chrome));
    // A slot dropped on the inventory leaves the hotbar.
    if let Some(d) = area.response.dnd_release_payload::<Drag>()
        && let Some(from) = d.from
    {
        hud.hotbar.set(from, None);
        actions.save = true;
        actions.reselect |= from == hud.hotbar.selected;
    }
    hotbar(ctx, hud, inputs, actions);
    dragged(ctx, hud, inputs);
}

/// Title, search and the category tabs.
fn header(ui: &mut egui::Ui, hud: &mut Hud) {
    let theme = hud.theme.clone();
    ui.horizontal(|ui| {
        ui.set_min_height(theme.control_h);
        ui.strong("Inventory");
        voxel::text_edit(
            ui,
            &theme,
            egui::TextEdit::singleline(&mut hud.search)
                .hint_text("search")
                .desired_width(layout::units(&theme, 160.0 * theme.scale)),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.weak("E or Esc closes");
        });
    });
}

/// The category tabs and the item grid (every item matching the search,
/// across categories, while there is search text); the grid's height.
fn grid(
    ui: &mut egui::Ui,
    hud: &mut Hud,
    inputs: &HudInputs<'_>,
    actions: &mut HudActions,
    max_height: f32,
) -> f32 {
    let items = inputs.items;
    let cats = items.categories();
    let search = hud.search.trim().to_lowercase();
    if search.is_empty() {
        hud.tab = hud.tab.min(cats.len().saturating_sub(1));
        let theme = hud.theme.clone();
        if let Some(i) = layout::choice(ui, &theme, &cats, Some(hud.tab)) {
            hud.tab = i;
        }
    }
    let tab = cats.get(hud.tab).copied().unwrap_or("");
    let mut scratch = std::mem::take(&mut hud.scratch);
    let (unit, cell) = (
        hud.theme.unit,
        layout::units(&hud.theme, CELL_PT * hud.theme.scale),
    );
    let shown = egui::ScrollArea::vertical()
        .max_height(max_height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(unit);
                for (k, item) in items.items().iter().enumerate() {
                    let shown = if search.is_empty() {
                        item.category == tab
                    } else {
                        item.label.to_lowercase().contains(&search) || item.name.contains(&search)
                    };
                    if !shown {
                        continue;
                    }
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::splat(cell), Sense::click_and_drag());
                    let in_bar = hud.hotbar.slots.contains(&Some(k));
                    let state = State {
                        hovered: resp.hovered() || in_bar,
                        ..State::default()
                    };
                    paint_slot(
                        ui.painter(),
                        rect,
                        Some(item),
                        inputs.materials,
                        state,
                        &mut scratch,
                        &hud.theme,
                    );
                    resp.dnd_set_drag_payload(Drag {
                        item: k,
                        from: None,
                    });
                    if resp.clicked() {
                        hud.hotbar.set(hud.hotbar.selected, Some(k));
                        actions.save = true;
                        actions.reselect = true;
                    }
                    resp.on_hover_text(hover(item));
                }
            });
        });
    hud.scratch = scratch;
    shown.inner_rect.height()
}

/// One line on what an item does.
fn hover(item: &lithium_content::Item) -> String {
    let what = match &item.use_ {
        ItemUse::Brush { .. } => "left removes with the brush, right places, Q shape",
        ItemUse::Break { .. } => "left breaks (wheel with Alt: force)",
        ItemUse::Flatten => "left levels the ground, right lays a slab of the last material",
        ItemUse::Objects => {
            "right picks up an object or cuts the brush region into one; carrying, left throws, right drops"
        }
        ItemUse::Torch => "right places a torch, Q carries one lit",
        ItemUse::Ignite => "right sets fire",
        ItemUse::Gust { .. } => "right blasts a gust of wind",
        ItemUse::Build => "right drag lays the pattern, left removes a piece, Q snap / free",
    };
    format!("{} ({}): {what}", item.label, item.category)
}

/// Brush shape and radius; the break force.
fn brush_row(ui: &mut egui::Ui, theme: &crate::menu::theme::Theme, inputs: &mut HudInputs<'_>) {
    let b = &mut inputs.edit.brush;
    let shapes = BrushShape::ALL.map(|s| s.name());
    let current = BrushShape::ALL.iter().position(|&s| s == b.shape);
    if let Some(i) = layout::row(ui, theme, "brush (Q)", |ui| {
        layout::choice(ui, theme, &shapes, current)
    }) {
        b.shape = BrushShape::ALL[i];
    }
    let text = format!("{:.2} m", b.radius);
    let slider = egui::Slider::new(&mut b.radius, MIN_RADIUS..=MAX_RADIUS).logarithmic(true);
    layout::slider(ui, theme, "radius", slider, text).on_hover_text("Alt+wheel");
    let text = format!("{:.2}", b.breaking.force);
    let slider = egui::Slider::new(&mut b.breaking.force, MIN_FORCE..=MAX_FORCE).logarithmic(true);
    layout::slider(ui, theme, "break force", slider, text).on_hover_text("Alt+wheel");
}

/// The A/B panel, the performance overlay and the F1 overlay.
fn buttons(
    ui: &mut egui::Ui,
    theme: &crate::menu::theme::Theme,
    hud: &mut Hud,
    actions: &mut HudActions,
) {
    layout::row(ui, theme, "performance (F6)", |ui| {
        layout::toggle(ui, theme, &mut hud.perf);
        match layout::choice(ui, theme, &["A/B panel (F3)", "debug overlay (F1)"], None) {
            Some(0) => actions.ab = true,
            Some(_) => actions.debug = true,
            None => {}
        }
    });
    layout::note(
        ui,
        "click: into the selected slot · drag: onto a slot · right click a slot: clear · 1-9 or the wheel: select",
        theme.text_weak,
    );
}

/// The hotbar's slots as widgets: click selects, right click clears, a
/// drop puts the dragged item there (a slot dragged here swaps).
fn hotbar(
    ctx: &egui::Context,
    hud: &mut Hud,
    inputs: &mut HudInputs<'_>,
    actions: &mut HudActions,
) {
    let (strip, rects) = slot_rects(ctx.viewport_rect(), &hud.theme);
    let mut scratch = std::mem::take(&mut hud.scratch);
    let theme = hud.theme.clone();
    let colors = theme.hud;
    egui::Area::new(Id::new("hud-hotbar-edit"))
        .order(Order::Foreground)
        .fixed_pos(strip.min)
        .show(ctx, |ui| {
            voxel::draw(
                ui.painter(),
                &theme,
                strip,
                Look::new(Part::Strip, State::default()),
            );
            for (i, r) in rects.iter().enumerate() {
                let resp = ui.allocate_rect(*r, Sense::click_and_drag());
                let item = hud.hotbar.slots[i];
                paint_slot(
                    ui.painter(),
                    *r,
                    item.and_then(|k| inputs.items.items().get(k)),
                    inputs.materials,
                    State::of(&resp, i == hud.hotbar.selected),
                    &mut scratch,
                    &theme,
                );
                if let Some(k) = item {
                    resp.dnd_set_drag_payload(Drag {
                        item: k,
                        from: Some(i),
                    });
                }
                if let Some(d) = resp.dnd_release_payload::<Drag>() {
                    if let Some(from) = d.from {
                        hud.hotbar.slots.swap(from, i);
                    } else {
                        hud.hotbar.set(i, Some(d.item));
                    }
                    actions.save = true;
                    actions.reselect = true;
                } else if resp.clicked() {
                    hud.hotbar.select(i, inputs.now);
                    actions.reselect = true;
                } else if resp.secondary_clicked() {
                    hud.hotbar.set(i, None);
                    actions.save = true;
                    actions.reselect |= i == hud.hotbar.selected;
                }
            }
            paint_keys(ui.painter(), &theme, strip, &rects);
            if let Some(item) = hud.hotbar.item(inputs.items) {
                item_line(item, inputs, &mut scratch);
                let painter = ui.painter();
                let galley = painter.layout_no_wrap(
                    scratch.clone(),
                    theme.font(14.0 * theme.scale),
                    colors.text,
                );
                let at = name_rect(&theme, strip, galley.size().x).center();
                painter.galley(at - galley.size() * 0.5, galley, colors.text);
            }
        });
    hud.scratch = scratch;
}

/// The dragged item follows the pointer.
fn dragged(ctx: &egui::Context, hud: &mut Hud, inputs: &HudInputs<'_>) {
    let (Some(d), Some(pos)) = (DragAndDrop::payload::<Drag>(ctx), ctx.pointer_latest_pos()) else {
        return;
    };
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("hud-drag")));
    let theme = hud.theme.clone();
    let rect = Rect::from_center_size(pos, Vec2::splat(SLOT_PT * 0.8 * theme.scale));
    paint_slot(
        &painter,
        rect,
        inputs.items.items().get(d.item),
        inputs.materials,
        State {
            hovered: true,
            ..State::default()
        },
        &mut hud.scratch,
        &theme,
    );
}
