//! `broken_bridge` (medium): a stone arch bridge across a valley or a
//! river, with spans fallen in. A span site: the layout looks along both
//! of its axes for two banks of about one height with low ground between
//! (at least `depth_min_cm` under the deck), puts piers on the dry ground
//! between and an arch over every span; one to three spans are broken
//! to stumps, the rest keep their deck and parapets in places. Roles:
//! `wall`, `paving`, `trim`.

use glam::{Vec2, Vec3};

use super::super::layout::{Adapt, FloorRule, LayoutCx, StructureLayout};
use super::super::shape::{Class, Shape, Xf};

/// See the module docs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BrokenBridge;

/// The best crossing found along one axis.
struct Span {
    /// Half length, metres.
    half: f32,
    /// Deck height (world).
    deck: f32,
    /// Its depth over the lowest ground between the banks.
    depth: f32,
}

/// Distance between profile samples, metres.
const STEP: f32 = 1.0;

fn best_span(cx: &LayoutCx<'_>, reach: f32, depth_min: f32) -> Option<Span> {
    let n = (reach / STEP) as i32;
    let profile: Vec<(f32, bool)> = (-n..=n)
        .map(|i| cx.ground_at(i as f32 * STEP, 0.0))
        .collect();
    let at = |i: i32| profile[(i + n) as usize];
    let mut best: Option<Span> = None;
    for h in (8..=n).step_by(2) {
        let ((a, wa), (b, wb)) = (at(-h), at(h));
        if wa || wb || (a - b).abs() > 4.0 {
            continue;
        }
        let deck = a.max(b) + 0.4;
        let low = (-h + 2..=h - 2)
            .map(|i| at(i).0)
            .fold(f32::INFINITY, f32::min);
        let depth = deck - low;
        if depth >= depth_min && best.as_ref().is_none_or(|s| depth > s.depth + 0.5) {
            best = Some(Span {
                half: h as f32 * STEP,
                deck,
                depth,
            });
        }
    }
    best
}

impl StructureLayout for BrokenBridge {
    fn roles(&self) -> Vec<&str> {
        vec!["wall", "paving", "trim"]
    }

    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let reach = cx.extent - 5.0;
        let depth_min = cx.param_m("depth_min_cm", 800);
        // Look along x and along z (a quarter turn), through the start
        // and 10 m to either side of it; keep the deepest crossing.
        let mut best: Option<(Span, Xf)> = None;
        for turn in [0u8, 1] {
            for side in [0.0f32, -10.0, 10.0] {
                let xf = Xf::new(turn, Xf::turn(turn, Vec3::new(0.0, 0.0, side)));
                if let Some(s) = cx.in_frame(xf, |cx| best_span(cx, reach - 10.0, depth_min))
                    && best.as_ref().is_none_or(|(b, _)| s.depth > b.depth)
                {
                    best = Some((s, xf));
                }
            }
        }
        let Some((span, xf)) = best else {
            return false;
        };
        cx.in_frame(xf, |cx| build_bridge(cx, &span));
        true
    }
}

fn build_bridge(cx: &mut LayoutCx<'_>, span: &Span) {
    let (wall, paving, trim) = (cx.role("wall"), cx.role("paving"), cx.role("trim"));
    let half_w = cx.range(2.0, 2.8);
    let pier_w = cx.range(1.6, 2.2);
    let deck = cx.footprint(
        Vec2::new(-span.half, -half_w),
        Vec2::new(span.half, half_w),
        FloorRule::Fixed(span.deck),
        Adapt::None,
    );
    // The roads onto it: the ground at each end is brought to the deck.
    for s in [-1.0f32, 1.0] {
        let (a, b) = (s * (span.half - 1.0), s * (span.half + 5.0));
        cx.footprint(
            Vec2::new(a.min(b), -half_w - 0.5),
            Vec2::new(a.max(b), half_w + 0.5),
            FloorRule::Fixed(span.deck),
            Adapt::Foundation,
        );
    }
    // Piers on dry ground, about every 7-10 m.
    let want = cx.range(7.0, 10.0);
    let count = ((2.0 * span.half) / want).round().max(2.0) as i32;
    let mut piers = vec![-span.half];
    for k in 1..count {
        let x = -span.half + 2.0 * span.half * k as f32 / count as f32;
        let dry = [-half_w, 0.0, half_w].iter().all(|&z| {
            !cx.ground_at(x, z).1
                && !cx.ground_at(x + 0.5 * pier_w, z).1
                && !cx.ground_at(x - 0.5 * pier_w, z).1
        });
        if dry {
            piers.push(x);
        }
    }
    piers.push(span.half);
    let low_under = |cx: &LayoutCx<'_>, a: f32, b: f32| {
        let mut g = f32::INFINITY;
        let n = ((b - a) / 1.5).ceil().max(1.0) as i32;
        for i in 0..=n {
            let x = a + (b - a) * i as f32 / n as f32;
            for z in [-half_w, half_w] {
                g = g.min(cx.ground_at(x, z).0);
            }
        }
        g - span.deck
    };
    // Which spans fell: one to three, never all.
    let spans = piers.len() - 1;
    let mut broken = vec![false; spans];
    let falls = cx.int(1, 3.min(spans as i32 - 1).max(1));
    for _ in 0..falls {
        let k = cx.int(0, spans as i32 - 1) as usize;
        broken[k] = true;
    }
    for k in 0..spans {
        let (a, b) = (piers[k], piers[k + 1]);
        let (x0, x1) = (a - 0.5 * pier_w, b + 0.5 * pier_w);
        let low = low_under(cx, x0, x1) - 1.5;
        let age = if broken[k] { 2.5 } else { cx.range(0.3, 1.0) };
        let m = cx.member(deck, low + 1.5, 1.1, age);
        if broken[k] {
            // The piers outlast the fallen arch between them.
            let piers = cx.member(deck, 0.5 * low, 0.0, 0.5);
            for (p0, p1) in [(x0, a + 0.5 * pier_w), (b - 0.5 * pier_w, x1)] {
                cx.block(
                    Vec3::new(p0, low, -half_w),
                    Vec3::new(p1, 0.0, half_w),
                    wall,
                    Class::Wall,
                    piers,
                );
            }
        }
        let clear = b - a - pier_w;
        let rise = (0.5 * clear).min(-low - 2.2).max(0.5);
        let spring = (-1.0 - rise) - low;
        cx.add(
            Shape::Arcade {
                pitch: x1 - x0,
                width: clear,
                sill: 0.0,
                spring: spring.max(0.0),
                rise,
            },
            Vec3::new(x0, low, -half_w),
            Vec3::new(x1, 0.0, half_w),
            wall,
            Class::Wall,
            m,
        );
        // Paving and parapets over the span.
        cx.block(
            Vec3::new(x0, -0.3, -half_w + 0.4),
            Vec3::new(x1, 0.0625, half_w - 0.4),
            paving,
            Class::Wall,
            m,
        );
        for z in [-half_w, half_w - 0.4] {
            cx.block(
                Vec3::new(x0, 0.0, z),
                Vec3::new(x1, 1.0, z + 0.4),
                wall,
                Class::Wall,
                m,
            );
            cx.block(
                Vec3::new(x0, 1.0, z - 0.05),
                Vec3::new(x1, 1.15, z + 0.45),
                trim,
                Class::Wall,
                m,
            );
        }
        // Cutwaters: pointed pier noses on both faces.
        for (p, s) in [(a, -1.0f32), (a, 1.0)] {
            if k == 0 {
                continue;
            }
            let z = s * (half_w + 0.6);
            cx.block(
                Vec3::new(p - 0.45 * pier_w, low, z.min(s * half_w)),
                Vec3::new(p + 0.45 * pier_w, -2.0, z.max(s * half_w)),
                trim,
                Class::Wall,
                m,
            );
        }
    }
}
