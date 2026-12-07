//! `farmstead` (small): an abandoned farm. A masonry house with a door,
//! windows, a gable roof and a chimney that outlasts it; a timber barn on
//! a stone plinth whose boards have fallen in and whose ridge beam sags;
//! a well (a ring over a dark shaft); furrows gone to weeds; a yard fence
//! of broken posts. Roles: `wall`, `timber`, `boards`, `roof`, `floor`,
//! `soil`.

use glam::{Vec2, Vec3};

use super::super::layout::{Adapt, Anchor, FloorRule, LayoutCx, StructureLayout};
use super::super::shape::{Class, Shape};

/// See the module docs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Farmstead;

impl StructureLayout for Farmstead {
    fn roles(&self) -> Vec<&str> {
        vec!["wall", "timber", "boards", "roof", "floor", "soil"]
    }

    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let (hl, hd) = (
            cx.param_range("house_length", 750, 1000),
            cx.param_range("house_depth", 520, 640),
        );
        let (bl, bd) = (
            cx.param_range("barn_length", 900, 1300),
            cx.param_range("barn_depth", 620, 800),
        );
        let gap = cx.range(3.0, 5.0);
        // House on the left, barn on the right, both facing -z; the yard
        // and the field lie in front.
        let x0 = -0.5 * (hl + gap + bl);
        let house = Vec2::new(x0, -0.5 * hd);
        let barn = Vec2::new(x0 + hl + gap, -0.5 * bd + cx.range(-1.5, 1.5));
        let yard_lo = Vec2::new(x0 - 1.5, -0.5 * hd.max(bd) - 7.0);
        let yard_hi = Vec2::new(-x0 + 1.5, 0.5 * hd.max(bd) + 2.0);
        if (yard_lo.abs().max(yard_hi.abs())).max_element() > cx.extent - 0.5 {
            return false;
        }
        let ground = cx.footprint(yard_lo, yard_hi, FloorRule::Mean, Adapt::Foundation);
        build_house(cx, ground, house, hl, hd);
        build_barn(cx, ground, barn, bl, bd);
        // The well, between the two and in front.
        let well = Vec2::new(x0 + hl + 0.5 * gap, yard_lo.y + 3.0);
        let m = cx.member(ground, 0.3, 0.9, 1.0);
        let wall = cx.role("wall");
        cx.add(
            Shape::Cylinder { inner: 0.62 },
            Vec3::new(well.x - 0.95, -0.4, well.y - 0.95),
            Vec3::new(well.x + 0.95, 0.9, well.y + 0.95),
            wall,
            Class::Wall,
            m,
        );
        cx.add(
            Shape::Cylinder { inner: 0.0 },
            Vec3::new(well.x - 0.62, -4.5, well.y - 0.62),
            Vec3::new(well.x + 0.62, 0.9, well.y + 0.62),
            wall,
            Class::Carve,
            m,
        );
        // Furrows in front of the house: low ridges of loose soil.
        let soil = cx.role("soil");
        let fm = cx.member(ground, 0.0, 0.2, 0.0);
        let (f0, f1) = (house.x + 0.5, house.x + hl - 0.5);
        let mut z = yard_lo.y + 1.0;
        while z < house.y - 1.5 {
            cx.block(
                Vec3::new(f0, -0.05, z),
                Vec3::new(f1, 0.14, z + 0.45),
                soil,
                Class::Floor,
                fm,
            );
            z += 0.9;
        }
        // The yard fence: posts every 1.8 m, many gone.
        let timber = cx.role("timber");
        let posts = cx.member(ground, 0.15, 1.15, 1.3);
        let post = |cx: &mut LayoutCx<'_>, p: Vec2| {
            if cx.chance(0.7) {
                cx.block(
                    Vec3::new(p.x - 0.08, -0.4, p.y - 0.08),
                    Vec3::new(p.x + 0.08, 1.15, p.y + 0.08),
                    timber,
                    Class::Wall,
                    posts,
                );
            }
        };
        let (a, b) = (yard_lo + 0.3, yard_hi - 0.3);
        let n = ((b.x - a.x) / 1.8).ceil() as i32;
        for k in 0..=n {
            let x = a.x + (b.x - a.x) * k as f32 / n as f32;
            post(cx, Vec2::new(x, a.y));
            post(cx, Vec2::new(x, b.y));
        }
        let n = ((b.y - a.y) / 1.8).ceil() as i32;
        for k in 1..n {
            let z = a.y + (b.y - a.y) * k as f32 / n as f32;
            post(cx, Vec2::new(a.x, z));
            post(cx, Vec2::new(b.x, z));
        }
        true
    }
}

/// Wall thickness of the house, metres.
const WALL: f32 = 0.6;

fn build_house(cx: &mut LayoutCx<'_>, ground: Anchor, at: Vec2, l: f32, d: f32) {
    let (wall, floor, roof, timber) = (
        cx.role("wall"),
        cx.role("floor"),
        cx.role("roof"),
        cx.role("timber"),
    );
    let eaves = cx.range(3.0, 3.6);
    let ridge = eaves + 0.45 * d;
    let m = cx.member(ground, 0.5, eaves, 1.0);
    let (x0, z0, x1, z1) = (at.x, at.y, at.x + l, at.y + d);
    // Front (-z): a door in the middle, a window each side.
    cx.add(
        Shape::Arcade {
            pitch: l,
            width: 1.1,
            sill: 0.0,
            spring: 2.0,
            rise: 0.45,
        },
        Vec3::new(x0, -0.5, z0),
        Vec3::new(x1, eaves, z0 + WALL),
        wall,
        Class::Wall,
        m,
    );
    for wx in [x0 + 0.25 * l, x0 + 0.75 * l] {
        cx.add(
            Shape::Box,
            Vec3::new(wx - 0.45, 1.0, z0 - 0.01),
            Vec3::new(wx + 0.45, 2.0, z0 + WALL + 0.01),
            wall,
            Class::Carve,
            m,
        );
    }
    // Back: windows.
    cx.add(
        Shape::Arcade {
            pitch: l / 3.0,
            width: 0.9,
            sill: 1.0,
            spring: 1.9,
            rise: 0.3,
        },
        Vec3::new(x0, -0.5, z1 - WALL),
        Vec3::new(x1, eaves, z1),
        wall,
        Class::Wall,
        m,
    );
    // Gable ends: walls to the eaves, triangles to the ridge.
    for (a, b) in [(x0, x0 + WALL), (x1 - WALL, x1)] {
        cx.block(
            Vec3::new(a, -0.5, z0 + WALL),
            Vec3::new(b, eaves, z1 - WALL),
            wall,
            Class::Wall,
            m,
        );
        cx.add(
            Shape::Gable { thick: 0.0 },
            Vec3::new(a, eaves, z0),
            Vec3::new(b, ridge, z1),
            wall,
            Class::Wall,
            m,
        );
    }
    cx.block(
        Vec3::new(x0 + WALL, -0.25, z0 + WALL),
        Vec3::new(x1 - WALL, 0.0625, z1 - WALL),
        floor,
        Class::Floor,
        m,
    );
    // An upper floor on beams, and the roof.
    let beams = (l / 1.2) as i32;
    for k in 1..beams {
        let x = x0 + l * k as f32 / beams as f32;
        cx.block(
            Vec3::new(x - 0.1, eaves - 0.6, z0 + 0.3),
            Vec3::new(x + 0.1, eaves - 0.35, z1 - 0.3),
            timber,
            Class::Wall,
            m,
        );
    }
    cx.add(
        Shape::Gable { thick: 0.3 },
        Vec3::new(x0 - 0.3, eaves - 0.1, z0 - 0.4),
        Vec3::new(x1 + 0.3, ridge + 0.3, z1 + 0.4),
        roof,
        Class::Roof,
        m,
    );
    // The chimney on the far gable stands longest.
    let chimney = cx.member(ground, ridge * 0.7, ridge + 0.8, 0.4);
    let cz = 0.5 * (z0 + z1);
    cx.block(
        Vec3::new(x1 - 1.0, -0.5, cz - 0.5),
        Vec3::new(x1 - 0.1, ridge + 0.8, cz + 0.5),
        wall,
        Class::Wall,
        chimney,
    );
}

fn build_barn(cx: &mut LayoutCx<'_>, ground: Anchor, at: Vec2, l: f32, d: f32) {
    let (wall, timber, boards, roof) = (
        cx.role("wall"),
        cx.role("timber"),
        cx.role("boards"),
        cx.role("roof"),
    );
    let eaves = cx.range(3.6, 4.4);
    let ridge = eaves + 0.5 * d;
    let m = cx.member(ground, 0.8, eaves, 1.1);
    let (x0, z0, x1, z1) = (at.x, at.y, at.x + l, at.y + d);
    // A stone plinth.
    let plinth = cx.member(ground, 0.4, 0.8, 0.6);
    for (lo, hi) in [
        (Vec3::new(x0, -0.5, z0), Vec3::new(x1, 0.8, z0 + 0.5)),
        (Vec3::new(x0, -0.5, z1 - 0.5), Vec3::new(x1, 0.8, z1)),
        (
            Vec3::new(x0, -0.5, z0 + 0.5),
            Vec3::new(x0 + 0.5, 0.8, z1 - 0.5),
        ),
        (
            Vec3::new(x1 - 0.5, -0.5, z0 + 0.5),
            Vec3::new(x1, 0.8, z1 - 0.5),
        ),
    ] {
        cx.block(lo, hi, wall, Class::Wall, plinth);
    }
    // Posts every 3 m and boards between them (the boards fail first).
    let bays = (l / 3.0).round().max(2.0) as i32;
    for k in 0..=bays {
        let x = (x0 + 0.25 + (l - 0.5) * k as f32 / bays as f32).clamp(x0 + 0.05, x1 - 0.35);
        for z in [z0 + 0.1, z1 - 0.4] {
            cx.block(
                Vec3::new(x - 0.15, 0.8, z),
                Vec3::new(x + 0.15, eaves, z + 0.3),
                timber,
                Class::Wall,
                m,
            );
        }
    }
    for (lo, hi) in [
        (
            Vec3::new(x0, 0.8, z0 + 0.15),
            Vec3::new(x1, eaves, z0 + 0.3),
        ),
        (
            Vec3::new(x0, 0.8, z1 - 0.3),
            Vec3::new(x1, eaves, z1 - 0.15),
        ),
        (
            Vec3::new(x0 + 0.15, 0.8, z0),
            Vec3::new(x0 + 0.3, eaves, z1),
        ),
    ] {
        cx.block(lo, hi, boards, Class::Thin, m);
    }
    // The ridge beam stays only over posts at full height; one fallen
    // length of it lies across the floor.
    let cz = 0.5 * (z0 + z1);
    cx.block(
        Vec3::new(x0, ridge - 0.3, cz - 0.15),
        Vec3::new(x1, ridge, cz + 0.15),
        timber,
        Class::Roof,
        m,
    );
    if cx.chance(0.7) {
        let fallen = cx.member(ground, 0.3, 0.3, 0.3);
        let (a, len) = (x0 + cx.range(0.5, 0.4 * l), cx.range(0.35, 0.55) * l);
        let z = cz + cx.range(-1.5, 1.5);
        cx.block(
            Vec3::new(a, -0.05, z - 0.15),
            Vec3::new(a + len, 0.25, z + 0.15),
            timber,
            Class::Solid,
            fallen,
        );
    }
    cx.add(
        Shape::Gable { thick: 0.12 },
        Vec3::new(x0 - 0.3, eaves, z0 - 0.4),
        Vec3::new(x1 + 0.3, ridge + 0.15, z1 + 0.4),
        roof,
        Class::Roof,
        m,
    );
}
