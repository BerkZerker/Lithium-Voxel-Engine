//! The built-in layouts (generation.md §16): ruined, abandoned
//! structures after a cataclysm, one file each. Every one writes palette
//! roles, never materials, and reads its sizes from the set's `params`
//! with the defaults below.

use std::sync::Arc;

use super::Layouts;

mod bridge;
mod cathedral;
mod farmstead;
mod waystone;

/// The built-in layouts by name.
pub fn builtin() -> Layouts {
    let mut l = Layouts::new();
    l.insert("waystone_ring".into(), Arc::new(waystone::WaystoneRing));
    l.insert("farmstead".into(), Arc::new(farmstead::Farmstead));
    l.insert("broken_bridge".into(), Arc::new(bridge::BrokenBridge));
    l.insert(
        "shattered_cathedral".into(),
        Arc::new(cathedral::ShatteredCathedral),
    );
    l
}
