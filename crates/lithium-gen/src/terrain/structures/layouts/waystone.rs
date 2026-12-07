//! `waystone_ring` (small): a ring of six to nine standing stones round
//! a cracked altar slab, some leaning, some broken off, some fallen and
//! lying outward, one or two trilithons with their lintel. Roles:
//! `stone`, `altar`.

use glam::{Vec2, Vec3};

use super::super::layout::{Adapt, FloorRule, LayoutCx, StructureLayout};
use super::super::shape::{Class, Shape};
use crate::math::{cos, sin};

/// See the module docs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WaystoneRing;

impl StructureLayout for WaystoneRing {
    fn roles(&self) -> Vec<&str> {
        vec!["stone", "altar"]
    }

    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let r = cx.param_range("radius", 380, 620);
        let n = cx
            .int(cx.param("stones_min", 6), cx.param("stones_max", 9))
            .max(3);
        let reach = r + 1.6;
        let ground = cx.footprint(
            Vec2::splat(-reach),
            Vec2::splat(reach),
            FloorRule::Mean,
            Adapt::Foundation,
        );
        let stone = cx.role("stone");
        let altar = cx.role("altar");
        let phase = cx.unit() * std::f32::consts::TAU;
        // A trilithon pairs stone k with k + 1.
        let lintel_at = if cx.chance(0.6) { cx.int(0, n - 2) } else { -1 };
        let mut tops = Vec::new();
        for k in 0..n {
            let a =
                phase + std::f32::consts::TAU * (k as f32 + 0.25 * (cx.unit() - 0.5)) / n as f32;
            let (c, s) = (cos(a), sin(a));
            let at = Vec2::new(c, s) * r;
            let height = cx.param_range("height", 220, 380);
            let (hx, hz) = (cx.range(0.45, 0.7), cx.range(0.28, 0.42));
            let fallen = cx.chance(0.22) && k != lintel_at && k != lintel_at + 1;
            if fallen {
                // Lying outward from where it stood, half sunk.
                let m = cx.member(ground, 0.5, 0.5, 0.0);
                let mid = at + Vec2::new(c, s) * (0.5 * height);
                let half = 0.5 * height + 0.5;
                cx.add(
                    Shape::Leaning {
                        cos: c,
                        sin: s,
                        hx: 0.5 * height,
                        hz: hx,
                        lean: 0.0,
                    },
                    Vec3::new(mid.x - half, -0.25, mid.y - half),
                    Vec3::new(mid.x + half, 2.0 * hz - 0.1, mid.y + half),
                    stone,
                    Class::Solid,
                    m,
                );
                continue;
            }
            let lean = if cx.chance(0.4) {
                cx.range(-0.12, 0.12)
            } else {
                0.0
            };
            let age = if cx.chance(0.35) {
                cx.range(1.1, 1.6)
            } else {
                cx.range(0.2, 0.6)
            };
            let paired = k == lintel_at || k == lintel_at + 1;
            let m = cx.member(ground, 0.6, height, if paired { 0.15 } else { age });
            // The stone's broad face looks at the centre: its own x runs
            // along the ring.
            cx.add(
                Shape::Leaning {
                    cos: -s,
                    sin: c,
                    hx,
                    hz,
                    lean,
                },
                Vec3::new(at.x - 1.0, -0.6, at.y - 1.0),
                Vec3::new(at.x + 1.0, height, at.y + 1.0),
                stone,
                Class::Wall,
                m,
            );
            tops.push((k, at, height, m));
        }
        if lintel_at >= 0
            && let (Some(a), Some(b)) = (
                tops.iter().find(|t| t.0 == lintel_at),
                tops.iter().find(|t| t.0 == lintel_at + 1),
            )
        {
            let y = a.2.min(b.2);
            let (lo, hi) = (a.1.min(b.1) - 0.45, a.1.max(b.1) + 0.45);
            let m = cx.member(ground, y, y + 0.7, 0.1);
            cx.block(
                Vec3::new(lo.x, y - 0.05, lo.y),
                Vec3::new(hi.x, y + 0.65, hi.y),
                stone,
                Class::Wall,
                m,
            );
        }
        // The altar: a plinth, and a slab broken across: one half still
        // on it, the other slid off and lying tilted against it.
        let m = cx.member(ground, 0.5, 1.0, 0.5);
        let (w, d) = (cx.range(1.0, 1.3), cx.range(0.6, 0.8));
        cx.block(
            Vec3::new(-w, -0.4, -d),
            Vec3::new(w, 0.6, d),
            stone,
            Class::Wall,
            m,
        );
        let crack = cx.range(-0.3, 0.3);
        cx.block(
            Vec3::new(-w - 0.15, 0.6, -d - 0.15),
            Vec3::new(crack, 1.05, d + 0.15),
            altar,
            Class::Solid,
            m,
        );
        let rest = cx.member(ground, 0.5, 0.5, 0.0);
        let len = w + 0.15 - crack;
        let c = Vec2::new(w + 0.3 + 0.35 * len, 0.0);
        cx.add(
            Shape::Leaning {
                cos: 1.0,
                sin: 0.0,
                hx: 0.5 * len,
                hz: d + 0.15,
                lean: -0.6,
            },
            Vec3::new(c.x - 1.6, -0.3, -d - 0.5),
            Vec3::new(c.x + 1.6, 0.45, d + 0.5),
            altar,
            Class::Solid,
            rest,
        );
        true
    }
}
