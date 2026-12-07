//! [`ChangedChunks`]: which level 0 chunks real brick writes changed
//! since the last take (networking.md §11, networking-math §9). A server
//! hashes only those at a checkpoint, and a client compares only those
//! and the ones the server reported (hash what changed).

use std::collections::BTreeSet;

use glam::IVec3;

/// The level 0 chunks changed since the last [`ChangedChunks::take_into`],
/// in key order. Disabled by default: [`ChangedChunks::note`] then does
/// nothing.
#[derive(Debug, Clone, Default)]
pub struct ChangedChunks {
    enabled: bool,
    set: BTreeSet<(i32, i32, i32)>,
}

impl ChangedChunks {
    /// Start noting changes (networking turns it on).
    pub fn enable(&mut self) {
        self.enabled = true;
    }

    /// Stop noting changes and forget the ones noted.
    pub fn disable(&mut self) {
        self.enabled = false;
        self.set.clear();
    }

    /// Whether changes are noted.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turn noting on or off keeping what was noted; returns the previous
    /// state (a client's predicted edits are not changes of the world).
    pub fn set_noting(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.enabled, on)
    }

    /// Note a change of level 0 chunk `coord` (the store funnel).
    #[inline]
    pub(crate) fn note(&mut self, coord: IVec3) {
        if self.enabled {
            self.set.insert((coord.z, coord.y, coord.x));
        }
    }

    /// Whether nothing changed since the last take.
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Append the changed chunks to `out` in (z, y, x) order and forget
    /// them.
    pub fn take_into(&mut self, out: &mut Vec<IVec3>) {
        out.extend(self.set.iter().map(|&(z, y, x)| IVec3::new(x, y, z)));
        self.set.clear();
    }
}

#[cfg(test)]
mod tests {
    use glam::{DVec3, IVec3, UVec3};

    use crate::config::{LevelConfig, WorldConfig};
    use crate::packed::PackedChunk;
    use crate::testutil::mat::{DIRT, STONE};
    use crate::{CommandKind, Edit, FixedEdit};

    #[test]
    fn real_writes_are_noted_only_while_enabled() {
        let mut w = crate::testutil::world(WorldConfig::from_levels(vec![LevelConfig {
            dims: UVec3::splat(4),
            max_trace_distance: f32::INFINITY,
        }]));
        let coords: Vec<IVec3> = w.levels[0].window_coords().collect();
        for c in coords {
            w.insert_packed(0, c, &PackedChunk::uniform(STONE)).unwrap();
        }
        let edit = |m| {
            CommandKind::Edit(
                FixedEdit::from_edit(&Edit::Sphere {
                    center: DVec3::new(0.0, 0.0, 0.0),
                    radius: 0.5,
                    material: m,
                })
                .replacing(),
            )
        };
        w.issue(edit(DIRT)).unwrap();
        assert!(w.changed_chunks.is_empty(), "off by default");
        w.changed_chunks.enable();
        // A write that changes nothing is not a change.
        w.issue(edit(DIRT)).unwrap();
        assert!(w.changed_chunks.is_empty());
        w.issue(edit(STONE)).unwrap();
        let mut out = Vec::new();
        w.changed_chunks.take_into(&mut out);
        // The ball at the origin touches the eight chunks around it.
        assert_eq!(out.len(), 8);
        assert!(
            out.windows(2)
                .all(|p| (p[0].z, p[0].y, p[0].x) < (p[1].z, p[1].y, p[1].x))
        );
        assert!(w.changed_chunks.is_empty());
        w.changed_chunks.disable();
        w.issue(edit(DIRT)).unwrap();
        assert!(w.changed_chunks.is_empty());
    }
}
