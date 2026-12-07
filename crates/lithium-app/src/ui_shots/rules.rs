//! The layout rules (`menu::layout`, `docs/systems/gui.md` "Layout
//! rules") checked on every screen of the GUI, in every style, at two
//! window sizes: every box and text stays in the window; boxes nest with
//! room for the outer one's outline or keep a gap apart; text sits clear
//! of the outline of the box it is in and crosses no other box or text;
//! every button and field is one control high.

use egui::epaint::{ClippedShape, Shape};
use egui::{Rect, Vec2};

use super::{Fixture, Pointer, SHOTS, themes};
use crate::menu::theme::Theme;
use crate::menu::voxel::{DRAWN, Part};

/// Half a pixel: what rounding to whole pixels may move an edge.
const EPS: f32 = 0.51;

/// What one frame drew: the boxes (`None`: a swatch) as drawn and as
/// clipped to what shows, and the texts as they show.
struct Drawn {
    boxes: Vec<(Option<Part>, Rect, Rect)>,
    texts: Vec<(String, Rect)>,
}

/// The visible texts of `shapes`.
fn texts(shapes: &[ClippedShape]) -> Vec<(String, Rect)> {
    fn walk(s: &Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match s {
            Shape::Text(t) if !t.galley.text().trim().is_empty() => {
                let r = t.galley.rect.translate(t.pos.to_vec2()).intersect(clip);
                if r.is_positive() {
                    out.push((t.galley.text().to_owned(), r));
                }
            }
            Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for c in shapes {
        walk(&c.shape, c.clip_rect, &mut out);
    }
    out
}

/// `outer` holds `inner`, rounding allowed.
fn holds(outer: Rect, inner: Rect) -> bool {
    outer.expand(EPS).contains_rect(inner)
}

/// The area two rectangles share.
fn shared(a: Rect, b: Rect) -> f32 {
    let i = a.intersect(b);
    if i.is_positive() { i.area() } else { 0.0 }
}

/// The gap between two rectangles that do not touch, along the axis
/// they face each other on (`None`: they face on neither).
fn gap(a: Rect, b: Rect) -> Option<f32> {
    let along_x = a.min.y < b.max.y - EPS && b.min.y < a.max.y - EPS;
    let along_y = a.min.x < b.max.x - EPS && b.min.x < a.max.x - EPS;
    if along_x {
        Some((b.min.x - a.max.x).max(a.min.x - b.max.x))
    } else if along_y {
        Some((b.min.y - a.max.y).max(a.min.y - b.max.y))
    } else {
        None
    }
}

/// The name of a box for a message.
fn name(p: Option<Part>) -> String {
    p.map_or("swatch".into(), |p| format!("{p:?}"))
}

/// Every broken rule in `d`, drawn in `window` with `theme`.
fn problems(theme: &Theme, window: Rect, d: &Drawn) -> Vec<String> {
    let mut out = Vec::new();
    for &(p, whole, r) in &d.boxes {
        if !holds(window, r) {
            out.push(format!("{} {r:?} leaves the window", name(p)));
        }
        if whole == r
            && matches!(p, Some(Part::Button | Part::Field))
            && (r.height() - theme.control_h).abs() > EPS
        {
            out.push(format!(
                "{} {r:?} is {} high, not {}",
                name(p),
                r.height(),
                theme.control_h
            ));
        }
    }
    // Nesting and outlines are judged on boxes that show whole: a scroll
    // area's edge cuts a box and its contents alike.
    for (i, &(pa, wa, a)) in d.boxes.iter().enumerate() {
        for &(pb, wb, b) in &d.boxes[i + 1..] {
            let (outer, inner) = if holds(a, b) {
                ((pa, a), (pb, b))
            } else if holds(b, a) {
                ((pb, b), (pa, a))
            } else {
                if shared(a, b) > EPS * EPS {
                    out.push(format!("{} {a:?} overlaps {} {b:?}", name(pa), name(pb)));
                } else if let Some(g) = gap(a, b) {
                    let slots = matches!(pa, Some(Part::Slot) | None)
                        && matches!(pb, Some(Part::Slot) | None);
                    let least = if slots { theme.unit } else { theme.gap };
                    if g < least - EPS {
                        out.push(format!(
                            "{} {a:?} and {} {b:?} are {g} apart, under {least}",
                            name(pa),
                            name(pb)
                        ));
                    }
                }
                continue;
            };
            if outer.1 == inner.1 || wa != a || wb != b {
                continue;
            }
            if !holds(outer.1.shrink(theme.inset), inner.1) {
                out.push(format!(
                    "{} {:?} is within {} of the edge of {} {:?}",
                    name(inner.0),
                    inner.1,
                    theme.inset,
                    name(outer.0),
                    outer.1
                ));
            }
        }
    }
    for (i, (s, t)) in d.texts.iter().enumerate() {
        if !holds(window, *t) {
            out.push(format!("text {s:?} {t:?} leaves the window"));
        }
        for &(p, whole, b) in &d.boxes {
            if holds(b, *t) {
                if whole == b && !holds(b.shrink(theme.outline), *t) {
                    out.push(format!(
                        "text {s:?} {t:?} is on the outline of {} {b:?}",
                        name(p)
                    ));
                }
            } else if shared(b, *t) > 1.0 {
                out.push(format!("text {s:?} {t:?} crosses {} {b:?}", name(p)));
            }
        }
        for (s2, t2) in &d.texts[i + 1..] {
            if s != s2 && shared(*t, *t2) > 1.0 {
                out.push(format!("texts {s:?} {t:?} and {s2:?} {t2:?} overlap"));
            }
        }
    }
    out
}

/// Every screen, in every style, at a large and a small window, keeps
/// the layout rules.
#[test]
fn every_screen_keeps_the_layout_rules() {
    let dir = std::env::temp_dir().join(format!("lithium-ui-rules-{}", std::process::id()));
    let mut fixture = Fixture::new(&dir.join("saves"));
    fixture.hud.perf = false;
    let mut found = Vec::new();
    for (style, theme) in themes(&fixture) {
        fixture.set_theme(theme.clone());
        for size in [Vec2::new(1920.0, 1080.0), Vec2::new(1280.0, 800.0)] {
            for shot in SHOTS.iter().filter(|s| matches!(s.pointer, Pointer::Away)) {
                let mut boxes = Vec::new();
                DRAWN.with(|d| *d.borrow_mut() = Some(Vec::new()));
                let (_, out) = fixture.run(shot, size, 1.0, |_, _| {
                    boxes = DRAWN.with(|d| d.borrow_mut().replace(Vec::new()).unwrap_or_default());
                });
                DRAWN.with(|d| *d.borrow_mut() = None);
                let drawn = Drawn {
                    boxes: boxes.into_iter().filter(|b| b.2.is_positive()).collect(),
                    texts: texts(&out.shapes),
                };
                let window = Rect::from_min_size(egui::Pos2::ZERO, size);
                for p in problems(&theme, window, &drawn) {
                    found.push(format!("{style} {}x{} {}: {p}", size.x, size.y, shot.name));
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
    assert!(
        found.is_empty(),
        "{} layout problems:\n{}",
        found.len(),
        found.join("\n")
    );
}
