//! [`FluidParams`] in a content pack: the `[water.fluid]` table of
//! `rules.toml`, the running liquid's column settings by
//! [`FluidParams::set`]'s names. Every key is optional (a missing one keeps
//! its default), an unknown key or a value out of range is an error, as
//! everywhere in a pack. The table rides on [`crate::water::WaterConfig`]
//! (serde `with` functions here), so it is a world setting like the rest of
//! `[water]`.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{FluidParams, FluidValue};

/// The defaults with a pack table's settings over them.
pub(crate) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<FluidParams, D::Error> {
    let table = BTreeMap::<String, FluidValue>::deserialize(d)?;
    let mut p = FluidParams::default();
    for (name, value) in table {
        p.set_value(&name, value)
            .map_err(|e| serde::de::Error::custom(format!("[water.fluid] {e}")))?;
    }
    Ok(p)
}

/// The settings that differ from the defaults, by name (a pack table
/// that reads back the same).
pub(crate) fn serialize<S: Serializer>(p: &FluidParams, s: S) -> Result<S::Ok, S::Error> {
    let d = FluidParams::default();
    FluidParams::NAMES
        .iter()
        .filter_map(|&n| p.get(n).filter(|v| d.get(n) != Some(*v)).map(|v| (n, v)))
        .collect::<BTreeMap<_, _>>()
        .serialize(s)
}

/// Whether `p` holds the defaults in every setting a table names (a
/// config then writes no table).
pub(crate) fn is_default(p: &FluidParams) -> bool {
    let d = FluidParams::default();
    FluidParams::NAMES.iter().all(|&n| p.get(n) == d.get(n))
}
