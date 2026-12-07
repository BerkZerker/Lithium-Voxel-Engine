//! The in-game GUI (`docs/systems/gui.md`): the hotbar (1-9, the wheel),
//! the top HUD line, the performance overlay (F6) and the inventory (E),
//! painted with egui over the presented frame and never into an offscreen
//! frame. The F1 debug overlay (`overlay.rs`) and the A/B panel (F3, `ab/`)
//! stay beside it; the inventory opens both.
//!
//! What the player holds is an item of the content pack's `items.toml`
//! (`lithium_content::ItemRegistry`): selecting a slot sets the edit tool
//! up for it ([`apply_selection`]); left click digs with the brush (or
//! breaks with a break tool), right click is the item's own use
//! (`use_item.rs`). The hotbar is kept per pack in `hud.toml` beside the
//! settings file (`store.rs`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use lithium_content::{HOTBAR_SLOTS, Item, ItemRegistry, ItemUse};
use lithium_core::MaterialRegistry;

use crate::editing::EditTool;

mod hotbar;
mod inventory;
mod mem;
mod perf;
pub(crate) mod radial;
mod store;
mod top;
pub(crate) mod use_item;

pub(crate) use mem::MemoryReading;
pub(crate) use top::TopInputs;

/// The GUI's command line flags (flattened into `RenderArgs`).
#[derive(Debug, Clone, Default, clap::Args)]
pub struct GuiArgs {
    /// Start with the hotbar and the top line hidden.
    #[arg(long)]
    pub no_hud: bool,
    /// The performance overlay at start: on (default) or off (toggle
    /// with F6); `--perf-overlay` alone is on.
    #[arg(long, num_args = 0..=1, default_missing_value = "on", value_parser = crate::wind::parse_on_off)]
    pub perf_overlay: Option<bool>,
    /// Start with the inventory open (toggle with E).
    #[arg(long)]
    pub inventory: bool,
    /// Screenshots (F12, `--screenshot-at`) include the GUI drawn over
    /// the frame (without it they are the frame alone).
    #[arg(long)]
    pub screenshot_gui: bool,
}

/// How long a status message stays under the top line.
const TOAST: Duration = Duration::from_millis(3500);
/// How long the selected item's name stays above the hotbar.
const ITEM_NAME: Duration = Duration::from_millis(2000);
/// How long the toast and the item name take to fade out.
const FADE: Duration = Duration::from_millis(500);

/// The hotbar: nine slots of item indices into the pack's
/// [`ItemRegistry::items`], and the selected one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Hotbar {
    /// Each slot's item (an index into the registry's items).
    pub slots: [Option<usize>; HOTBAR_SLOTS],
    /// The selected slot.
    pub selected: usize,
    /// When the selection last changed (the name above the hotbar).
    pub changed: Option<Instant>,
    /// Wheel steps not yet turned into a slot change (touchpads).
    wheel: f32,
}

impl Hotbar {
    /// Slots holding `names` (item names; unknown names and "" empty).
    pub(crate) fn from_names<S: AsRef<str>>(items: &ItemRegistry, names: &[S]) -> Self {
        let mut slots = [None; HOTBAR_SLOTS];
        for (slot, name) in slots.iter_mut().zip(names) {
            *slot = items.index_of(name.as_ref());
        }
        Self {
            slots,
            selected: 0,
            changed: None,
            wheel: 0.0,
        }
    }

    /// The slots as item names ("" empty), for `hud.toml`.
    pub(crate) fn names(&self, items: &ItemRegistry) -> Vec<String> {
        self.slots
            .iter()
            .map(|s| {
                s.and_then(|i| items.items().get(i))
                    .map_or_else(String::new, |i| i.name.clone())
            })
            .collect()
    }

    /// Select slot `i`; true when the selection changed.
    pub(crate) fn select(&mut self, i: usize, now: Instant) -> bool {
        let i = i.min(HOTBAR_SLOTS - 1);
        self.changed = Some(now);
        std::mem::replace(&mut self.selected, i) != i
    }

    /// The wheel turned by `steps` notches (positive: away from the
    /// player, the previous slot); true when the selection changed.
    pub(crate) fn scroll(&mut self, steps: f32, now: Instant) -> bool {
        self.wheel += steps;
        let whole = self.wheel.trunc();
        if whole == 0.0 {
            return false;
        }
        self.wheel -= whole;
        let n = HOTBAR_SLOTS as i64;
        let next = (self.selected as i64 - whole as i64).rem_euclid(n) as usize;
        self.select(next, now)
    }

    /// The selected slot's item.
    pub(crate) fn item<'a>(&self, items: &'a ItemRegistry) -> Option<&'a Item> {
        self.slots[self.selected].and_then(|i| items.items().get(i))
    }

    /// Put item `item` into slot `slot` (`None` clears it).
    pub(crate) fn set(&mut self, slot: usize, item: Option<usize>) {
        if let Some(s) = self.slots.get_mut(slot) {
            *s = item;
        }
    }
}

/// Set the edit tool up for `item` (the selected slot's): a material
/// becomes the brush material (flatten off), a break preset turns the
/// break tool on with its force, flatten turns the brush's flatten on,
/// the build item turns the building tool on; every other item uses the
/// plain brush for digging. A held stroke or building drag ends.
pub(crate) fn apply_selection(
    edit: &mut EditTool,
    item: Option<&Item>,
    materials: &MaterialRegistry,
) {
    edit.release();
    let build = item.is_some_and(|i| i.use_ == ItemUse::Build);
    if edit.build.active != build {
        edit.build.cancel();
        edit.build.active = build;
    }
    let b = &mut edit.brush;
    b.breaking.active = false;
    b.flatten = false;
    let Some(item) = item else {
        return;
    };
    match &item.use_ {
        ItemUse::Brush { material } => {
            if let Some(m) = materials.id_of(material) {
                b.material = m;
            }
        }
        ItemUse::Break { tool } => {
            if let Some(i) = edit.tools.iter().position(|p| &p.name == tool) {
                let b = &mut edit.brush.breaking;
                if b.preset != i {
                    b.preset = i;
                    b.force = edit.tools.at(i).map_or(b.force, |p| p.force);
                }
                b.active = true;
            }
        }
        ItemUse::Flatten => b.flatten = true,
        _ => {}
    }
}

/// The HUD's colours (the pack's `ui.toml`, `crate::menu::theme`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct HudColors {
    /// The top line's and hotbar's strips.
    pub panel: egui::Color32,
    /// Text on them.
    pub text: egui::Color32,
    /// The selected slot's outline.
    pub selected: egui::Color32,
}

impl Default for HudColors {
    /// The colours the HUD was drawn with before `ui.toml`.
    fn default() -> Self {
        Self {
            panel: top::PANEL,
            text: top::TEXT,
            selected: egui::Color32::WHITE,
        }
    }
}

/// The GUI's state in the reference client.
pub(crate) struct Hud {
    /// The pack's menu and HUD theme (`ui.toml`).
    pub theme: std::sync::Arc<crate::menu::theme::Theme>,
    /// The hotbar and the top line are drawn (`--no-hud` hides them).
    pub shown: bool,
    /// The performance overlay is drawn (F6).
    pub perf: bool,
    /// The overlay's RAM and GPU memory readings.
    pub memory: MemoryReading,
    /// The inventory is open (E).
    pub inventory: bool,
    /// The mouse was grabbed when the inventory opened (grab it again
    /// when it closes).
    pub regrab: bool,
    /// The hotbar.
    pub hotbar: Hotbar,
    /// The inventory's tab: an index into the pack's categories.
    pub tab: usize,
    /// The inventory's search text.
    pub search: String,
    /// `hud.toml`, `None` when this session keeps no files.
    store: Option<PathBuf>,
    /// The content pack's name (the hotbar is kept per pack).
    pack: String,
    /// The status message under the top line and when it appeared.
    toast: String,
    toast_at: Option<Instant>,
    /// The biome under the camera and where it was looked up.
    biome: Option<(glam::DVec3, String)>,
    /// Text buffer for the lines drawn each frame.
    scratch: String,
}

/// What the GUI asked the app to do this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct HudActions {
    /// The selected slot or its item changed: set the edit tool up.
    pub reselect: bool,
    /// The hotbar's contents changed: write `hud.toml`.
    pub save: bool,
    /// Close the inventory.
    pub close: bool,
    /// Toggle the A/B panel (F3).
    pub ab: bool,
    /// Toggle the F1 debug overlay.
    pub debug: bool,
}

impl Hud {
    /// The GUI for a session with `items` from pack `pack`: the hotbar
    /// from `hud.toml` beside `settings` (when there is one and it names
    /// a hotbar for the pack), else the pack's default.
    pub(crate) fn new(
        items: &ItemRegistry,
        pack: &str,
        settings: Option<&std::path::Path>,
        shown: bool,
    ) -> Self {
        let store = store::path_beside(settings);
        let saved = store
            .as_deref()
            .map(store::HudFile::load)
            .and_then(|mut f| f.hotbar.remove(pack));
        let hotbar = match saved {
            Some(names) => Hotbar::from_names(items, &names),
            None => {
                let names: Vec<&str> = items
                    .hotbar()
                    .iter()
                    .map(|s| s.as_deref().unwrap_or(""))
                    .collect();
                Hotbar::from_names(items, &names)
            }
        };
        Self {
            theme: Default::default(),
            shown,
            perf: true,
            memory: MemoryReading::default(),
            inventory: false,
            regrab: false,
            hotbar,
            tab: 0,
            search: String::new(),
            store,
            pack: pack.to_owned(),
            toast: String::new(),
            toast_at: None,
            biome: None,
            scratch: String::with_capacity(128),
        }
    }

    /// Write the hotbar to `hud.toml` (other packs' hotbars kept).
    pub(crate) fn save(&self, items: &ItemRegistry) -> String {
        let Some(path) = &self.store else {
            return "hotbar not kept: this session has no settings file".into();
        };
        let mut file = store::HudFile::load(path);
        file.hotbar
            .insert(self.pack.clone(), self.hotbar.names(items));
        match file.save(path) {
            Ok(()) => {
                log::info!("hud: saved the hotbar to {}", path.display());
                String::new()
            }
            Err(e) => {
                log::error!("hud: {e:#}");
                format!("hotbar not saved: {e:#}")
            }
        }
    }

    /// Show `status` under the top line when it changed (the app's one
    /// status string: edits, keys, the A/B panel).
    pub(crate) fn note_status(&mut self, status: &str, now: Instant) {
        if status != self.toast {
            self.toast.clear();
            self.toast.push_str(status);
            self.toast_at = (!status.is_empty()).then_some(now);
        }
    }
}

/// Opacity of something shown at `since` for `hold`, then fading over
/// [`FADE`]: 1 while held, 0 after.
fn fade(since: Option<Instant>, hold: Duration, now: Instant) -> f32 {
    let Some(t) = since else {
        return 0.0;
    };
    let age = now.saturating_duration_since(t);
    if age <= hold {
        1.0
    } else {
        1.0 - ((age - hold).as_secs_f32() / FADE.as_secs_f32()).min(1.0)
    }
}

/// Everything the GUI draws from, borrowed for one frame.
pub(crate) struct HudInputs<'a> {
    /// The pack's items.
    pub items: &'a ItemRegistry,
    /// The world's materials (swatches).
    pub materials: &'a MaterialRegistry,
    /// The edit tool (brush radius and shape, break force; the inventory
    /// changes them).
    pub edit: &'a mut EditTool,
    /// The top line's inputs.
    pub top: TopInputs<'a>,
    /// The performance overlay's inputs.
    pub perf: perf::PerfInputs<'a>,
    /// This frame's time.
    pub now: Instant,
}

pub(crate) use perf::{LightStore, PerfInputs, WaterCount};

/// Draw the GUI; returns what the app should do.
pub(crate) fn ui(ctx: &egui::Context, hud: &mut Hud, inputs: &mut HudInputs<'_>) -> HudActions {
    let mut actions = HudActions::default();
    // The open inventory takes the top line's place, so the two never
    // overlap however short the window.
    if hud.shown && !hud.inventory {
        top::ui(
            ctx,
            hud,
            &inputs.top,
            &inputs.edit.build.hud_line,
            inputs.now,
        );
        hotbar::paint(ctx, hud, inputs);
    }
    if hud.perf {
        perf::ui(ctx, &mut hud.scratch, &inputs.perf);
    }
    if hud.inventory {
        inventory::ui(ctx, hud, inputs, &mut actions);
    }
    actions
}

#[cfg(test)]
pub(crate) mod tests;
