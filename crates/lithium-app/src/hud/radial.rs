//! The hold-Q radial menu: holding the tool options key opens a ring of the
//! held item's options around the crosshair; the mouse (still grabbed) aims
//! at one and releasing the key picks it. A tap keeps the old cycle
//! (`App::tool_options`). Layout and the pick's maths:
//! `docs/systems/gui-math.md` §9.

use std::f32::consts::TAU;
use std::time::{Duration, Instant};

use egui::{Align2, Id, LayerId, Order, Pos2, Rect, Stroke, Vec2};
use glam::Vec2 as Aim;

use crate::brush::BrushShape;
use crate::menu::theme::Theme;
use crate::menu::voxel::{self, Look, Part, State};

/// How long the key is held before the ring opens (shorter is a tap).
pub(crate) const HOLD: Duration = Duration::from_millis(250);
/// Mouse counts the aim must leave the centre by to point at an option.
pub(crate) const DEADZONE: f32 = 30.0;
/// Longest aim in mouse counts (further motion slides along the rim).
pub(crate) const REACH: f32 = 160.0;
/// Ring radius in points.
const RING_PT: f32 = 96.0;
/// Label text size in points.
const LABEL_PT: f32 = 15.0;

/// One option of the ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RadialChoice {
    /// The brush shape (a material held).
    Shape(BrushShape),
    /// The brush's flatten (a material held).
    Flatten,
    /// The building tool's snap (true) or free (false) placement.
    Snap(bool),
    /// Carry the torch lit (true) or only place torches (false).
    TorchLit(bool),
}

impl RadialChoice {
    /// The option's label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            RadialChoice::Shape(s) => s.name(),
            RadialChoice::Flatten => "flatten",
            RadialChoice::Snap(true) => "snap",
            RadialChoice::Snap(false) => "free",
            RadialChoice::TorchLit(true) => "carry lit",
            RadialChoice::TorchLit(false) => "place",
        }
    }
}

/// What a release of the key means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Release {
    /// The ring never opened: cycle the options as a tap.
    Tap,
    /// The ring was open: the option aimed at, if any.
    Pick(Option<RadialChoice>),
}

/// The ring's state.
#[derive(Debug, Default)]
pub(crate) struct Radial {
    /// When the key went down (`None`: up).
    pressed_at: Option<Instant>,
    /// The ring is shown.
    pub open: bool,
    /// The mouse motion since it opened, clamped to [`REACH`].
    aim: Aim,
    /// The held item's options (kept, refilled when the ring opens).
    pub options: Vec<RadialChoice>,
    /// The option in effect now (outlined).
    pub current: Option<usize>,
}

/// The option of `n` around the ring `aim` points at: none inside the
/// [`DEADZONE`], else the sector around its angle clockwise from up.
pub(crate) fn pick(aim: Aim, n: usize) -> Option<usize> {
    if n == 0 || aim.length() < DEADZONE {
        return None;
    }
    let angle = aim.x.atan2(-aim.y).rem_euclid(TAU);
    let sector = TAU / n as f32;
    Some(((angle + sector * 0.5) / sector) as usize % n)
}

/// Where option `i` of `n` sits, as a unit offset clockwise from up
/// (screen y down).
pub(crate) fn direction(i: usize, n: usize) -> Aim {
    let a = TAU * i as f32 / n.max(1) as f32;
    Aim::new(a.sin(), -a.cos())
}

impl Radial {
    /// The key went down.
    pub(crate) fn press(&mut self, now: Instant) {
        self.pressed_at = Some(now);
        self.open = false;
    }

    /// Whether the key has been held long enough to open the ring.
    pub(crate) fn due(&self, now: Instant) -> bool {
        !self.open && self.pressed_at.is_some_and(|t| now - t >= HOLD)
    }

    /// Open the ring with `options`, `current` outlined. No options:
    /// nothing opens (the release is a tap: "no options").
    pub(crate) fn open_with(
        &mut self,
        options: impl IntoIterator<Item = RadialChoice>,
        current: Option<RadialChoice>,
    ) {
        self.options.clear();
        self.options.extend(options);
        self.current = current.and_then(|c| self.options.iter().position(|&o| o == c));
        self.aim = Aim::ZERO;
        self.open = !self.options.is_empty();
        if !self.open {
            // Stop asking every frame; the release still taps.
            self.pressed_at = None;
            self.open = false;
        }
    }

    /// Mouse motion while open (counts, y down).
    pub(crate) fn aim(&mut self, dx: f64, dy: f64) {
        self.aim = (self.aim + Aim::new(dx as f32, dy as f32)).clamp_length_max(REACH);
    }

    /// The option aimed at now.
    pub(crate) fn hovered(&self) -> Option<usize> {
        pick(self.aim, self.options.len())
    }

    /// The key went up.
    pub(crate) fn release(&mut self) -> Release {
        let r = if self.open {
            Release::Pick(self.hovered().map(|i| self.options[i]))
        } else {
            Release::Tap
        };
        self.cancel();
        r
    }

    /// Close without picking (the mouse was released, a menu opened).
    pub(crate) fn cancel(&mut self) {
        self.pressed_at = None;
        self.open = false;
        self.aim = Aim::ZERO;
    }

    /// Whether mouse motion goes to the ring instead of the view.
    pub(crate) fn takes_mouse(&self) -> bool {
        self.open
    }
}

/// Paint the ring around the crosshair.
pub(crate) fn paint(ctx: &egui::Context, r: &Radial, theme: &Theme) {
    if !r.open {
        return;
    }
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("hud-radial")));
    let c = ctx.viewport_rect().center();
    let colors = theme.hud;
    let k = theme.scale;
    let ring = RING_PT * k;
    painter.circle_filled(c, ring * 1.45, colors.panel.gamma_multiply(0.6));
    painter.circle_stroke(c, DEADZONE / REACH * ring, Stroke::new(k, colors.text));
    let hovered = r.hovered();
    let n = r.options.len();
    for (i, o) in r.options.iter().enumerate() {
        let d = direction(i, n) * ring;
        let at = c + Vec2::new(d.x, d.y);
        let galley =
            painter.layout_no_wrap(o.label().to_owned(), theme.font(LABEL_PT * k), colors.text);
        // One control high, as wide as the label needs.
        let w =
            crate::menu::layout::units(theme, galley.size().x + 2.0 * (theme.inset + theme.unit));
        let rect = Rect::from_center_size(at, Vec2::new(w, theme.control_h));
        // Aimed at: lighter; in effect: the gold ring (the HUD's rule).
        let state = State {
            hovered: hovered == Some(i),
            selected: r.current == Some(i),
            ..State::default()
        };
        voxel::draw(&painter, theme, rect, Look::new(Part::Slot, state));
        painter.galley(rect.center() - galley.size() * 0.5, galley, colors.text);
    }
    let a = r.aim / REACH * ring * 0.6;
    painter.circle_filled(Pos2::new(c.x + a.x, c.y + a.y), 4.0 * k, theme.accent);
    painter.text(
        c + Vec2::new(0.0, ring * 1.45 + theme.gap),
        Align2::CENTER_TOP,
        "release to choose",
        theme.font(12.0 * k),
        colors.text,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_aim_picks_the_sector_clockwise_from_up() {
        let p = |x: f32, y: f32, n| pick(Aim::new(x, y), n);
        assert_eq!(p(0.0, -50.0, 4), Some(0));
        assert_eq!(p(50.0, 0.0, 4), Some(1));
        assert_eq!(p(0.0, 50.0, 4), Some(2));
        assert_eq!(p(-50.0, 0.0, 4), Some(3));
        assert_eq!(
            p(-50.0, -51.0, 4),
            Some(0),
            "just past the up-left diagonal"
        );
        assert_eq!(p(5.0, 5.0, 4), None, "inside the dead zone");
        assert_eq!(p(0.0, 50.0, 2), Some(1));
        assert_eq!(p(0.0, -50.0, 0), None);
        for n in 1..8 {
            for i in 0..n {
                assert_eq!(pick(direction(i, n) * 100.0, n), Some(i), "{i} of {n}");
            }
        }
    }

    #[test]
    fn hold_opens_tap_cycles_release_picks() {
        let t0 = Instant::now();
        let mut r = Radial::default();
        r.press(t0);
        assert!(!r.due(t0 + HOLD / 2));
        assert_eq!(r.release(), Release::Tap);
        r.press(t0);
        assert!(r.due(t0 + HOLD));
        let opts = [RadialChoice::Snap(true), RadialChoice::Snap(false)];
        r.open_with(opts, Some(RadialChoice::Snap(false)));
        assert!(r.open && r.takes_mouse());
        assert_eq!(r.current, Some(1));
        assert!(!r.due(t0 + HOLD * 4), "open once");
        assert_eq!(r.release(), Release::Pick(None), "no aim, no choice");
        r.press(t0);
        r.open_with(opts, None);
        r.aim(0.0, 400.0);
        assert_eq!(r.hovered(), Some(1));
        assert_eq!(r.release(), Release::Pick(Some(RadialChoice::Snap(false))));
        assert!(!r.open);
        // An item without options never opens; its release is a tap.
        r.press(t0);
        r.open_with([], None);
        assert!(!r.open && !r.due(t0 + HOLD * 2));
        assert_eq!(r.release(), Release::Tap);
    }
}
