//! The hotbar at the bottom centre: nine slots, the selected one outlined,
//! the held item's name and parameter fading in above it on a change.
//! Painted without input while playing ([`paint`]); the inventory draws
//! the same slots as widgets ([`slot_rects`], [`paint_slot`]). Layout
//! maths: `docs/systems/gui-math.md` §1.

use std::fmt::Write as _;

use egui::{Align2, Color32, Id, LayerId, Order, Painter, Pos2, Rect, Vec2};
use lithium_content::{HOTBAR_SLOTS, Item, ItemUse};
use lithium_core::MaterialRegistry;
use lithium_core::destruct::MAX_REACH_M;
use lithium_core::materials::{FLAG_LIQUID, FLAG_TRANSLUCENT};

use super::{Hud, HudInputs, ITEM_NAME, fade};
use crate::edit_overlay::srgb;
use crate::menu::layout;
use crate::menu::theme::Theme;
use crate::menu::voxel::{self, Look, Part, State};

/// Slot side at scale 1 (points), rounded to whole layout units.
pub(super) const SLOT_PT: f32 = 44.0;

/// The strip and each slot's rectangle for a window `viewport`: slots a
/// unit apart and the theme's inset inside the strip, which sits on the
/// keys' line ([`paint_keys`]); scaled down to fit a narrow window (never
/// up).
pub(super) fn slot_rects(viewport: Rect, theme: &Theme) -> (Rect, [Rect; HOTBAR_SLOTS]) {
    let n = HOTBAR_SLOTS as f32;
    let slot = layout::units(theme, SLOT_PT * theme.scale);
    let full = n * slot + (n - 1.0) * theme.unit + 2.0 * theme.inset;
    let k = ((viewport.width() - 2.0 * theme.gap) / full).clamp(0.25, 1.0);
    let (slot, gap, pad) = (slot * k, theme.unit * k, theme.inset * k);
    let size = Vec2::new(full * k, slot + 2.0 * pad);
    let strip = Rect::from_min_size(
        Pos2::new(
            viewport.center().x - size.x * 0.5,
            viewport.bottom() - keys_h(theme) - size.y,
        ),
        size,
    );
    let rects = std::array::from_fn(|i| {
        Rect::from_min_size(
            strip.min + Vec2::new(pad + i as f32 * (slot + gap), pad),
            Vec2::splat(slot),
        )
    });
    (strip, rects)
}

/// The keys' font: the theme's small text.
fn key_font(theme: &Theme) -> egui::FontId {
    theme.style.text_styles[&egui::TextStyle::Small].clone()
}

/// The room under the strip: a unit, the keys' line, a gap.
fn keys_h(theme: &Theme) -> f32 {
    theme.unit + layout::units(theme, key_font(theme).size * 1.25) + theme.gap
}

/// The slots' keys (1 to 9) a unit under the strip, each centred under
/// its slot, never on it.
pub(super) fn paint_keys(painter: &Painter, theme: &Theme, strip: Rect, rects: &[Rect]) {
    let y = strip.bottom() + theme.unit;
    for (i, r) in rects.iter().enumerate() {
        painter.text(
            Pos2::new(r.center().x, y),
            Align2::CENTER_TOP,
            i + 1,
            key_font(theme),
            theme.hud.text.gamma_multiply(0.6),
        );
    }
}

/// Where the held item's name goes: one control high, a gap above the
/// strip, as wide as `text_w` needs.
pub(super) fn name_rect(theme: &Theme, strip: Rect, text_w: f32) -> Rect {
    let w = layout::units(theme, text_w + 2.0 * (theme.inset + theme.unit));
    Rect::from_center_size(
        Pos2::new(
            strip.center().x,
            strip.top() - theme.gap - theme.control_h * 0.5,
        ),
        Vec2::new(w, theme.control_h),
    )
}

/// A material's swatch colour: its albedo, or for clear glass (black
/// albedo, translucent, not a liquid) its tint, half transparent.
pub(super) fn swatch(materials: &MaterialRegistry, id: u8) -> Color32 {
    let m = materials.get(id);
    let clear = m.flags & FLAG_TRANSLUCENT != 0
        && m.flags & FLAG_LIQUID == 0
        && m.albedo.iter().all(|&c| c < 0.02);
    if clear {
        return srgb(m.tint).gamma_multiply(0.5);
    }
    srgb(m.albedo)
}

/// The tile colour of a non-material item.
fn tool_fill(item: &Item) -> Color32 {
    match item.use_ {
        ItemUse::Break { .. } | ItemUse::Flatten | ItemUse::Objects | ItemUse::Build => {
            Color32::from_rgb(70, 78, 92)
        }
        _ => Color32::from_rgb(96, 78, 58),
    }
}

/// The text on a non-material tile: the item's icon, else the first two
/// letters of its label.
fn icon_text(item: &Item, out: &mut String) {
    out.clear();
    match &item.icon {
        Some(i) => out.push_str(i),
        None => {
            let mut c = item.label.chars();
            out.extend(c.next().map(|c| c.to_ascii_uppercase()));
            out.extend(c.next());
        }
    }
}

/// Paint one slot in the theme's style: the box (gold ring when
/// `state` is selected, lighter when hovered; never another size), the
/// item's swatch or tile, the theme's inset inside it.
pub(super) fn paint_slot(
    painter: &Painter,
    rect: Rect,
    item: Option<&Item>,
    materials: &MaterialRegistry,
    state: State,
    scratch: &mut String,
    theme: &Theme,
) {
    let colors = &theme.hud;
    voxel::draw(painter, theme, rect, Look::new(Part::Slot, state));
    let inner = rect.shrink(theme.inset.min(rect.width() * 0.25));
    if let Some(item) = item {
        let material = match &item.use_ {
            ItemUse::Brush { material } => materials.id_of(material),
            _ => None,
        };
        match material {
            Some(m) => {
                let c = swatch(materials, m);
                voxel::block(painter, theme, inner, c);
                // A dithered quarter: the material's variation, hinted.
                let q = Rect::from_min_size(inner.min, inner.size() * 0.5);
                painter.rect_filled(q, 0.0, Color32::from_white_alpha(14));
                painter.rect_filled(
                    q.translate(inner.size() * 0.5),
                    0.0,
                    Color32::from_black_alpha(18),
                );
            }
            None => {
                voxel::block(painter, theme, inner, tool_fill(item));
                icon_text(item, scratch);
                painter.text(
                    inner.center(),
                    Align2::CENTER_CENTER,
                    scratch.as_str(),
                    theme.font(inner.height() * 0.45),
                    colors.text,
                );
            }
        }
    }
}

/// The held item's line: its label and what the wheel or the brush sets.
pub(super) fn item_line(item: &Item, inputs: &HudInputs<'_>, out: &mut String) {
    let b = &inputs.edit.brush;
    out.clear();
    out.push_str(&item.label);
    let _ = match &item.use_ {
        ItemUse::Brush { .. } => write!(
            out,
            "  ·  {} r {:.1} m{}",
            b.shape.name(),
            b.radius,
            if b.flatten { ", flatten" } else { "" }
        ),
        ItemUse::Flatten => write!(
            out,
            "  ·  r {:.1} m, right lays {}",
            b.radius,
            inputs.materials.name(b.material).unwrap_or("?")
        ),
        ItemUse::Objects => match inputs.edit.carry.held {
            Some(_) => write!(out, "  ·  carrying: left throws, right drops"),
            None => write!(
                out,
                "  ·  right picks up, {} r {:.1} m",
                b.shape.name(),
                b.radius
            ),
        },
        ItemUse::Break { .. } => write!(
            out,
            "  ·  force {:.2}, reach {:.1} m",
            b.breaking.force,
            (1.5 * b.breaking.force).min(MAX_REACH_M)
        ),
        _ => Ok(()),
    };
}

/// Paint the hotbar (no input: the mouse is grabbed or free for the
/// view) and the fading name above it.
pub(super) fn paint(ctx: &egui::Context, hud: &mut Hud, inputs: &HudInputs<'_>) {
    let painter = ctx.layer_painter(LayerId::new(Order::Background, Id::new("hud-hotbar")));
    let theme = hud.theme.clone();
    let (strip, rects) = slot_rects(ctx.viewport_rect(), &theme);
    let colors = theme.hud;
    voxel::draw(
        &painter,
        &theme,
        strip,
        Look::new(Part::Strip, State::default()),
    );
    let mut icon = std::mem::take(&mut hud.scratch);
    for (i, r) in rects.iter().enumerate() {
        let item = hud.hotbar.slots[i].and_then(|k| inputs.items.items().get(k));
        let state = State {
            selected: i == hud.hotbar.selected,
            ..State::default()
        };
        paint_slot(
            &painter,
            *r,
            item,
            inputs.materials,
            state,
            &mut icon,
            &theme,
        );
    }
    paint_keys(&painter, &theme, strip, &rects);
    let alpha = fade(hud.hotbar.changed, ITEM_NAME, inputs.now);
    if alpha > 0.0
        && let Some(item) = hud.hotbar.item(inputs.items)
    {
        item_line(item, inputs, &mut icon);
        let galley = painter.layout_no_wrap(
            icon.clone(),
            theme.font(14.0 * theme.scale),
            colors.text.gamma_multiply(alpha),
        );
        let r = name_rect(&theme, strip, galley.size().x);
        voxel::draw(
            &painter,
            &theme,
            r,
            Look {
                part: Part::Strip,
                state: State::default(),
                alpha,
            },
        );
        painter.galley(r.center() - galley.size() * 0.5, galley, colors.text);
    }
    hud.scratch = icon;
}
