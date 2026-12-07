//! `shattered_cathedral` (medium): a nave of tall arched windows (shards
//! of stained glass left in some) between buttresses, a façade with its
//! great door, a bell tower that still stands, transept arms, a chancel
//! over a crypt whose floor has given way, a row of pillars broken to
//! stumps, and the rib vault: the shell mostly fallen, ribs standing as a
//! skeleton. Roles: `wall`, `trim`, `roof`, `floor`, `glass`.

use glam::{Vec2, Vec3};

use super::super::layout::{Adapt, FloorRule, LayoutCx, Member, Role, StructureLayout};
use super::super::shape::{Class, Shape, Xf};

/// See the module docs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShatteredCathedral;

/// A wall along x from `x0` to `x1`, `z0..z0 + t` thick.
#[allow(clippy::too_many_arguments)] // a wall's box, form and decay, named
fn wall_x(
    cx: &mut LayoutCx<'_>,
    x: (f32, f32),
    z0: f32,
    t: f32,
    y: (f32, f32),
    shape: Shape,
    role: Role,
    class: Class,
    m: Member,
) {
    cx.add(
        shape,
        Vec3::new(x.0, y.0, z0),
        Vec3::new(x.1, y.1, z0 + t),
        role,
        class,
        m,
    );
}

/// A wall along z from `z0` to `z1`, `x0..x0 + t` thick (its openings
/// repeat along z).
#[allow(clippy::too_many_arguments)] // a wall's box, form and decay, named
fn wall_z(
    cx: &mut LayoutCx<'_>,
    z: (f32, f32),
    x0: f32,
    t: f32,
    y: (f32, f32),
    shape: Shape,
    role: Role,
    class: Class,
    m: Member,
) {
    // A quarter turn maps local x to z and local z to -x.
    cx.in_frame(Xf::new(1, Vec3::new(x0 + t, 0.0, z.0)), |cx| {
        cx.add(
            shape,
            Vec3::new(0.0, y.0, 0.0),
            Vec3::new(z.1 - z.0, y.1, t),
            role,
            class,
            m,
        );
    });
}

/// Round-headed windows `w` wide every `pitch`, from `sill` up to a
/// spring line `spring` (heights over the wall's foot at `foot`).
fn windows(pitch: f32, w: f32, foot: f32, sill: f32, spring: f32) -> Shape {
    Shape::Arcade {
        pitch,
        width: w,
        sill: sill - foot,
        spring: spring - foot,
        rise: 0.5 * w,
    }
}

impl StructureLayout for ShatteredCathedral {
    fn roles(&self) -> Vec<&str> {
        vec!["wall", "trim", "roof", "floor", "glass"]
    }

    fn build(&self, cx: &mut LayoutCx<'_>) -> bool {
        let (wall, trim, roof, floor, glass) = (
            cx.role("wall"),
            cx.role("trim"),
            cx.role("roof"),
            cx.role("floor"),
            cx.role("glass"),
        );
        let len = cx.param_range("nave_length", 3000, 4200);
        let w = cx.param_range("nave_width", 1300, 1700);
        let h = cx.param_range("nave_height", 1100, 1500);
        let chancel = cx.range(7.0, 10.0);
        let tower = cx.param_range("tower_height", 2400, 3200);
        let t = 1.2;
        let bays = (len / 5.0).round().max(4.0);
        let pitch = len / bays;
        let arm = 0.4 * w;
        // Centre the whole on the start.
        let (x0, x1) = (-0.5 * (len + chancel), 0.5 * (len + chancel));
        let xl = x0 + len;
        let hw = 0.5 * w;
        let reach = (x1 + 1.0).max(hw + arm + 2.0);
        if reach > cx.extent - 1.0 {
            return false;
        }
        let ground = cx.footprint(
            Vec2::new(x0 - 2.0, -hw - arm - 1.5),
            Vec2::new(x1 + 1.5, hw + arm + 1.5),
            FloorRule::Mean,
            Adapt::Foundation,
        );
        let nave = cx.member(ground, 1.5, h, 1.0);
        let foot = -0.8;
        // Stained glass first: the walls overwrite it round the openings.
        let win = 0.45 * pitch;
        let (sill, spring) = (3.5, h - 2.5 - 0.5 * win);
        for k in 0..bays as i32 {
            let c = x0 + pitch * (k as f32 + 0.5);
            for z in [-hw + 0.5 * t - 0.1, hw - 0.5 * t - 0.1] {
                cx.block(
                    Vec3::new(c - 0.5 * win, sill, z),
                    Vec3::new(c + 0.5 * win, spring + 0.5 * win, z + 0.2),
                    glass,
                    Class::Thin,
                    nave,
                );
            }
        }
        // The nave's long walls and their buttresses.
        let shape = windows(pitch, win, foot, sill, spring);
        for z0 in [-hw, hw - t] {
            wall_x(
                cx,
                (x0, xl),
                z0,
                t,
                (foot, h),
                shape,
                wall,
                Class::Wall,
                nave,
            );
        }
        for k in 0..=bays as i32 {
            let x = x0 + pitch * k as f32;
            for (z0, z1) in [(-hw - 1.5, -hw), (hw, hw + 1.5)] {
                cx.block(
                    Vec3::new(x - 0.6, foot, z0),
                    Vec3::new(x + 0.6, 0.7 * h, z1),
                    wall,
                    Class::Wall,
                    nave,
                );
                let (a, b) = if z0 < 0.0 {
                    (z0 + 0.6, z1)
                } else {
                    (z0, z1 - 0.6)
                };
                cx.block(
                    Vec3::new(x - 0.45, 0.7 * h, a),
                    Vec3::new(x + 0.45, 0.85 * h, b),
                    trim,
                    Class::Wall,
                    nave,
                );
            }
        }
        // The façade: the great door below, one tall window above, a
        // gable to the ridge.
        let door = Shape::Arcade {
            pitch: w,
            width: 3.2,
            sill: 0.0,
            spring: 4.2 - foot,
            rise: 1.6,
        };
        wall_z(
            cx,
            (-hw, hw),
            x0,
            t,
            (foot, 0.55 * h),
            door,
            wall,
            Class::Wall,
            nave,
        );
        let upper = Shape::Arcade {
            pitch: w,
            width: 3.6,
            sill: 0.8,
            spring: 0.45 * h - 2.0,
            rise: 1.8,
        };
        wall_z(
            cx,
            (-hw, hw),
            x0,
            t,
            (0.55 * h, h),
            upper,
            wall,
            Class::Wall,
            nave,
        );
        cx.add(
            Shape::Gable { thick: 0.0 },
            Vec3::new(x0, h, -hw),
            Vec3::new(x0 + t, h + 0.6 * w, hw),
            wall,
            Class::Wall,
            nave,
        );
        // The east wall opens on the chancel under a great arch.
        let cw = 0.6 * w;
        let arch = Shape::Arcade {
            pitch: w,
            width: cw - 2.0 * t,
            sill: 0.0,
            spring: 0.55 * h - foot,
            rise: 0.5 * (cw - 2.0 * t),
        };
        wall_z(
            cx,
            (-hw, hw),
            xl - t,
            t,
            (foot, h),
            arch,
            wall,
            Class::Wall,
            nave,
        );
        // The chancel over its crypt.
        let ch = cx.member(ground, 1.0, 0.85 * h, 1.15);
        let cpitch = chancel / 2.0;
        let cwin = windows(
            cpitch,
            0.5 * cpitch,
            foot,
            3.0,
            0.85 * h - 2.5 - 0.25 * cpitch,
        );
        for z0 in [-0.5 * cw, 0.5 * cw - t] {
            wall_x(
                cx,
                (xl - t, x1),
                z0,
                t,
                (foot, 0.85 * h),
                cwin,
                wall,
                Class::Wall,
                ch,
            );
        }
        wall_z(
            cx,
            (-0.5 * cw, 0.5 * cw),
            x1 - t,
            t,
            (foot, 0.85 * h),
            Shape::Box,
            wall,
            Class::Wall,
            ch,
        );
        cx.block(
            Vec3::new(xl, -4.0, -0.5 * cw + t),
            Vec3::new(x1 - t, -0.3, 0.5 * cw - t),
            Role::NONE,
            Class::Carve,
            ch,
        );
        let crypt_floor = cx.member(ground, 0.0, 0.0, 1.4);
        cx.block(
            Vec3::new(xl, -0.3, -0.5 * cw + t),
            Vec3::new(x1 - t, 0.0625, 0.5 * cw - t),
            floor,
            Class::Floor,
            crypt_floor,
        );
        // The transept arms.
        let xc = x0 + 0.65 * len;
        let tw = 0.5 * w;
        let tr = cx.member(ground, 1.0, 0.9 * h, 1.1);
        for s in [-1.0f32, 1.0] {
            let (zin, zout) = (s * hw, s * (hw + arm));
            let (za, zb) = (zin.min(zout), zin.max(zout));
            cx.block(
                Vec3::new(
                    xc - 0.5 * tw + t,
                    0.0,
                    if s < 0.0 { -hw - 0.1 } else { hw - t - 0.1 },
                ),
                Vec3::new(
                    xc + 0.5 * tw - t,
                    0.8 * h,
                    if s < 0.0 { -hw + t + 0.1 } else { hw + 0.1 },
                ),
                Role::NONE,
                Class::Carve,
                tr,
            );
            for xa in [xc - 0.5 * tw, xc + 0.5 * tw - t] {
                wall_z(
                    cx,
                    (za, zb),
                    xa,
                    t,
                    (foot, 0.9 * h),
                    Shape::Box,
                    wall,
                    Class::Wall,
                    tr,
                );
            }
            let end = if s < 0.0 { za } else { zb - t };
            let ewin = windows(tw, 0.4 * tw, foot, 4.0, 0.9 * h - 3.0 - 0.2 * tw);
            wall_x(
                cx,
                (xc - 0.5 * tw, xc + 0.5 * tw),
                end,
                t,
                (foot, 0.9 * h),
                ewin,
                wall,
                Class::Wall,
                tr,
            );
            cx.block(
                Vec3::new(xc - 0.5 * tw + t, -0.3, za),
                Vec3::new(xc + 0.5 * tw - t, 0.0625, zb),
                floor,
                Class::Floor,
                tr,
            );
        }
        // The nave's floor and its pillars, broken to stumps.
        cx.block(
            Vec3::new(x0 + t, -0.3, -hw + t),
            Vec3::new(xl - t, 0.0625, hw - t),
            floor,
            Class::Floor,
            nave,
        );
        let pillars = cx.member(ground, 0.4, 0.7 * h, 1.35);
        for k in 1..bays as i32 {
            let x = x0 + pitch * k as f32;
            for z in [-hw + t + 2.4, hw - t - 2.4] {
                cx.add(
                    Shape::Cylinder { inner: 0.0 },
                    Vec3::new(x - 0.6, -0.3, z - 0.6),
                    Vec3::new(x + 0.6, 0.7 * h, z + 0.6),
                    trim,
                    Class::Wall,
                    pillars,
                );
            }
        }
        // The vault: the shell over the nave (mostly fallen) and a rib
        // over every bay line, each weathering on its own.
        let inner = hw - t;
        cx.add(
            Shape::Vault { inner: inner - 0.5 },
            Vec3::new(x0 + t, h - 0.3, -inner - 0.4),
            Vec3::new(xl - t, h + inner + 0.4, inner + 0.4),
            roof,
            Class::Roof,
            nave,
        );
        for k in 1..bays as i32 {
            let x = x0 + pitch * k as f32;
            let rib = cx.range(0.5, 1.5);
            let m = cx.member(ground, h - 1.0, h + inner + 0.5, rib);
            cx.add(
                Shape::Vault { inner: inner - 0.7 },
                Vec3::new(x - 0.35, h - 0.3, -inner - 0.1),
                Vec3::new(x + 0.35, h + inner + 0.4, inner + 0.1),
                trim,
                Class::Wall,
                m,
            );
        }
        // The bell tower at the façade's north corner stands longest.
        let ts = cx.range(6.0, 7.5);
        let tm = cx.member(ground, 0.45 * tower, tower, 0.5);
        let (tx0, tz0) = (x0 - 1.0, hw - 1.0);
        let tt = 1.1;
        let belfry = Shape::Arcade {
            pitch: 0.5 * ts,
            width: 0.25 * ts,
            sill: tower - 6.5 - foot,
            spring: tower - 3.0 - foot,
            rise: 0.125 * ts,
        };
        for z0 in [tz0, tz0 + ts - tt] {
            wall_x(
                cx,
                (tx0, tx0 + ts),
                z0,
                tt,
                (foot, tower),
                belfry,
                wall,
                Class::Wall,
                tm,
            );
        }
        for xa in [tx0, tx0 + ts - tt] {
            wall_z(
                cx,
                (tz0 + tt, tz0 + ts - tt),
                xa,
                tt,
                (foot, tower),
                belfry,
                wall,
                Class::Wall,
                tm,
            );
        }
        cx.block(
            Vec3::new(tx0 - 0.3, tower - 0.6, tz0 - 0.3),
            Vec3::new(tx0 + ts + 0.3, tower, tz0 + ts + 0.3),
            trim,
            Class::Wall,
            tm,
        );
        cx.loot(Vec3::new(0.5 * (xl + x1), -3.9, 0.0), ground);
        true
    }
}
