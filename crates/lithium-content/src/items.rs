//! Items: what the hotbar and the inventory hold (`items.toml`;
//! `docs/systems/gui.md`). An item is a name, a display label, an
//! inventory category, an optional icon text and what it does
//! ([`ItemUse`]): a brush material, a break tool preset, flatten, the
//! objects tool, a torch, ignite, a gust or the building tool. The pack also names the
//! default hotbar.
//!
//! Items are presentation and input, not world state: they name
//! materials, tools and gusts by their stable names (resolved when used)
//! and never reach a save. A game replaces `items.toml`, or builds an
//! [`ItemRegistry`] in code with [`ItemRegistry::push`].

use lithium_core::MaterialRegistry;
use lithium_core::command::GustRegistry;
use lithium_core::destruct::ToolRegistry;
use thiserror::Error;

/// Slots on the hotbar.
pub const HOTBAR_SLOTS: usize = 9;

/// What an item does when used (left click digs with the brush or breaks
/// with a break tool; right click is the item's own action).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemUse {
    /// The brush with this material: left removes, right places.
    Brush {
        /// Material name.
        material: String,
    },
    /// The break tool with this preset of `tools.toml`: left breaks.
    Break {
        /// Tool preset name.
        tool: String,
    },
    /// The brush in flatten mode: left levels the ground to the hit
    /// face, right lays a slab of the last brush material.
    Flatten,
    /// The objects tool: right click picks up an object, or cuts the brush
    /// region at the crosshair into one, and carries it; carrying, left
    /// throws it and right drops it (`tools.toml` `[carry]`).
    Objects,
    /// Place a torch (`tools.toml` `[torch]`) at the crosshair.
    Torch,
    /// Set fire at the crosshair (a ball of embers).
    Ignite,
    /// This gust of `tools.toml` at the crosshair.
    Gust {
        /// Gust preset name.
        gust: String,
    },
    /// The building tool (`patterns.toml`): right drag lays the pattern,
    /// left click removes a piece. Held, it replaces the brush on both
    /// buttons.
    Build,
}

/// One item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Unique name (the stable id the hotbar file stores).
    pub name: String,
    /// Display name.
    pub label: String,
    /// The inventory tab it is listed under.
    pub category: String,
    /// Short text drawn on the slot instead of a material swatch or the
    /// label's first letters (`None`: the default).
    pub icon: Option<String>,
    /// What it does.
    pub use_: ItemUse,
}

/// The kinds `items.toml` names (`kind = "..."`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Material,
    Break,
    Flatten,
    Objects,
    Torch,
    Ignite,
    Gust,
    Build,
}

/// One `[[item]]` row as written.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemRow {
    name: String,
    #[serde(default)]
    label: Option<String>,
    category: String,
    kind: Kind,
    /// `material`: the material (default: the item's name).
    #[serde(default)]
    material: Option<String>,
    /// `break`: the tool preset (default: the item's name).
    #[serde(default)]
    tool: Option<String>,
    /// `gust`: the gust preset (default: the item's name).
    #[serde(default)]
    gust: Option<String>,
    #[serde(default)]
    icon: Option<String>,
}

/// The file as written.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemsFile {
    #[serde(default)]
    hotbar: Vec<String>,
    #[serde(default)]
    item: Vec<ItemRow>,
}

/// Why `items.toml` was refused.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ItemFileError {
    /// Not valid TOML for the schema.
    #[error("{0}")]
    Parse(String),
    /// Two items share a name.
    #[error("item {0:?} is listed twice")]
    Duplicate(String),
    /// More hotbar entries than slots.
    #[error("the hotbar lists {0} items, it has {HOTBAR_SLOTS} slots")]
    HotbarTooLong(usize),
    /// A hotbar entry names no item.
    #[error("the hotbar names {0:?}, which is not an item")]
    UnknownHotbarItem(String),
    /// An item names a material the pack lacks.
    #[error("item {item:?}: no material {name:?}")]
    UnknownMaterial {
        /// The item.
        item: String,
        /// The missing material.
        name: String,
    },
    /// An item names a tool preset the pack lacks.
    #[error("item {item:?}: no tool {name:?} in tools.toml")]
    UnknownTool {
        /// The item.
        item: String,
        /// The missing preset.
        name: String,
    },
    /// An item names a gust the pack lacks.
    #[error("item {item:?}: no gust {name:?} in tools.toml")]
    UnknownGust {
        /// The item.
        item: String,
        /// The missing gust.
        name: String,
    },
}

/// The pack's items in inventory order and the default hotbar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemRegistry {
    items: Vec<Item>,
    /// Item names of the default hotbar, [`HOTBAR_SLOTS`] long; `None`
    /// is an empty slot.
    hotbar: Vec<Option<String>>,
}

impl ItemRegistry {
    /// Parse `items.toml` (references are checked by
    /// [`ItemRegistry::check`]).
    pub fn from_toml(text: &str) -> Result<Self, ItemFileError> {
        let file: ItemsFile =
            toml::from_str(text).map_err(|e| ItemFileError::Parse(e.to_string()))?;
        let mut r = Self::default();
        for row in file.item {
            if r.get(&row.name).is_some() {
                return Err(ItemFileError::Duplicate(row.name));
            }
            r.items.push(row.into_item());
        }
        if file.hotbar.len() > HOTBAR_SLOTS {
            return Err(ItemFileError::HotbarTooLong(file.hotbar.len()));
        }
        let mut hotbar = Vec::with_capacity(HOTBAR_SLOTS);
        for name in file.hotbar {
            if name.is_empty() {
                hotbar.push(None);
            } else if r.get(&name).is_none() {
                return Err(ItemFileError::UnknownHotbarItem(name));
            } else {
                hotbar.push(Some(name));
            }
        }
        hotbar.resize(HOTBAR_SLOTS, None);
        r.hotbar = hotbar;
        Ok(r)
    }

    /// Refuse items naming a material, tool or gust the pack lacks.
    pub fn check(
        &self,
        materials: &MaterialRegistry,
        tools: &ToolRegistry,
        gusts: &GustRegistry,
    ) -> Result<(), ItemFileError> {
        self.items
            .iter()
            .try_for_each(|i| i.check(materials, tools, gusts))
    }

    /// Every item, in inventory order.
    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The item called `name`.
    pub fn get(&self, name: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.name == name)
    }

    /// Index of the item called `name` in [`ItemRegistry::items`].
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.items.iter().position(|i| i.name == name)
    }

    /// Add `item` at the end, or replace the item of the same name in
    /// place (a game overrides a pack item).
    pub fn push(&mut self, item: Item) {
        match self.items.iter_mut().find(|i| i.name == item.name) {
            Some(i) => *i = item,
            None => self.items.push(item),
        }
    }

    /// The default hotbar: [`HOTBAR_SLOTS`] item names, `None` empty.
    pub fn hotbar(&self) -> &[Option<String>] {
        &self.hotbar
    }

    /// Set the default hotbar (names that are not items become empty
    /// slots; at most [`HOTBAR_SLOTS`]).
    pub fn set_hotbar(&mut self, names: &[&str]) {
        self.hotbar = (0..HOTBAR_SLOTS)
            .map(|i| {
                names
                    .get(i)
                    .filter(|n| self.get(n).is_some())
                    .map(|n| (*n).to_owned())
            })
            .collect();
    }

    /// The categories, in the order their first item appears.
    pub fn categories(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for i in &self.items {
            if !out.contains(&i.category.as_str()) {
                out.push(&i.category);
            }
        }
        out
    }
}

impl ItemRow {
    fn into_item(self) -> Item {
        let name = self.name;
        let or_name = |v: Option<String>| v.unwrap_or_else(|| name.clone());
        let use_ = match self.kind {
            Kind::Material => ItemUse::Brush {
                material: or_name(self.material),
            },
            Kind::Break => ItemUse::Break {
                tool: or_name(self.tool),
            },
            Kind::Flatten => ItemUse::Flatten,
            Kind::Objects => ItemUse::Objects,
            Kind::Torch => ItemUse::Torch,
            Kind::Ignite => ItemUse::Ignite,
            Kind::Gust => ItemUse::Gust {
                gust: or_name(self.gust),
            },
            Kind::Build => ItemUse::Build,
        };
        Item {
            label: self.label.unwrap_or_else(|| name.replace('_', " ")),
            category: self.category,
            icon: self.icon,
            use_,
            name,
        }
    }
}

impl Item {
    fn check(
        &self,
        materials: &MaterialRegistry,
        tools: &ToolRegistry,
        gusts: &GustRegistry,
    ) -> Result<(), ItemFileError> {
        let item = || self.name.clone();
        match &self.use_ {
            ItemUse::Brush { material } if materials.id_of(material).is_none() => {
                Err(ItemFileError::UnknownMaterial {
                    item: item(),
                    name: material.clone(),
                })
            }
            ItemUse::Break { tool } if tools.get(tool).is_none() => {
                Err(ItemFileError::UnknownTool {
                    item: item(),
                    name: tool.clone(),
                })
            }
            ItemUse::Gust { gust } if gusts.get(gust).is_none() => {
                Err(ItemFileError::UnknownGust {
                    item: item(),
                    name: gust.clone(),
                })
            }
            _ => Ok(()),
        }
    }
}
