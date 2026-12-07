//! Openings commands made beside water no body owns yet: a body discovery
//! finds beside one later wakes there, as it would have had it been found
//! before the command (`Bodies::touch`). Its first refresh would otherwise
//! meet the dug hole's room under its level, find a spill there and pour
//! the water over it into the columns: a lake dug into during its first
//! sight came apart into dozens of moving bodies.

use lithium_core::World;

use super::flood::unbkey;
use super::{Bodies, and, cells, dilate, seven};

impl Bodies {
    /// Keep the openings with water in no body beside them (loose, held
    /// back, or in a chunk whose water waits to be taken in); the rest
    /// were found or are gone.
    pub(super) fn prune_commanded(&mut self, world: &World) {
        if self.commanded.is_empty() {
            return;
        }
        let mut kept = std::mem::take(&mut self.commanded);
        kept.retain(|(k, opened)| {
            if self.waits(world, unbkey(*k) >> 3) {
                return true;
            }
            let near: [[u64; 8]; 7] = seven(*k).map(|kk| {
                let l = self.loose.get(&kk).copied().unwrap_or([0; 8]);
                let h = self.held_back.get(&kk).copied().unwrap_or([0; 8]);
                std::array::from_fn(|z| l[z] | h[z])
            });
            and(opened, &dilate(&near)) != [0; 8]
        });
        self.commanded = kept;
    }

    /// Wake body `id`, just found, where a command opened a voxel in or
    /// beside its water: whether it did.
    pub(super) fn wake_found(&mut self, id: u32) -> bool {
        let Some(b) = self.list.get(&id) else {
            return false;
        };
        let mut any = false;
        for (k, opened) in &self.commanded {
            let own = seven(*k).map(|kk| b.owned.get(&kk).copied().unwrap_or([0; 8]));
            let hit = and(opened, &dilate(&own));
            if let Some(z) = (0..8).find(|&z| hit[z] != 0) {
                let v = cells::voxel_of(unbkey(*k), z, hit[z].trailing_zeros());
                self.woken_at.push((id, v));
                any = true;
            }
        }
        any
    }
}
