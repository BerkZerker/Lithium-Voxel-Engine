//! The A/B window (F3): every field of the A/B registry with its control
//! and the measured cost of its values (median GPU and CPU frame time of 60 frames, `ab::meter`).
//! F4 flips the last change; "freeze camera" holds the view still so both
//! sides are timed on the same pixels.

use std::fmt::Write as _;

use crate::ab::panel::AbPanel;
use crate::ab::{AbField, AbKind, AbValue};

/// Draw the window (when shown).
pub(crate) fn ui(ctx: &egui::Context, p: &mut AbPanel) {
    if !p.visible {
        return;
    }
    let r = ctx.viewport_rect();
    let mut open = true;
    egui::Window::new("A/B")
        .open(&mut open)
        .default_pos([360.0f32.min(r.right() - 420.0).max(0.0), 12.0])
        .default_width(420.0)
        .resizable(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let mut frozen = p.frozen.is_some();
                if ui
                    .toggle_value(&mut frozen, "freeze camera")
                    .on_hover_text("Hold the view still so A and B are timed on the same pixels")
                    .changed()
                {
                    p.freeze_requested = true;
                }
                if ui
                    .button("copy as look.toml")
                    .on_hover_text("Write the image's look to looks/ab-look-N.toml beside the pack (never into it)")
                    .clicked()
                {
                    p.copy_requested = true;
                }
                if ui
                    .button("save to pack")
                    .on_hover_text("Write the fields marked \"pack\" into the content pack's own files (its game defaults: look.toml, sky.toml), changing only those keys")
                    .clicked()
                {
                    p.save_requested = true;
                }
            });
            ui.label("F4 flips the last change; costs: median of 60 frames, 30 after a change");
            if let Some((i, left)) = p.meter.progress() {
                p.scratch.clear();
                let name = p.registry.fields().get(i).map_or("?", |f| f.name.as_str());
                let _ = write!(p.scratch, "measuring {name}: {left} frames");
                ui.label(p.scratch.as_str());
            }
            if !p.status.is_empty() {
                ui.label(p.status.as_str());
            }
            ui.separator();
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                fields(ui, p);
            });
        });
    if !open {
        p.visible = false;
    }
}

fn fields(ui: &mut egui::Ui, p: &mut AbPanel) {
    let mut group = "";
    egui::Grid::new("ab_fields")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            for i in 0..p.registry.fields().len() {
                let f = &p.registry.fields()[i];
                if f.group != group {
                    group = f.group;
                    ui.strong(group);
                    ui.end_row();
                }
                name_cell(ui, f, &mut p.scratch);
                let value = p.values.get(i).copied().flatten();
                let refused = p.refused.get(i).copied().unwrap_or(0);
                if let Some(v) = control(ui, i, f, value, refused, &mut p.drag) {
                    p.request = Some((i, v));
                }
                let mut text = std::mem::take(&mut p.scratch);
                text.clear();
                cost(&mut text, p, i, value);
                ui.label(text.as_str());
                p.scratch = text;
                ui.end_row();
            }
        });
}

fn name_cell(ui: &mut egui::Ui, f: &AbField, scratch: &mut String) {
    scratch.clear();
    scratch.push_str(&f.name);
    if f.pack.is_some() {
        scratch.push_str(" (pack)");
    }
    let r = ui.label(scratch.as_str());
    let help = f.help;
    if !help.is_empty() {
        r.on_hover_text(help);
    }
}

/// The field's control; returns a value the user picked.
fn control(
    ui: &mut egui::Ui,
    i: usize,
    f: &AbField,
    value: Option<AbValue>,
    refused: u64,
    drag: &mut Option<(usize, f32)>,
) -> Option<AbValue> {
    let Some(value) = value else {
        ui.add_enabled(false, egui::Label::new("not in this build"));
        return None;
    };
    let mut picked = None;
    match (&f.kind, value) {
        (AbKind::Toggle, AbValue::Bool(mut b)) => {
            let enabled = refused & (1 << (!b as u32)) == 0;
            if ui
                .add_enabled(enabled, egui::Checkbox::without_text(&mut b))
                .changed()
            {
                picked = Some(AbValue::Bool(b));
            }
        }
        (AbKind::Choice(options), AbValue::Index(cur)) => {
            egui::ComboBox::from_id_salt(("ab", i))
                .selected_text(options.get(cur).map_or("?", String::as_str))
                .show_ui(ui, |ui| {
                    for (k, o) in options.iter().enumerate() {
                        let ok = k >= 64 || refused & (1 << k) == 0;
                        let r = ui.add_enabled(ok, egui::Button::selectable(k == cur, o));
                        let r = if ok {
                            r
                        } else {
                            r.on_disabled_hover_text(f.refused_note)
                        };
                        if r.clicked() && k != cur {
                            picked = Some(AbValue::Index(k));
                        }
                    }
                });
        }
        (AbKind::Range { min, max }, AbValue::Number(cur)) => {
            let mut x = match *drag {
                Some((d, x)) if d == i => x,
                _ => cur,
            };
            let r = ui.add(egui::Slider::new(&mut x, *min..=*max));
            if r.dragged() {
                *drag = Some((i, x));
            } else if r.drag_stopped() || r.changed() {
                *drag = None;
                if x != cur {
                    picked = Some(AbValue::Number(x));
                }
            }
        }
        _ => {
            ui.label("?");
        }
    }
    picked
}

/// "GPU 5.20 CPU 1.10 ms, vs off -1.31 / +0.02" for the current value.
fn cost(out: &mut String, p: &AbPanel, i: usize, value: Option<AbValue>) {
    let Some(value) = value else { return };
    let Some(cur) = p.meter.sample(i, value) else {
        if p.meter.samples(i).next().is_some() {
            out.push_str("not measured");
        }
        return;
    };
    let gpu = |x: f32, out: &mut String| {
        if x > 0.0 {
            let _ = write!(out, "GPU {x:.2} ");
        }
    };
    gpu(cur.gpu_ms, out);
    let _ = write!(out, "CPU {:.2} ms", cur.cpu_ms);
    if let Some(other) = p.meter.samples(i).filter(|s| s.value != value).last() {
        let f = &p.registry.fields()[i];
        out.push_str(", vs ");
        f.format(other.value, out);
        if cur.gpu_ms > 0.0 {
            let _ = write!(out, " GPU {:+.2}", cur.gpu_ms - other.gpu_ms);
        }
        let _ = write!(out, " CPU {:+.2}", cur.cpu_ms - other.cpu_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ab::meter::{SETTLE_FRAMES, WINDOW};
    use crate::profile::{CpuStages, FrameHistory, FrameRecord};

    /// The window's CPU cost per frame (layout and tessellation, the part
    /// the overlay stage measures besides the GPU upload of a few hundred
    /// triangles), headless at 1920x1080, every field with two measured
    /// values. `cargo test --release -p lithium-app -- --ignored ab_panel_cost`.
    #[test]
    #[ignore = "timing; prints the A/B window's CPU cost"]
    fn ab_panel_cost() {
        let args = crate::ab::tests_args();
        let mut scene = crate::scene::Scene::build_fixed(&args).expect("scene");
        let mut machine = crate::settings::LiveSettings::fixed(&args).expect("machine");
        let mut panel = AbPanel::new(&scene, true);
        let mut history = FrameHistory::default();
        let frame = |h: &mut FrameHistory, p: &mut AbPanel| {
            let r = FrameRecord {
                interval: 16.0,
                cpu: 1.0,
                gpu: 5.0,
            };
            h.push(r, &CpuStages::default(), 0.0);
            p.meter.on_frame(h);
        };
        for i in 0..panel.registry.fields().len() {
            for v in [AbValue::Bool(false), AbValue::Index(1)] {
                for _ in 0..SETTLE_FRAMES + WINDOW as u32 {
                    frame(&mut history, &mut panel);
                }
                panel.meter.changed(i, None, v, &history);
            }
        }
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1920.0, 1080.0),
            )),
            ..Default::default()
        };
        let mut time = |draw: bool, panel: &mut AbPanel, n: u32| {
            let t = std::time::Instant::now();
            for _ in 0..n {
                if draw {
                    panel.refresh(&mut scene, &mut machine);
                }
                let out = ctx.run_ui(input(), |root| {
                    if draw {
                        ui(root.ctx(), panel);
                    }
                });
                let jobs = ctx.tessellate(out.shapes, out.pixels_per_point);
                std::hint::black_box(jobs);
            }
            t.elapsed().as_secs_f64() * 1000.0 / n as f64
        };
        time(true, &mut panel, 50);
        let (mut off, mut on) = (f64::MAX, f64::MAX);
        for _ in 0..3 {
            off = off.min(time(false, &mut panel, 300));
            on = on.min(time(true, &mut panel, 300));
        }
        println!(
            "A/B window: {on:.3} ms per frame with it, {off:.3} without: {:.3} ms",
            on - off
        );
    }
}
