//! The rule registry (simulation.md §4): every rule of a simulation by
//! stable id and name, indexed per material so a voxel's rules are one
//! lookup, with the version saves record and the rules that hold their
//! chunks.

use std::collections::BTreeMap;
use std::sync::Arc;

use thiserror::Error;

use super::{MaterialSet, Rule, RuleId, RuleMode};

/// Why a rule could not be registered.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum RuleError {
    /// Another rule has this id.
    #[error("rule id {0} is already registered")]
    DuplicateId(u16),
    /// Another rule has this name.
    #[error("rule name {0:?} is already registered")]
    DuplicateName(String),
    /// Rules never run on air.
    #[error("rule {0:?} triggers on air")]
    AirTrigger(String),
    /// A periodic rule needs `every >= 1` and `reach` in 1..=3.
    #[error("rule {0:?}: bad periodic parameters")]
    BadPeriodic(String),
    /// `rules.toml` or a built-in name list names no built-in rule.
    #[error("no built-in rule is called {0:?}")]
    UnknownBuiltin(String),
    /// `rules.toml` is malformed.
    #[error("rules.toml: {0}")]
    File(String),
    /// A material the rule needs is not in the material registry.
    #[error("rule {rule:?} needs material {material:?}, which the content pack lacks")]
    MissingMaterial {
        /// The rule.
        rule: String,
        /// The material name.
        material: String,
    },
}

/// One registered rule and its mode, cached.
#[derive(Clone)]
pub(crate) struct Entry {
    pub(crate) rule: Arc<dyn Rule>,
    pub(crate) mode: RuleMode,
    pub(crate) triggers: MaterialSet,
}

/// Every rule of a simulation, indexed by material so a voxel's rules are
/// one lookup.
#[derive(Clone)]
pub struct RuleRegistry {
    entries: Vec<Entry>,
    by_id: BTreeMap<u16, usize>,
    /// Per material: indices of its random rules.
    pub(crate) random: Vec<Vec<u16>>,
    /// Per material: indices of its on-place rules.
    pub(crate) on_place: Vec<Vec<u16>>,
    /// Per material: indices of its on-neighbour-change rules.
    pub(crate) on_neighbour: Vec<Vec<u16>>,
    /// Indices of periodic rules.
    pub(crate) periodic: Vec<u16>,
    /// Materials with a random rule.
    pub(crate) random_set: MaterialSet,
    /// Materials with an on-place rule.
    pub(crate) place_set: MaterialSet,
    /// Materials with an on-neighbour-change rule.
    pub(crate) neighbour_set: MaterialSet,
    /// Materials with a periodic rule.
    pub(crate) periodic_set: MaterialSet,
    /// The fire's ember and fuel table, for what sets fires outside the
    /// rules (a game's; [`crate::rules::builtins_with`] sets it).
    ignition: Option<Arc<crate::rules::Ignition>>,
}

impl std::fmt::Debug for RuleRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list()
            .entries(
                self.entries
                    .iter()
                    .map(|e| (e.rule.id().0, e.rule.name().to_owned())),
            )
            .finish()
    }
}

impl Default for RuleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl RuleRegistry {
    /// No rules.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            by_id: BTreeMap::new(),
            random: vec![Vec::new(); 256],
            on_place: vec![Vec::new(); 256],
            on_neighbour: vec![Vec::new(); 256],
            periodic: Vec::new(),
            random_set: MaterialSet::EMPTY,
            place_set: MaterialSet::EMPTY,
            neighbour_set: MaterialSet::EMPTY,
            periodic_set: MaterialSet::EMPTY,
            ignition: None,
        }
    }

    /// Set what lightning (and any other fire starter) ignites with: the
    /// built-in fire's ember and fuel table.
    pub fn set_ignition(&mut self, ignition: Arc<crate::rules::Ignition>) {
        self.ignition = Some(ignition);
    }

    /// The fire's ember and fuel table, if the registry was built with
    /// the built-in rules ([`RuleRegistry::set_ignition`]).
    pub fn ignition(&self) -> Option<&crate::rules::Ignition> {
        self.ignition.as_deref()
    }

    /// Add `rule`.
    pub fn register(&mut self, rule: impl Rule + 'static) -> Result<(), RuleError> {
        self.register_arc(Arc::new(rule))
    }

    /// Add a shared rule.
    pub fn register_arc(&mut self, rule: Arc<dyn Rule>) -> Result<(), RuleError> {
        let id = rule.id();
        let name = rule.name().to_owned();
        if self.by_id.contains_key(&id.0) {
            return Err(RuleError::DuplicateId(id.0));
        }
        if self.entries.iter().any(|e| e.rule.name() == name) {
            return Err(RuleError::DuplicateName(name));
        }
        let triggers = rule.triggers();
        if triggers.contains(0) {
            return Err(RuleError::AirTrigger(name));
        }
        let mode = rule.mode();
        if let RuleMode::Periodic { every, reach, .. } = mode
            && (every == 0 || !(1..=3).contains(&reach))
        {
            return Err(RuleError::BadPeriodic(name));
        }
        self.entries.push(Entry {
            rule,
            mode,
            triggers,
        });
        // Keep entries sorted by id so every index list is in id order.
        self.entries.sort_by_key(|e| e.rule.id());
        self.reindex();
        Ok(())
    }

    fn reindex(&mut self) {
        self.by_id.clear();
        for l in self
            .random
            .iter_mut()
            .chain(self.on_place.iter_mut())
            .chain(self.on_neighbour.iter_mut())
        {
            l.clear();
        }
        self.periodic.clear();
        self.random_set = MaterialSet::EMPTY;
        self.place_set = MaterialSet::EMPTY;
        self.neighbour_set = MaterialSet::EMPTY;
        self.periodic_set = MaterialSet::EMPTY;
        for (i, e) in self.entries.iter().enumerate() {
            self.by_id.insert(e.rule.id().0, i);
            let i = i as u16;
            let (lists, set) = match e.mode {
                RuleMode::Random { .. } => (Some(&mut self.random), &mut self.random_set),
                RuleMode::OnPlace => (Some(&mut self.on_place), &mut self.place_set),
                RuleMode::OnNeighbourChange { .. } => {
                    (Some(&mut self.on_neighbour), &mut self.neighbour_set)
                }
                RuleMode::Periodic { .. } => {
                    self.periodic.push(i);
                    (None, &mut self.periodic_set)
                }
                RuleMode::Scheduled => continue,
            };
            *set = set.union(&e.triggers);
            if let Some(lists) = lists {
                for m in e.triggers.iter() {
                    lists[m as usize].push(i);
                }
            }
        }
    }

    /// Number of rules.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True when no rule is registered.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The rule with id `id`.
    pub fn get(&self, id: RuleId) -> Option<&Arc<dyn Rule>> {
        self.by_id.get(&id.0).map(|&i| &self.entries[i].rule)
    }

    /// Index of rule `id` (for the executor).
    pub(crate) fn index_of(&self, id: RuleId) -> Option<usize> {
        self.by_id.get(&id.0).copied()
    }

    /// Entry at index `i`.
    pub(crate) fn entry(&self, i: usize) -> &Entry {
        &self.entries[i]
    }

    /// Every rule as `(id, name)`, by id: what saves write.
    pub fn table(&self) -> Vec<(u16, String)> {
        self.entries
            .iter()
            .map(|e| (e.rule.id().0, e.rule.name().to_owned()))
            .collect()
    }

    /// A version of the registry: a stable hash of every rule's id and
    /// name, written to saves (saves map rules by name; the version tells
    /// whether a save was made with exactly this rule set).
    pub fn version(&self) -> u32 {
        let mut h = lithium_core::hash::StableHasher::new();
        for e in &self.entries {
            h.write_u32(e.rule.id().0 as u32);
            h.write_bytes(e.rule.name().as_bytes());
            e.rule.hash_params(&mut h);
        }
        let x = h.finish();
        (x ^ (x >> 32)) as u32
    }

    /// The id of the rule named `name`.
    pub fn id_of(&self, name: &str) -> Option<RuleId> {
        self.entries
            .iter()
            .find(|e| e.rule.name() == name)
            .map(|e| e.rule.id())
    }

    /// Every rule, by id.
    pub fn rules(&self) -> impl Iterator<Item = &Arc<dyn Rule>> + '_ {
        self.entries.iter().map(|e| &e.rule)
    }

    /// Remove the rule with id `id` (a game without fire); returns
    /// whether one was registered.
    pub fn remove(&mut self, id: RuleId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.rule.id() != id);
        let removed = self.entries.len() != before;
        if removed {
            self.reindex();
        }
        removed
    }
}
