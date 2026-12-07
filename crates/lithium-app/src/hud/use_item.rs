//! Using the held item: right click (the left button always digs with the
//! brush or breaks with a break tool, `EditTool::press`, except while the
//! objects item carries something: then it throws, `crate::carry`). Every
//! use that changes the world goes through the command path: brush strokes,
//! torches and embers are undoable edits, gusts are commands, and the
//! objects item cuts and carries through commands.

use lithium_content::{Item, ItemUse};

use crate::brush::EditMode;
use crate::editing::EditTool;
use crate::scene::Scene;
use crate::torch::TorchTool;

/// Right click with `item` (`None`: an empty slot). Returns the brush
/// stroke to start, if the item places with the brush; every other use
/// happens here at once. The objects item takes both buttons before this
/// (`crate::carry::press`, `App::button`).
pub(crate) fn right_click(
    item: Option<&Item>,
    scene: &mut Scene,
    edit: &mut EditTool,
    torch: &TorchTool,
) -> Option<EditMode> {
    let Some(item) = item else {
        edit.status = "empty slot: E opens the inventory".into();
        return None;
    };
    match &item.use_ {
        ItemUse::Brush { .. } | ItemUse::Flatten => return Some(EditMode::Place),
        ItemUse::Break { .. } => {
            edit.status = format!("{}: left click breaks", item.label);
        }
        ItemUse::Torch => crate::torch::place(scene, edit, torch),
        ItemUse::Ignite => crate::sim::ignite(scene, edit),
        ItemUse::Gust { gust } => crate::wind::blast(scene, edit, gust),
        // The building tool takes both buttons while held
        // (`App::mouse_button`), the objects item too (`crate::carry`).
        ItemUse::Build | ItemUse::Objects => {}
    }
    None
}
