//! The menu screens: a centred panel in the theme's style over a dimmed
//! view, one function per [`Screen`], built from [`super::layout`]. They
//! read the session and return a [`MenuAction`]; the save list's delete
//! and the clipboard are the only things they do themselves.

use egui::{Align2, Id, LayerId, Order, RichText, Sense, Ui, Vec2};
use lithium_content::UiStyle;

use super::layout;
use super::state::SettingsTab;
use super::theme::Theme;
use super::{Menu, MenuAction, MenuInputs, Screen};
use crate::sky::TimeRequest;

/// Height of the save lists.
const LIST_PT: f32 = 300.0;
/// The settings screen's height around a page (heading, tabs, Back,
/// margins), at scale 1.
const SETTINGS_CHROME_PT: f32 = 300.0;

/// Dim the view behind the menus.
pub(super) fn backdrop(ctx: &egui::Context, theme: &super::theme::Theme) {
    let painter = ctx.layer_painter(LayerId::new(Order::Background, Id::new("menu-backdrop")));
    painter.rect_filled(ctx.viewport_rect(), 0.0, theme.backdrop);
}

/// Cover the view with `text` while the app is busy for longer than a
/// frame (a world reloading at another size).
pub(crate) fn loading(ctx: &egui::Context, theme: &super::theme::Theme, text: &str) {
    let layer = LayerId::new(Order::Foreground, Id::new("loading"));
    let rect = ctx.viewport_rect();
    let painter = ctx.layer_painter(layer);
    painter.rect_filled(rect, 0.0, theme.style.visuals.panel_fill);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(28.0 * theme.scale),
        theme.style.visuals.text_color(),
    );
}

/// Draw `screen`.
pub(super) fn show(
    ctx: &egui::Context,
    screen: Screen,
    menu: &mut Menu,
    inputs: &mut MenuInputs<'_>,
) -> MenuAction {
    let theme = menu.theme.clone();
    let mut action = MenuAction::None;
    let width = theme
        .menu_width
        .min(ctx.viewport_rect().width() - 2.0 * theme.margin - 32.0)
        .max(200.0 * theme.scale);
    egui::Area::new(Id::new("menu"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.set_style(theme.style.clone());
            ui.vertical_centered(|ui| {
                if screen == Screen::Title {
                    title(ui, &theme);
                }
                super::voxel::panel(ui, &theme, |ui| {
                    ui.set_width(width);
                    action = match screen {
                        Screen::Title => title_buttons(ui, menu, inputs),
                        Screen::Pause => pause(ui, &theme),
                        Screen::Settings => settings(ui, menu, inputs),
                        Screen::World => world(ui, menu, inputs),
                        Screen::NewWorld => new_world(ui, menu),
                        Screen::Save => save(ui, menu),
                        Screen::Load => load(ui, menu),
                        Screen::Dev => dev(ui, menu, inputs),
                        Screen::Multiplayer => multiplayer(ui, menu),
                    };
                    if !menu.status.is_empty() {
                        layout::note(ui, &menu.status, theme.text_weak);
                    }
                });
            });
        });
    action
}

/// The game's name over the title screen's panel, in the logo font; the
/// voxel styles extrude it into a block a sixteenth of its size deep.
fn title(ui: &mut Ui, theme: &Theme) {
    let font = egui::FontId::new(theme.title_pt, theme.logo_family.clone());
    let galley = ui
        .painter()
        .layout_no_wrap(theme.title.clone(), font, theme.accent);
    let depth = if theme.look == UiStyle::Flat {
        0.0
    } else {
        (theme.title_pt / 16.0).round()
    };
    let (rect, _) = ui.allocate_exact_size(galley.size() + Vec2::splat(depth), Sense::hover());
    let p = ui.painter();
    let [r, g, b, _] = theme.accent.to_array();
    let side = |t: f32| {
        let k = 0.55 - 0.25 * t;
        egui::Color32::from_rgb(
            (r as f32 * k) as u8,
            (g as f32 * k) as u8,
            (b as f32 * k) as u8,
        )
    };
    for i in (1..=depth as u32).rev() {
        let t = i as f32 / depth;
        p.galley_with_override_text_color(
            rect.min + Vec2::splat(i as f32),
            galley.clone(),
            side(t),
        );
    }
    p.galley(rect.min, galley, theme.accent);
    if !theme.subtitle.is_empty() {
        ui.label(RichText::new(&theme.subtitle).color(theme.text_weak));
    }
    ui.add_space(theme.gap);
}

/// A full-width menu button.
fn button(ui: &mut Ui, theme: &Theme, text: &str) -> bool {
    layout::wide(ui, theme, text, true)
}

/// A button as wide as its text.
fn small(ui: &mut Ui, theme: &Theme, text: &str) -> egui::Response {
    layout::button(ui, theme, text, false)
}

/// "Back" at the bottom of a sub-screen, under a section line.
fn back(ui: &mut Ui, theme: &Theme) -> bool {
    layout::section(ui, theme);
    button(ui, theme, "Back")
}

/// Title: continue the newest save, play the world shown, a new world,
/// load, settings, quit.
fn title_buttons(ui: &mut Ui, menu: &Menu, inputs: &MenuInputs<'_>) -> MenuAction {
    let t = &menu.theme;
    let mut a = MenuAction::None;
    if let Some(s) = menu.saves.newest()
        && button(ui, t, &format!("Continue: {}", s.name))
    {
        a = MenuAction::Continue(s.path.clone());
    }
    if button(ui, t, &format!("Play (seed {})", inputs.seed)) {
        a = MenuAction::Play;
    }
    if button(ui, t, "New world") {
        a = MenuAction::Open(Screen::NewWorld);
    }
    if button(ui, t, "Multiplayer") {
        a = MenuAction::Open(Screen::Multiplayer);
    }
    if layout::wide(ui, t, "Load", !menu.saves.slots.is_empty()) {
        a = MenuAction::Open(Screen::Load);
    }
    if button(ui, t, "Settings") {
        a = MenuAction::Open(Screen::Settings);
    }
    if button(ui, t, "Quit") {
        a = MenuAction::Quit;
    }
    a
}

/// Pause: resume, settings, world, save, load, multiplayer, dev, quit to
/// title, quit.
fn pause(ui: &mut Ui, theme: &Theme) -> MenuAction {
    let mut a = MenuAction::None;
    for (label, act) in [
        ("Resume", MenuAction::Play),
        ("Settings", MenuAction::Open(Screen::Settings)),
        ("World", MenuAction::Open(Screen::World)),
        ("Save", MenuAction::Open(Screen::Save)),
        ("Load", MenuAction::Open(Screen::Load)),
        ("Multiplayer", MenuAction::Open(Screen::Multiplayer)),
        ("Dev", MenuAction::Open(Screen::Dev)),
        ("Quit to title", MenuAction::QuitToTitle),
        ("Quit", MenuAction::Quit),
    ] {
        if button(ui, theme, label) {
            a = act;
        }
    }
    a
}

/// Settings: the tab bar and the open tab.
fn settings(ui: &mut Ui, menu: &mut Menu, inputs: &mut MenuInputs<'_>) -> MenuAction {
    let theme = menu.theme.clone();
    layout::heading(ui, &theme, "Settings");
    let tabs = SettingsTab::ALL.map(|t| t.label());
    let open = SettingsTab::ALL.iter().position(|&t| t == menu.state.tab);
    if let Some(i) = layout::choice(ui, &theme, &tabs, open) {
        menu.state.tab = SettingsTab::ALL[i];
        menu.capture = None;
    }
    layout::section(ui, &theme);
    let s = &mut inputs.settings;
    // A page taller than the window scrolls, leaving room for the
    // heading, the tabs and Back (Controls scrolls its own list).
    let room = (ui.ctx().viewport_rect().height() - SETTINGS_CHROME_PT * theme.scale)
        .max(160.0 * theme.scale);
    let page = |ui: &mut Ui, show: &mut dyn FnMut(&mut Ui)| {
        egui::ScrollArea::vertical()
            .max_height(room)
            .auto_shrink([false, true])
            .show(ui, |ui| show(ui));
    };
    match menu.state.tab {
        SettingsTab::Video => page(ui, &mut |ui| super::settings_pages::video(ui, menu, s)),
        SettingsTab::Audio => page(ui, &mut |ui| super::settings_pages::audio(ui, menu, s)),
        SettingsTab::Camera => page(ui, &mut |ui| super::settings_pages::camera(ui, menu, s)),
        SettingsTab::Controls => super::controls_page::ui(ui, menu, s),
    }
    if s.machine.path.is_none() {
        layout::note(
            ui,
            "this session keeps no settings file (--no-settings): changes last until you quit",
            theme.text_weak,
        );
    }
    if back(ui, &theme) {
        MenuAction::Back
    } else {
        MenuAction::None
    }
}

/// World: the time of day, stopping the day, the seed.
fn world(ui: &mut Ui, menu: &Menu, inputs: &MenuInputs<'_>) -> MenuAction {
    let t = &menu.theme;
    layout::heading(ui, t, "World");
    let mut a = MenuAction::None;
    let w = inputs.world;
    ui.label(crate::sky::overlay_line(w));
    let mut hour = w.clock.hour() as f32;
    let text = format!("{hour:.1} h");
    let slider = egui::Slider::new(&mut hour, 0.0..=24.0).clamping(egui::SliderClamping::Always);
    if layout::slider(ui, t, "time of day", slider, text).changed() {
        a = MenuAction::Time(TimeRequest::Hour(hour as f64));
    }
    let h = crate::sky::SCRUB_HOURS;
    let (back_h, on_h) = (format!("-{h} h"), format!("+{h} h"));
    layout::row(ui, t, "skip", |ui| {
        match layout::choice(ui, t, &[&back_h, &on_h], None) {
            Some(0) => a = MenuAction::Time(TimeRequest::Scrub(-h)),
            Some(_) => a = MenuAction::Time(TimeRequest::Scrub(h)),
            None => {}
        }
    });
    let mut running = w.clock.day.is_running();
    if layout::check(ui, t, "the day runs", &mut running).changed() {
        a = MenuAction::Time(TimeRequest::TogglePause);
    }
    layout::section(ui, t);
    layout::row(ui, t, &format!("seed {}", inputs.seed), |ui| {
        if small(ui, t, "Copy seed")
            .on_hover_text("Share it: New world takes it as its seed")
            .clicked()
        {
            ui.ctx().copy_text(inputs.seed.to_string());
        }
    });
    if back(ui, t) {
        a = MenuAction::Back;
    }
    a
}

/// New world: the seed and the options.
fn new_world(ui: &mut Ui, menu: &mut Menu) -> MenuAction {
    let t = menu.theme.clone();
    layout::heading(ui, &t, "New world");
    let f = &mut menu.form;
    layout::row(ui, &t, "seed", |ui| {
        let random = layout::fit(ui, &t, "Random");
        let w = ui.available_width() - random - t.gap;
        super::voxel::text_edit(
            ui,
            &t,
            egui::TextEdit::singleline(&mut f.seed)
                .hint_text("random")
                .desired_width(w - 2.0 * t.inset),
        )
        .on_hover_text("A number, or any text (hashed into a number); empty draws a random seed");
        if small(ui, &t, "Random").clicked() {
            f.seed = super::world_form::random_seed().to_string();
        }
    });
    layout::row(ui, &t, "start", |ui| {
        let starts = ["the seed's spawn", "the origin"];
        if let Some(i) = layout::choice(ui, &t, &starts, Some(f.origin as usize)) {
            f.origin = i == 1;
        }
    });
    layout::check(ui, &t, "water", &mut f.water).on_hover_text("Seas, lakes and rivers");
    layout::note(
        ui,
        "The world you are in is replaced; save it first to keep it.",
        t.text_weak,
    );
    let mut a = MenuAction::None;
    if button(ui, &t, "Create") {
        a = MenuAction::NewWorld(menu.form.world());
    }
    if back(ui, &t) {
        a = MenuAction::Back;
    }
    a
}

/// Multiplayer: host this world, or join an address; leave.
fn multiplayer(ui: &mut Ui, menu: &mut Menu) -> MenuAction {
    let t = menu.theme.clone();
    layout::heading(ui, &t, "Multiplayer");
    for (label, value, hint) in [
        ("address", &mut menu.net_address, "the host's address"),
        ("port", &mut menu.net_port, "7700"),
    ] {
        layout::row(ui, &t, label, |ui| {
            let w = ui.available_width();
            super::voxel::text_edit(
                ui,
                &t,
                egui::TextEdit::singleline(value)
                    .hint_text(hint)
                    .desired_width(w - 2.0 * t.inset),
            );
        });
    }
    layout::note(
        ui,
        "Host makes this world a game others join on the port; Join plays the game at the address and port.",
        t.text_weak,
    );
    let port = menu.net_port.trim().parse::<u16>().ok();
    let mut a = MenuAction::None;
    if layout::wide(ui, &t, "Host this world", port.is_some()) {
        a = MenuAction::Host(port.unwrap_or(lithium_net::DEFAULT_PORT));
    }
    if layout::wide(ui, &t, "Join", !menu.net_address.trim().is_empty()) {
        let addr = menu.net_address.trim();
        a = MenuAction::Join(match port {
            Some(p) if !addr.contains(':') => format!("{addr}:{p}"),
            _ => addr.to_string(),
        });
    }
    if button(ui, &t, "Leave the game") {
        a = MenuAction::Leave;
    }
    if back(ui, &t) {
        a = MenuAction::Back;
    }
    a
}

/// Save: a slot name, the slots (click one to overwrite it).
fn save(ui: &mut Ui, menu: &mut Menu) -> MenuAction {
    let t = menu.theme.clone();
    layout::heading(ui, &t, "Save");
    let mut a = MenuAction::None;
    layout::row(ui, &t, "name", |ui| {
        let w = ui.available_width() - 2.0 * t.inset;
        super::voxel::text_edit(
            ui,
            &t,
            egui::TextEdit::singleline(&mut menu.save_name).desired_width(w),
        );
    });
    let path = menu.saves.path_for(menu.save_name.trim());
    let exists = menu.saves.get(menu.save_name.trim()).is_some();
    let confirming = path.is_some() && menu.confirm == path;
    let label = if confirming {
        format!("Overwrite {}? Click again", menu.save_name.trim())
    } else {
        "Save".to_owned()
    };
    if layout::wide(ui, &t, &label, path.is_some())
        && let Some(p) = path.clone()
    {
        if exists && !confirming {
            menu.confirm = Some(p);
        } else {
            menu.confirm = None;
            a = MenuAction::Save(p);
        }
    }
    if path.is_none() && !menu.save_name.trim().is_empty() {
        layout::note(
            ui,
            "letters, digits, spaces, - and _ only (48 at most)",
            t.warning,
        );
    }
    layout::section(ui, &t);
    slot_list(ui, menu, |ui, menu, i| {
        if small(ui, &t, "Use name").clicked() {
            menu.save_name = menu.saves.slots[i].name.clone();
            menu.confirm = None;
        }
    });
    if back(ui, &t) {
        a = MenuAction::Back;
    }
    a
}

/// Load: every slot with load, copy path (share) and delete.
fn load(ui: &mut Ui, menu: &mut Menu) -> MenuAction {
    let t = menu.theme.clone();
    layout::heading(ui, &t, "Load");
    let mut a = MenuAction::None;
    // One width for the row's buttons, "Delete? Again" included.
    let labels = ["Load", "Copy path", "Delete", "Delete? Again"];
    slot_list(ui, menu, |ui, menu, i| {
        let path = menu.saves.slots[i].path.clone();
        let w = layout::width_of(ui, &t, &labels);
        let size = Vec2::new(w, t.control_h);
        if super::voxel::button(ui, &t, "Load", false, size).clicked() {
            a = MenuAction::Load(path.clone());
        }
        if super::voxel::button(ui, &t, "Copy path", false, size)
            .on_hover_text("Share the save: it is this one file")
            .clicked()
        {
            let shown = std::path::absolute(&path).unwrap_or_else(|_| path.clone());
            ui.ctx().copy_text(shown.display().to_string());
            menu.status = format!("copied {}", shown.display());
        }
        let confirming = menu.confirm.as_ref() == Some(&path);
        let shown = if confirming { 3 } else { 2 };
        if super::voxel::button(ui, &t, labels[shown], confirming, size).clicked() {
            if confirming {
                menu.confirm = None;
                menu.status = match menu.saves.delete(&path) {
                    Ok(()) => format!("deleted {}", path.display()),
                    Err(e) => e,
                };
            } else {
                menu.confirm = Some(path);
            }
        }
    });
    if back(ui, &t) {
        a = MenuAction::Back;
    }
    a
}

/// The slots, newest first, each a row of its name, date and size and
/// the buttons `row` adds. A row's buttons may change the list (delete):
/// the rows are drawn by index and stop when the list shrinks.
fn slot_list(ui: &mut Ui, menu: &mut Menu, mut row: impl FnMut(&mut Ui, &mut Menu, usize)) {
    let t = menu.theme.clone();
    if let Some(e) = &menu.saves.error {
        layout::note(ui, e, t.error);
    }
    if menu.saves.slots.is_empty() {
        layout::note(
            ui,
            format!("no saves in {}", menu.saves.dir.display()),
            t.text_weak,
        );
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(layout::units(&t, LIST_PT * t.scale))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            let mut i = 0;
            while i < menu.saves.slots.len() {
                let s = &menu.saves.slots[i];
                let (name, info) = (
                    s.name.clone(),
                    format!(
                        "{}  ·  {:.1} MB",
                        s.date,
                        s.bytes as f64 / lithium_core::stats::MIB
                    ),
                );
                ui.horizontal(|ui| {
                    ui.set_min_height(t.control_h);
                    ui.vertical(|ui| {
                        ui.strong(name);
                        ui.label(RichText::new(info).small().color(t.text_weak));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        row(ui, menu, i);
                    });
                });
                layout::section(ui, &t);
                i += 1;
            }
        });
}

/// Dev: the F1 overlay, the A/B panel, the performance overlay, vsync.
fn dev(ui: &mut Ui, menu: &Menu, inputs: &mut MenuInputs<'_>) -> MenuAction {
    let t = &menu.theme;
    layout::heading(ui, t, "Dev");
    let d = &mut inputs.dev;
    layout::check(ui, t, "F1 debug overlay", d.overlay);
    layout::check(ui, t, "A/B panel (F3)", d.ab);
    layout::check(ui, t, "performance overlay (F6)", d.perf);
    layout::check(ui, t, "vsync (F2)", inputs.settings.vsync);
    if back(ui, t) {
        MenuAction::Back
    } else {
        MenuAction::None
    }
}
