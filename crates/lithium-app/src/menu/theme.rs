//! The pack's `ui.toml` ([`lithium_content::UiTheme`]) as egui values:
//! the style the game menus draw with, the HUD's colours, the box
//! styles' sizes ([`super::voxel`]), all multiplied by `shape.scale`, and
//! the fonts (`docs/systems/gui.md`
//! "Theme"). The F1 overlay, the A/B panel and the other dev windows keep
//! egui's default style: the menus set [`Theme::style`] on their own
//! `Ui`s only, and pack fonts are families of their own
//! ([`THEME_FAMILY`], [`LOGO_FAMILY`]) the default text styles never name.
//!
//! No widget state changes a widget's size: egui's hover and press
//! growth (`expansion`) is off and every state strokes as wide.

use std::sync::Arc;

use egui::{
    Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, Style, TextStyle, Vec2, Visuals,
};
use lithium_content::{ContentPack, Rgba, UiStyle, UiTheme};

use crate::hud::HudColors;

/// The layout unit at scale 1, in points.
pub(crate) const UNIT_PT: f32 = 4.0;

/// The font family the pack's `font` is installed as.
pub(crate) const THEME_FAMILY: &str = "theme";
/// The font family the pack's `logo_font` is installed as.
pub(crate) const LOGO_FAMILY: &str = "logo";

/// `c` as an egui colour.
pub(crate) fn color(c: Rgba) -> Color32 {
    let [r, g, b, a] = c.0;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Which pack fonts were installed ([`install_fonts`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Fonts {
    /// `font`, as [`THEME_FAMILY`].
    pub body: bool,
    /// `logo_font`, as [`LOGO_FAMILY`].
    pub logo: bool,
}

/// The resolved theme.
#[derive(Debug, Clone)]
pub(crate) struct Theme {
    /// The menus' style.
    pub style: Arc<Style>,
    /// How boxes are drawn.
    pub look: UiStyle,
    /// What every size was multiplied by; the HUD and console multiply
    /// their own sizes by it.
    pub scale: f32,
    /// The game's name on the title screen.
    pub title: String,
    /// The line under it.
    pub subtitle: String,
    /// Dims the world behind a menu.
    pub backdrop: Color32,
    /// Menu panels (other styles than flat: the fill's tint).
    pub panel: Color32,
    /// Panel and button borders: the outline's colour and the smooth and
    /// flat styles' width.
    pub border: Stroke,
    /// Titles, the selected tab, the radial's choice, what is pressed.
    pub accent: Color32,
    /// Buttons at rest (other styles than flat: the fill's tint).
    pub button: Color32,
    /// Buttons under the pointer.
    pub button_hover: Color32,
    /// Buttons pressed or selected.
    pub button_active: Color32,
    /// Text fields.
    pub field: Color32,
    /// Secondary text.
    pub text_weak: Color32,
    /// Warnings.
    pub warning: Color32,
    /// Errors.
    pub error: Color32,
    /// Panels' corner radius (flat and smooth styles).
    pub panel_radius: CornerRadius,
    /// Buttons' corner radius (flat and smooth styles).
    pub button_radius: CornerRadius,
    /// The layout unit: every size and gap below is a whole number of
    /// them ([`super::layout`], `docs/systems/gui.md` "Layout rules").
    pub unit: f32,
    /// The gap between widgets.
    pub gap: f32,
    /// A box's outline width (the sharp style's two bands).
    pub outline: f32,
    /// How far a nested box stays inside its parent's edge: the outline
    /// in whole units.
    pub inset: f32,
    /// The height of every button, tab, field, toggle and form row.
    pub control_h: f32,
    /// The width of a form's label column.
    pub label_w: f32,
    /// The width of a slider's value box.
    pub value_w: f32,
    /// Panels' inner margin.
    pub margin: f32,
    /// A menu panel's width in points.
    pub menu_width: f32,
    /// Title text size.
    pub title_pt: f32,
    /// Heading text size.
    pub heading_pt: f32,
    /// The HUD's colours.
    pub hud: HudColors,
    /// The font family menus use (the pack font's, or egui's).
    pub family: FontFamily,
    /// The title's font family (the logo font's, else [`Self::family`]).
    pub logo_family: FontFamily,
}

impl Default for Theme {
    /// The plain theme of a pack without `ui.toml`.
    fn default() -> Self {
        Self::new(&UiTheme::default(), "Lithium", Fonts::default())
    }
}

impl Theme {
    /// The theme of `t` for a pack called `pack`; `fonts` says which pack
    /// fonts were installed ([`install_fonts`]).
    pub(crate) fn new(t: &UiTheme, pack: &str, fonts: Fonts) -> Self {
        let c = &t.colors;
        let family = if fonts.body {
            FontFamily::Name(THEME_FAMILY.into())
        } else {
            FontFamily::Proportional
        };
        let logo_family = if fonts.logo {
            FontFamily::Name(LOGO_FAMILY.into())
        } else {
            family.clone()
        };
        let k = t.shape.scale;
        let flat = t.shape.style == UiStyle::Flat;
        let radius = |r: f32| {
            if flat {
                CornerRadius::same((r * k).round().clamp(0.0, 255.0) as u8)
            } else {
                CornerRadius::ZERO
            }
        };
        let edge = t.shape.border_width * k;
        let border = Stroke::new(edge, color(c.panel_border));
        let text = color(c.text);
        let accent = color(c.accent);
        let mut style = Style {
            visuals: Visuals::dark(),
            ..Style::default()
        };
        let v = &mut style.visuals;
        v.override_text_color = Some(text);
        v.weak_text_color = Some(color(c.text_weak));
        v.panel_fill = color(c.panel);
        v.window_fill = color(c.panel);
        v.window_stroke = border;
        v.window_corner_radius = radius(t.shape.panel_radius);
        v.menu_corner_radius = radius(t.shape.button_radius);
        // Slider rails: darker than the field, so they show on a panel of
        // the same colour.
        v.extreme_bg_color = color(c.field).linear_multiply(0.45).to_opaque();
        v.text_edit_bg_color = Some(color(c.field));
        v.faint_bg_color = color(c.button);
        v.hyperlink_color = accent;
        v.warn_fg_color = color(c.warning);
        v.error_fg_color = color(c.error);
        v.selection.bg_fill = accent.gamma_multiply(0.6);
        v.selection.stroke = Stroke::new(1.0, text);
        v.slider_trailing_fill = true;
        if !flat {
            v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
        }
        let button = radius(t.shape.button_radius);
        let w = &mut v.widgets;
        // One stroke width and no growth in every state. Flat: hover
        // lightens the fill, pressing darkens it and turns the edge gold.
        // The others: the fill never changes; hover lightens the edge,
        // pressing turns it gold.
        let [rest, hover, active] = if flat {
            [c.button, c.button_hover, c.button_active]
        } else {
            [c.button; 3]
        };
        let hover_edge = if flat {
            border.color
        } else {
            color(c.button_hover)
        };
        for (state, fill, edge_color) in [
            (&mut w.inactive, rest, border.color),
            (&mut w.hovered, hover, hover_edge),
            (&mut w.active, active, accent),
            (&mut w.open, active, accent),
        ] {
            state.bg_fill = color(fill);
            state.weak_bg_fill = color(fill);
            state.corner_radius = button;
            state.bg_stroke = Stroke::new(edge, edge_color);
            state.fg_stroke = Stroke::new(1.5, text);
            state.expansion = 0.0;
        }
        w.noninteractive.bg_fill = color(c.panel);
        w.noninteractive.weak_bg_fill = color(c.panel);
        w.noninteractive.bg_stroke = border;
        w.noninteractive.corner_radius = button;
        w.noninteractive.fg_stroke = Stroke::new(1.0, text);
        w.noninteractive.expansion = 0.0;
        // The layout grid: every size is a whole number of units, so
        // gaps, rows and columns line up on every screen.
        let unit = UNIT_PT * k;
        let near = |v: f32| (v / unit).round().max(1.0) * unit;
        let up = |v: f32| (v / unit).ceil().max(1.0) * unit;
        let outline = if flat { edge } else { 2.0 * edge };
        let gap = near(t.spacing.item[1] * k);
        let inset = up(outline);
        let control_h = up(t.text.button * k * 1.25 + 2.0 * outline);
        let margin = near(t.spacing.panel_margin * k).max(inset);
        let menu_width = near(t.spacing.menu_width * k);
        let s = &mut style.spacing;
        s.item_spacing = Vec2::splat(gap);
        // Buttons are sized by the layout (one control high); the padding
        // only keeps text off the outline.
        s.button_padding = Vec2::new(up(t.spacing.button_padding[0] * k).max(inset), 0.0);
        s.window_margin = Margin::same(margin.round().clamp(0.0, 127.0) as i8);
        s.slider_width = 220.0 * k;
        s.combo_width = 220.0 * k;
        s.text_edit_width = 260.0 * k;
        s.icon_width *= k;
        s.icon_width_inner *= k;
        s.icon_spacing *= k;
        s.interact_size *= k;
        s.interact_size.y = control_h;
        let pt = |size: f32| size * k;
        let sizes = &t.text;
        style.text_styles = [
            (
                TextStyle::Small,
                FontId::new(pt(sizes.small), family.clone()),
            ),
            (TextStyle::Body, FontId::new(pt(sizes.body), family.clone())),
            (
                TextStyle::Button,
                FontId::new(pt(sizes.button), family.clone()),
            ),
            (
                TextStyle::Heading,
                FontId::new(pt(sizes.heading), family.clone()),
            ),
            (TextStyle::Monospace, FontId::monospace(pt(sizes.body))),
        ]
        .into();
        Self {
            style: Arc::new(style),
            look: t.shape.style,
            scale: k,
            title: if t.title.is_empty() {
                pack.to_owned()
            } else {
                t.title.clone()
            },
            subtitle: t.subtitle.clone(),
            backdrop: color(c.backdrop),
            panel: color(c.panel),
            border,
            accent,
            button: color(c.button),
            button_hover: color(c.button_hover),
            button_active: color(c.button_active),
            field: color(c.field),
            text_weak: color(c.text_weak),
            warning: color(c.warning),
            error: color(c.error),
            panel_radius: radius(t.shape.panel_radius),
            button_radius: button,
            unit,
            gap,
            outline,
            inset,
            control_h,
            label_w: near(menu_width * 0.4),
            value_w: 4.0 * control_h,
            margin,
            menu_width,
            title_pt: pt(t.text.title),
            heading_pt: pt(t.text.heading),
            hud: HudColors {
                panel: color(c.hud_panel),
                text: color(c.hud_text),
                selected: color(c.hud_selected),
            },
            family,
            logo_family,
        }
    }

    /// A font of `size` points in the theme's family.
    pub(crate) fn font(&self, size: f32) -> FontId {
        FontId::new(size, self.family.clone())
    }
}

/// Install the pack fonts `ui.toml` names (`font`, `logo_font`) as
/// [`THEME_FAMILY`] and [`LOGO_FAMILY`], each falling back to egui's
/// fonts for missing glyphs; the built-in pack's are built into the
/// binary. Returns which were installed; a missing or unreadable file is
/// logged and that family is not installed.
pub(crate) fn install_fonts(ctx: &egui::Context, pack: &ContentPack) -> Fonts {
    let t = &pack.ui;
    let mut defs = egui::FontDefinitions::default();
    let fallback: Vec<String> = defs
        .families
        .get(&FontFamily::Proportional)
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let mut add = |file: &str, family: &str| {
        if file.is_empty() {
            return false;
        }
        match pack.font_bytes(file) {
            Ok(bytes) => {
                defs.font_data.insert(
                    family.into(),
                    Arc::new(egui::FontData::from_owned(bytes.into_owned())),
                );
                let mut list = vec![family.to_owned()];
                list.extend(fallback.iter().cloned());
                defs.families.insert(FontFamily::Name(family.into()), list);
                log::info!("ui: {family} font {file}");
                true
            }
            Err(e) => {
                log::warn!("ui.toml: font {file:?}: {e}; using the default font");
                false
            }
        }
    };
    let fonts = Fonts {
        body: add(&t.font, THEME_FAMILY),
        logo: add(&t.logo_font, LOGO_FAMILY),
    };
    if fonts.body || fonts.logo {
        ctx.set_fonts(defs);
    }
    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_theme_reaches_the_style_and_the_hud() {
        let mut t = UiTheme::default();
        t.colors.accent = Rgba::rgb(1, 2, 3);
        t.colors.hud_text = Rgba::with_alpha(9, 8, 7, 128);
        t.text.body = 19.0;
        t.shape.button_radius = 7.0;
        let theme = Theme::new(&t, "pack", Fonts::default());
        assert_eq!(theme.title, "pack", "an empty title is the pack's name");
        assert_eq!(theme.accent, Color32::from_rgb(1, 2, 3));
        assert_eq!(
            theme.hud.text,
            Color32::from_rgba_unmultiplied(9, 8, 7, 128)
        );
        assert_eq!(theme.style.text_styles[&TextStyle::Body].size, 19.0);
        assert_eq!(
            theme.style.visuals.widgets.inactive.corner_radius,
            CornerRadius::same(7)
        );
        assert_eq!(theme.family, FontFamily::Proportional);
        assert_eq!(theme.logo_family, FontFamily::Proportional);
        let fonts = Fonts {
            body: true,
            logo: true,
        };
        let with_font = Theme::new(&t, "pack", fonts);
        assert_eq!(
            with_font.style.text_styles[&TextStyle::Button].family,
            FontFamily::Name(THEME_FAMILY.into())
        );
        assert_eq!(with_font.logo_family, FontFamily::Name(LOGO_FAMILY.into()));
        t.shape.style = UiStyle::Sharp;
        let sharp = Theme::new(&t, "pack", fonts);
        assert_eq!(
            sharp.style.visuals.widgets.inactive.corner_radius,
            CornerRadius::ZERO,
            "the sharp style's egui widgets are square"
        );
        assert_eq!(sharp.border.width, t.shape.border_width);
        t.shape.scale = 1.5;
        let big = Theme::new(&t, "pack", Fonts::default());
        assert_eq!(big.style.text_styles[&TextStyle::Body].size, 19.0 * 1.5);
        assert_eq!(big.menu_width, theme.menu_width * 1.5);
    }

    /// Hover, press and an open combo box neither grow a widget nor
    /// widen its edge, in every style.
    #[test]
    fn no_state_changes_a_widgets_size() {
        for look in UiStyle::ALL {
            let mut t = UiTheme::default();
            t.shape.style = look;
            let theme = Theme::new(&t, "pack", Fonts::default());
            let w = &theme.style.visuals.widgets;
            let width = w.inactive.bg_stroke.width;
            for (name, s) in [
                ("inactive", &w.inactive),
                ("hovered", &w.hovered),
                ("active", &w.active),
                ("open", &w.open),
            ] {
                assert_eq!(s.expansion, 0.0, "{look:?} {name}");
                assert_eq!(s.bg_stroke.width, width, "{look:?} {name}");
                assert_eq!(s.fg_stroke.width, 1.5, "{look:?} {name}");
            }
        }
    }

    /// The default pack's fonts are built into the binary, so its menus
    /// have them without its directory.
    #[test]
    fn the_default_packs_fonts_are_built_in() {
        let pack = ContentPack::builtin();
        assert!(!pack.ui.font.is_empty() && !pack.ui.logo_font.is_empty());
        let ctx = egui::Context::default();
        assert_eq!(
            install_fonts(&ctx, &pack),
            Fonts {
                body: true,
                logo: true
            }
        );
    }
}
