//! The game's menu and HUD look (`ui.toml`; `docs/systems/gui.md`
//! "Theme", `docs/systems/extending.md` "The menus' theme").
//!
//! A [`UiTheme`] is data only: colours, corner radii, spacing, text sizes
//! and an optional font file. The client turns it into its UI toolkit's
//! style (the reference client: `lithium-app`'s `menu/theme.rs`, egui), so
//! this crate never depends on a UI library. A pack without `ui.toml`
//! gets [`UiTheme::default`], a plain dark theme.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// Why `ui.toml` was refused.
#[derive(Debug, Error, PartialEq)]
pub enum UiThemeError {
    /// Not valid TOML for the schema (unknown keys included).
    #[error("{0}")]
    Parse(String),
    /// A size is negative, not finite, or out of its range.
    #[error("{key} = {value}: {why}")]
    Size {
        /// The key.
        key: &'static str,
        /// The value given.
        value: f32,
        /// The accepted range.
        why: String,
    },
    /// The font path is absolute or leaves the pack directory.
    #[error("font = {0:?}: must be a path inside the pack directory")]
    FontPath(String),
}

/// An sRGB colour with straight (not premultiplied) alpha, written
/// `"#rrggbb"` or `"#rrggbbaa"` in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    /// An opaque colour.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }

    /// A colour with alpha `a`.
    pub const fn with_alpha(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self([r, g, b, a])
    }

    /// Parse `#rrggbb` or `#rrggbbaa`.
    pub fn parse(s: &str) -> Option<Self> {
        let hex = s.strip_prefix('#')?;
        if !(hex.len() == 6 || hex.len() == 8) || !hex.is_ascii() {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        let a = if hex.len() == 8 { byte(6)? } else { 255 };
        Some(Self([byte(0)?, byte(2)?, byte(4)?, a]))
    }

    /// `#rrggbb`, or `#rrggbbaa` when not opaque.
    pub fn to_hex(self) -> String {
        let [r, g, b, a] = self.0;
        if a == 255 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
        }
    }
}

impl Serialize for Rgba {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgba::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "{s:?} is not a colour: write \"#rrggbb\" or \"#rrggbbaa\""
            ))
        })
    }
}

/// The theme's colours.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiColors {
    /// Drawn over the whole view behind a menu (dims the world).
    pub backdrop: Rgba,
    /// Menu panels.
    pub panel: Rgba,
    /// The panels' border.
    pub panel_border: Rgba,
    /// Text.
    pub text: Rgba,
    /// Secondary text (hints, dates).
    pub text_weak: Rgba,
    /// Titles, the selected tab, the radial menu's choice, sliders.
    pub accent: Rgba,
    /// Buttons at rest.
    pub button: Rgba,
    /// Buttons under the pointer.
    pub button_hover: Rgba,
    /// Buttons while pressed.
    pub button_active: Rgba,
    /// Text fields and slider rails.
    pub field: Rgba,
    /// Warnings (a key bound twice).
    pub warning: Rgba,
    /// Errors (a failed save).
    pub error: Rgba,
    /// The HUD's strips (top line, hotbar, radial menu).
    pub hud_panel: Rgba,
    /// The HUD's text.
    pub hud_text: Rgba,
    /// The selected hotbar slot's outline.
    pub hud_selected: Rgba,
}

impl Default for UiColors {
    fn default() -> Self {
        Self {
            backdrop: Rgba::with_alpha(0, 0, 0, 110),
            panel: Rgba::with_alpha(18, 20, 24, 235),
            panel_border: Rgba::with_alpha(255, 255, 255, 40),
            text: Rgba::rgb(230, 230, 230),
            text_weak: Rgba::rgb(150, 154, 160),
            accent: Rgba::rgb(110, 160, 230),
            button: Rgba::rgb(40, 44, 52),
            button_hover: Rgba::rgb(56, 62, 72),
            button_active: Rgba::rgb(80, 110, 160),
            field: Rgba::rgb(12, 13, 16),
            warning: Rgba::rgb(240, 200, 80),
            error: Rgba::rgb(240, 100, 90),
            hud_panel: Rgba::with_alpha(0, 0, 0, 150),
            hud_text: Rgba::rgb(235, 235, 230),
            hud_selected: Rgba::rgb(255, 255, 255),
        }
    }
}

/// How buttons, slots, fields and panels are drawn. No style changes a
/// widget's size between states (rest, hover, pressed, selected).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiStyle {
    /// Flat fills with rounded corners (`panel_radius`, `button_radius`).
    #[default]
    Flat,
    /// Square, crisp boxes: a solid fill inside an outline `border_width`
    /// wide, snapped to whole screen pixels, no anti-aliasing.
    Sharp,
}

impl UiStyle {
    /// Every style.
    pub const ALL: [UiStyle; 2] = [UiStyle::Flat, UiStyle::Sharp];

    /// The name `ui.toml` uses.
    pub fn name(self) -> &'static str {
        match self {
            UiStyle::Flat => "flat",
            UiStyle::Sharp => "sharp",
        }
    }
}

/// The drawing style, corner radii and stroke widths, in points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiShape {
    /// How widgets and panels are drawn.
    pub style: UiStyle,
    /// Every size of the menus and HUD (text, spacing, slots, radii,
    /// borders) multiplied by this (0.5 to 3).
    pub scale: f32,
    /// Menu panels' corner radius (0 to 32; flat only).
    pub panel_radius: f32,
    /// Buttons' and fields' corner radius (0 to 32; flat only).
    pub button_radius: f32,
    /// Panel and button border width (0 to 8).
    pub border_width: f32,
}

impl Default for UiShape {
    fn default() -> Self {
        Self {
            style: UiStyle::Flat,
            scale: 1.0,
            panel_radius: 6.0,
            button_radius: 4.0,
            border_width: 1.0,
        }
    }
}

/// Spacing, in points.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiSpacing {
    /// Gap between widgets, horizontal and vertical (0 to 64).
    pub item: [f32; 2],
    /// Padding inside buttons, horizontal and vertical (0 to 64).
    pub button_padding: [f32; 2],
    /// Margin inside menu panels (0 to 64).
    pub panel_margin: f32,
    /// Width of a menu's panel (200 to 1600).
    pub menu_width: f32,
}

impl Default for UiSpacing {
    fn default() -> Self {
        Self {
            item: [8.0, 6.0],
            button_padding: [12.0, 5.0],
            panel_margin: 16.0,
            menu_width: 460.0,
        }
    }
}

/// Text sizes, in points (6 to 120 each).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiText {
    /// The title screen's game name.
    pub title: f32,
    /// A menu's heading.
    pub heading: f32,
    /// Labels and fields.
    pub body: f32,
    /// Button labels.
    pub button: f32,
    /// Hints and small print.
    pub small: f32,
}

impl Default for UiText {
    fn default() -> Self {
        Self {
            title: 36.0,
            heading: 22.0,
            body: 15.0,
            button: 16.0,
            small: 12.0,
        }
    }
}

/// The menus' and HUD's look (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiTheme {
    /// The game's name on the title screen ("" uses the pack's name).
    pub title: String,
    /// A line under the title ("" none).
    pub subtitle: String,
    /// A TrueType or OpenType font file inside the pack directory for
    /// the menus and HUD ("" keeps the toolkit's font).
    pub font: String,
    /// A font file inside the pack directory for the title screen's game
    /// name ("" uses `font`).
    pub logo_font: String,
    /// Colours.
    pub colors: UiColors,
    /// Corners and borders.
    pub shape: UiShape,
    /// Spacing.
    pub spacing: UiSpacing,
    /// Text sizes.
    pub text: UiText,
}

/// Refuse `value` for `key` outside `lo..=hi`.
fn check(key: &'static str, value: f32, lo: f32, hi: f32) -> Result<(), UiThemeError> {
    if value.is_finite() && (lo..=hi).contains(&value) {
        Ok(())
    } else {
        Err(UiThemeError::Size {
            key,
            value,
            why: format!("outside {lo}..={hi}"),
        })
    }
}

impl UiTheme {
    /// Parse and check `ui.toml`.
    pub fn from_toml(text: &str) -> Result<Self, UiThemeError> {
        let t: Self = toml::from_str(text).map_err(|e| UiThemeError::Parse(e.to_string()))?;
        t.validate()?;
        Ok(t)
    }

    /// Check sizes and the font path.
    pub fn validate(&self) -> Result<(), UiThemeError> {
        let s = &self.shape;
        check("shape.panel_radius", s.panel_radius, 0.0, 32.0)?;
        check("shape.button_radius", s.button_radius, 0.0, 32.0)?;
        check("shape.border_width", s.border_width, 0.0, 8.0)?;
        check("shape.scale", s.scale, 0.5, 3.0)?;
        let p = &self.spacing;
        for v in p.item {
            check("spacing.item", v, 0.0, 64.0)?;
        }
        for v in p.button_padding {
            check("spacing.button_padding", v, 0.0, 64.0)?;
        }
        check("spacing.panel_margin", p.panel_margin, 0.0, 64.0)?;
        check("spacing.menu_width", p.menu_width, 200.0, 1600.0)?;
        let t = &self.text;
        for (key, v) in [
            ("text.title", t.title),
            ("text.heading", t.heading),
            ("text.body", t.body),
            ("text.button", t.button),
            ("text.small", t.small),
        ] {
            check(key, v, 6.0, 120.0)?;
        }
        for font in [&self.font, &self.logo_font] {
            let escapes = std::path::Path::new(font).components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            });
            if escapes {
                return Err(UiThemeError::FontPath(font.clone()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_parse_and_print() {
        assert_eq!(Rgba::parse("#102030"), Some(Rgba::rgb(16, 32, 48)));
        assert_eq!(
            Rgba::parse("#10203080"),
            Some(Rgba::with_alpha(16, 32, 48, 128))
        );
        for bad in ["102030", "#10203", "#1020304", "#gg2030", "#ééé"] {
            assert_eq!(Rgba::parse(bad), None, "{bad}");
        }
        for c in [Rgba::rgb(1, 2, 3), Rgba::with_alpha(250, 0, 9, 7)] {
            assert_eq!(Rgba::parse(&c.to_hex()), Some(c));
        }
    }

    #[test]
    fn an_empty_file_is_the_default_and_a_full_one_round_trips() {
        assert_eq!(UiTheme::from_toml("").unwrap(), UiTheme::default());
        let mut t = UiTheme {
            title: "Game".into(),
            ..Default::default()
        };
        t.colors.accent = Rgba::with_alpha(1, 2, 3, 4);
        t.text.body = 18.0;
        let text = toml::to_string(&t).unwrap();
        assert_eq!(UiTheme::from_toml(&text).unwrap(), t);
    }

    #[test]
    fn unknown_keys_bad_colours_sizes_and_fonts_are_refused() {
        for bad in [
            "colour = 1",
            "[colors]\naccent = \"#123\"",
            "[colors]\nshade = \"#123456\"",
            "[text]\nbody = 2.0",
            "[spacing]\nmenu_width = 50.0",
            "[shape]\nborder_width = -1.0",
            "font = \"../x.ttf\"",
            "font = \"/etc/x.ttf\"",
        ] {
            assert!(UiTheme::from_toml(bad).is_err(), "{bad}");
        }
        assert!(UiTheme::from_toml("font = \"fonts/x.ttf\"").is_ok());
    }
}
