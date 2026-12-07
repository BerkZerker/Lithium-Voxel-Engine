//! The one list of every interactive action and its default input, shown
//! in its own "Controls" pane next to the F1 overlay. Keep it in step
//! with the default bindings (`actions.rs`), what `App` does with each
//! action (`app/input.rs`) and the controls table in `README.md` (the
//! same rows in the same order; a test checks the keys).

/// (input, action) for every binding, in the order the overlay lists them.
pub(crate) const CONTROLS: &[(&str, &str)] = &[
    ("Left click on the view", "Grab the mouse"),
    (
        "Esc",
        "The pause menu; in a menu, back; closes the inventory first",
    ),
    ("Mouse", "Look (while grabbed)"),
    ("W A S D", "Move"),
    (
        "Space / Ctrl",
        "Up / down (walking: Space jumps; swimming: rise / dive); falling, Space opens the glider's wings, Space again or Ctrl closes them",
    ),
    ("Shift", "Sprint; gliding, held, a boost"),
    ("F", "Switch walking and free flight"),
    (
        "Gliding",
        "Steering on the A/B panel (F3): mouse aims (A / D bank harder), A / D bank (mouse pitches), or the mouse as a stick (A / D rudder); W / S pitch",
    ),
    ("1 to 9", "Select a hotbar slot (E changes what they hold)"),
    ("Mouse wheel", "Next / previous hotbar slot"),
    (
        "Alt + mouse wheel",
        "Brush radius (0.1 to 8 m); with a break tool its force (0.05 to 16)",
    ),
    (
        "Left mouse button (grabbed)",
        "Dig with the brush (hold to paint); with a break tool, break at the crosshair; with the build item, remove a piece; with the objects item carrying, throw it",
    ),
    (
        "Right mouse button (grabbed)",
        "Use the held item: place a material (hold to paint), flatten, torch, fire, gust; objects: pick up the object at the crosshair or cut the brush region into one and carry it, again to drop it; with the build item, drag to lay the pattern",
    ),
    (
        "Q",
        "The held item's options: hold for a ring (aim with the mouse, release to pick), tap to cycle. A material: sphere, box, cylinder, flatten; build: snap / free; torch: carry it lit / place",
    ),
    (
        ", / .",
        "With the build item: turn the placement (Shift: an eighth turn)",
    ),
    (
        "E",
        "Inventory: every item; click or drag into the hotbar, right click a slot to clear it",
    ),
    (
        "/ or T",
        "Console: type a command (/help lists them; Tab completes, Up / Down the history, Enter runs, Esc closes)",
    ),
    ("M", "Mute / unmute the sound"),
    ("Shift+M", "Mute / unmute only the background music"),
    (
        "Ctrl+Z / Ctrl+Y",
        "Undo / redo (a held stroke is one step; Cmd+Z / Cmd+Shift+Z too)",
    ),
    ("F1", "Toggle this overlay"),
    ("F2", "Toggle vsync"),
    (
        "F3",
        "Toggle the A/B panel (live settings with their measured cost)",
    ),
    (
        "F4",
        "A/B flip: the setting last changed in the A/B panel back and forth",
    ),
    ("F5 / F9", "Save / load the world"),
    ("F6", "Toggle the performance overlay"),
    ("F12", "Screenshot to screenshots/"),
];

/// The "Controls" pane: a separate window, bottom right by default (the
/// "Editing" window has the top right), with every binding as a two-column
/// grid. Its title bar collapses it.
pub(crate) fn ui(ctx: &egui::Context) {
    const WIDTH: f32 = 420.0;
    let r = ctx.viewport_rect();
    egui::Window::new("Controls")
        .default_pos([r.right() - WIDTH - 12.0, r.bottom() - 460.0])
        .default_width(WIDTH)
        .resizable(false)
        .show(ctx, |ui| {
            egui::Grid::new("controls").striped(true).show(ui, |ui| {
                for (key, action) in CONTROLS {
                    ui.strong(*key);
                    ui.label(*action);
                    ui.end_row();
                }
            });
        });
}
