//! The building tool's drawing: the outline of the pieces a placement would lay,
//! green when the world's dry run accepts it, amber when it accepts it but pieces
//! would fall under their load limits, and red when it refuses it (the overlap
//! mode, colours, an object or the player in the way), with the dry run's
//! material counts and fall warning beside the crosshair; the F1 panel's building
//! section and structure inspector; and the piece-colour tint (F1 panel), egui
//! faces over the placed pieces near the crosshair, drawn only while it is on, so
//! frames without it are untouched.

use egui::{Color32, FontId, Pos2, Shape, Stroke};
use glam::{DVec3, IVec3, Vec3};
use lithium_core::consts::{VOXELS_PER_METER, brick_index_v};
use lithium_core::place::rotate::Yaw;
use lithium_core::place::{LocalBox, Overlap, PlaceCommand};
use lithium_core::{Ray, World};
use lithium_render::Camera;

use crate::brush::Pick;
use crate::building::{BuildTool, overlap_name};
use crate::edit_overlay::{Projector, polyline};

/// Outline of a placement the world accepts.
const OK: Color32 = Color32::from_rgb(120, 230, 120);
/// Outline of an accepted one some of whose pieces would fall.
const FALLS: Color32 = Color32::from_rgb(250, 180, 60);
/// Outline of a refused one.
const REFUSED: Color32 = Color32::from_rgb(255, 90, 80);
/// Tint colours of piece colours 1-7.
const PIECE_COLOURS: [Color32; 7] = [
    Color32::from_rgb(230, 80, 80),
    Color32::from_rgb(80, 200, 90),
    Color32::from_rgb(80, 130, 240),
    Color32::from_rgb(240, 210, 60),
    Color32::from_rgb(200, 90, 220),
    Color32::from_rgb(70, 210, 220),
    Color32::from_rgb(250, 150, 60),
];
/// The tint covers pieces this far from the crosshair (voxels).
const TINT_REACH: i32 = 48;
/// Most faces the tint draws.
const TINT_FACES: usize = 4096;
/// The twelve edges of a box by corner index (bit 0 x, 1 y, 2 z).
const EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

/// World metres of a pattern-local point (voxels) of `cmd`.
fn to_world(cmd: &PlaceCommand, yaw: &Yaw, local: IVec3) -> DVec3 {
    let a = cmd.anchor + yaw.to_world(local.as_i64vec3() * 256);
    a.as_dvec3() / (256.0 * VOXELS_PER_METER as f64)
}

/// Draw the planned placement: its pieces' outlines and the report.
pub(crate) fn preview(ctx: &egui::Context, camera: &Camera, build: &BuildTool) {
    let Some(plan) = build.plan.as_ref().filter(|_| build.active) else {
        return;
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("build_preview"),
    ));
    let proj = Projector::new(ctx, camera);
    let colour = match &plan.result {
        Ok(p) if p.falls.is_some_and(|n| n > 0) => FALLS,
        Ok(_) => OK,
        Err(_) => REFUSED,
    };
    let yaw = Yaw::new(plan.cmd.yaw);
    let corner = |b: &LocalBox, i: usize| {
        let l = IVec3::new(
            if i & 1 == 0 { b.min.x } else { b.max.x },
            if i & 2 == 0 { b.min.y } else { b.max.y },
            if i & 4 == 0 { b.min.z } else { b.max.z },
        );
        proj.rel(to_world(&plan.cmd, &yaw, l))
    };
    for (_, b) in &plan.boxes {
        let c: [Vec3; 8] = std::array::from_fn(|i| corner(b, i));
        for (a, z) in EDGES {
            polyline(&painter, &proj, &[c[a], c[z]], false, colour);
        }
    }
    let at = ctx.viewport_rect().center() + egui::vec2(24.0, 24.0);
    let galley = painter.layout_no_wrap(plan.text.clone(), FontId::proportional(13.0), colour);
    let rect = egui::Rect::from_min_size(at, galley.size()).expand(4.0);
    painter.rect_filled(rect, 3.0, Color32::from_black_alpha(150));
    painter.galley(at, galley, colour);
}

/// The F1 panel's line for the voxel under the crosshair: material, piece
/// colour, grain axis, built, placement record.
pub(crate) fn inspector_line(world: &World, pick: &Pick) -> String {
    if pick.hit.object.is_some() || pick.hit.level != 0 {
        return "inspect: level 0 world voxels only".into();
    }
    let v = pick.hit.voxel;
    let b = world.structure(v);
    let name = world.materials.name(pick.hit.material).unwrap_or("?");
    let grain = b.grain_axis().map_or_else(
        || "none".to_string(),
        |a| format!("({} {} {})", a.x, a.y, a.z),
    );
    let record = world
        .placement_at(v)
        .map_or_else(|| "none".to_string(), |s| s.to_string());
    format!(
        "inspect {name}: colour {}, grain {grain}, {}, record {record}",
        b.colour(),
        if b.is_built() { "built" } else { "natural" }
    )
}

/// The panel's building section: the pattern and its materials, the
/// overlap mode, snap, the yaw and the tint.
pub(crate) fn panel_section(ui: &mut egui::Ui, build: &mut BuildTool, world: &World) {
    if !build.active {
        ui.label("building tool: hold the build item (inventory, Tools)");
        return;
    }
    ui.label("building tool (the held build item)");
    let patterns = world.patterns.table();
    if patterns.is_empty() {
        ui.label("the content pack has no patterns.toml");
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (id, name) in &patterns {
            if ui
                .selectable_label(build.pattern == Some(*id), name.as_str())
                .clicked()
                && build.pattern != Some(*id)
            {
                build.pattern = Some(*id);
                build.materials = Default::default();
            }
        }
    });
    if let Some(p) = build.pattern.and_then(|id| world.patterns.get(id)) {
        let defaults = p.default_materials();
        for (slot, &default) in defaults.iter().enumerate().take(p.material_slots()) {
            let current = match build.materials[slot] {
                0 => default,
                m => m,
            };
            egui::ComboBox::from_id_salt(("build_material", slot))
                .selected_text(world.materials.name(current).unwrap_or("?"))
                .show_ui(ui, |ui| {
                    for m in 1..=255u8 {
                        if let Some(name) = world.materials.name(m)
                            && world.materials.solid(m)
                        {
                            ui.selectable_value(&mut build.materials[slot], m, name);
                        }
                    }
                });
        }
    }
    ui.horizontal(|ui| {
        ui.label("overlap");
        for o in [Overlap::Refuse, Overlap::FillAir, Overlap::Overwrite] {
            ui.selectable_value(&mut build.overlap, o, overlap_name(o));
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut build.snap, "snap (Q)");
        ui.checkbox(&mut build.tint, "piece colours");
    });
    let mut deg = build.yaw_offset as f32 / 65536.0 * 360.0;
    if ui
        .add(egui::Slider::new(&mut deg, 0.0..=359.9).text("yaw offset ° (, .)"))
        .changed()
    {
        build.yaw_offset = ((deg / 360.0 * 65536.0).round() as u32 % 65536) as u16;
    }
}

/// Tint the visible faces of placed pieces near the crosshair by piece
/// colour (`U`): CPU data drawn with egui, only while the tint is on.
pub(crate) fn tint(ctx: &egui::Context, camera: &Camera, world: &World, pick: &Pick) {
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("piece_tint"),
    ));
    let proj = Projector::new(ctx, camera);
    let vpm = VOXELS_PER_METER as f64;
    let centre = (pick.point * vpm).floor().as_ivec3();
    let eye = camera.position * vpm;
    let (lo, hi): (IVec3, IVec3) = ((centre - TINT_REACH) >> 3, (centre + TINT_REACH) >> 3);
    let mut faces = 0;
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let key = IVec3::new(x, y, z);
                let Some(page) = world.structure_layer.page(key) else {
                    continue;
                };
                for lz in 0..8 {
                    for ly in 0..8 {
                        for lx in 0..8 {
                            let l = IVec3::new(lx, ly, lz);
                            let b = lithium_core::attr::StructureByte(
                                page[brick_index_v(l.as_uvec3())],
                            );
                            if b.colour() == 0 {
                                continue;
                            }
                            let v = key * 8 + l;
                            let fill = PIECE_COLOURS[b.colour() as usize - 1].gamma_multiply(0.45);
                            faces += tint_voxel(&painter, &proj, world, eye, v, fill);
                            if faces >= TINT_FACES {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Draw voxel `v`'s faces that face the eye (voxels), open to a
/// non-solid neighbour, and are the first thing a ray from the eye meets.
fn tint_voxel(
    painter: &egui::Painter,
    proj: &Projector,
    world: &World,
    eye: DVec3,
    v: IVec3,
    fill: Color32,
) -> usize {
    let mut n = 0;
    let vpm = VOXELS_PER_METER as f64;
    for axis in 0..3 {
        for sign in [-1, 1] {
            let mut f = IVec3::ZERO;
            f[axis] = sign;
            let centre = v.as_dvec3() + 0.5 + f.as_dvec3() * 0.5;
            if (eye - centre).dot(f.as_dvec3()) <= 0.0
                || world.materials.solid(world.get_voxel(0, v + f))
            {
                continue;
            }
            let dir = (centre - eye).as_vec3();
            let ray = Ray::from_world(eye / vpm, dir.normalize());
            let seen = world
                .raycast(ray, dir.length() / vpm as f32 + 0.1)
                .is_some_and(|h| h.object.is_none() && h.level == 0 && h.voxel == v);
            if !seen {
                continue;
            }
            let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
            let quad: Vec<Pos2> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .filter_map(|&(a, b)| {
                    let mut p = centre;
                    p[u] += a * 0.5;
                    p[w] += b * 0.5;
                    proj.project(proj.rel(p / vpm))
                })
                .collect();
            if quad.len() == 4 {
                painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
                n += 1;
            }
        }
    }
    n
}

/// The placement's dry-run text: pattern and extent, then the material
/// counts or the refusal.
pub(crate) fn describe(world: &World, plan: &crate::building::Planned) -> String {
    use std::fmt::Write as _;
    let m = |id: u8| world.materials.name(id).unwrap_or("?");
    let list = |l: &[(u8, u32)]| {
        l.iter()
            .map(|(id, n)| format!("{} {n}", m(*id)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let name = world
        .patterns
        .get(plan.cmd.pattern)
        .map_or("?", |p| p.name());
    let e = plan.cmd.extent;
    let mut s = format!("{name} {}×{}×{} · {}", e[0], e[1], e[2], plan.source.name());
    match &plan.result {
        Ok(p) => {
            let r = &p.report;
            let _ = write!(s, "\n{} pieces: {}", p.pieces, list(&r.written));
            for (what, l) in [
                ("replaces", &r.replaced),
                ("over foliage", &r.foliage),
                ("displaces", &r.displaced),
            ] {
                if !l.is_empty() {
                    let _ = write!(s, "\n{what}: {}", list(l));
                }
            }
            match p.falls {
                Some(0) => {}
                Some(n) => {
                    let _ = write!(s, "\nwill fall: {n} pieces past their load limits");
                }
                None => s.push_str("\nload: too big to tell"),
            }
        }
        Err(e) => {
            let _ = write!(s, "\n{}", crate::building::refusal("place", e));
        }
    }
    s
}
