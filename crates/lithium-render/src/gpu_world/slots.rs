//! The mirror's brick slots (ARCHITECTURE §6.3): one fixed size, set by the
//! world's brick pool. The buffers indexed by brick slot are allocated once
//! for the whole pool, the sway's receiving bricks after it and the rest
//! copies; nothing grows, shrinks or is copied while the world runs.

use lithium_core::{Brick, World};

use super::GpuWorld;
use crate::memory::{MemoryBudget, MemoryWarning};

/// The brick slots the mirror's buffers hold: the pool's, the sway's
/// receiving bricks past them, and the rest copies of foliage bricks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Slots {
    /// Pool slots (the CPU pool's indices below it).
    pub(super) bricks: u32,
    /// Receiving bricks of the sway, slots `bricks..`.
    pub(super) receivers: u32,
    /// Rest copies of the sway (half the pool's slots).
    pub(super) rest: u32,
}

impl Slots {
    /// The pool's slots plus the receiving bricks.
    pub(super) fn total(&self) -> u32 {
        self.bricks + self.receivers
    }

    /// The slots of a mirror of a pool of `bricks`: a quarter as many
    /// receiving bricks, as many as `max_slots` (one binding) leaves, and
    /// half as many rest copies. The closed stands need receiving bricks
    /// (generator 29): 250,000 to 380,000 in the maple and jungle stands,
    /// 470,000 at the densest jungle spawn found (`--spawn=1280,1024`),
    /// 120,000 at the near camera; an eighth of a 2.4M pool ran out. Rest
    /// copies: levels 0 and 1 of the default world hold about 300,000
    /// foliage bricks of 800,000 in a forest.
    pub(super) fn for_pool(bricks: u32, max_slots: u32) -> Self {
        Self {
            bricks,
            receivers: (bricks / 4).max(64).min(max_slots.saturating_sub(bricks)),
            rest: (bricks / 2).max(64),
        }
    }
}

/// Brick slots one storage binding of `max_binding` bytes holds.
pub(super) fn binding_slots(max_binding: u64) -> u32 {
    (max_binding / size_of::<Brick>() as u64).min(u32::MAX as u64 / 2) as u32
}

/// What the mirror tells the player about its memory: a
/// [`MemoryWarning`] while one holds, logged once when it starts.
#[derive(Debug, Default)]
pub(super) struct MemoryWatch {
    pub(super) budget: MemoryBudget,
    pub(super) warning: Option<MemoryWarning>,
    /// The receiving bricks ran short, warned once until they suffice
    /// again.
    recv_warned: bool,
}

impl MemoryWatch {
    /// Check the CPU pool's bricks (`cpu_bytes`) and the mirror's buffers
    /// (`gpu_bytes`) against the safe shares of RAM and VRAM
    /// ([`MemoryBudget::over`]), and the pool's `used` bricks against its
    /// streaming `limit` under a `ceiling` (within a hundredth of it; it
    /// clears below a twentieth, so a pool held at the limit does not
    /// flicker). Cheap: every frame.
    fn check(&mut self, cpu_bytes: u64, gpu_bytes: u64, used: u32, limit: u32, ceiling: u32) {
        let at_ceiling = match self.warning {
            Some(MemoryWarning::PoolCeiling { .. }) => used as u64 * 20 >= limit as u64 * 19,
            _ => used as u64 * 100 >= limit as u64 * 99,
        };
        let warning = self
            .budget
            .over(cpu_bytes, gpu_bytes)
            .or(at_ceiling.then_some(MemoryWarning::PoolCeiling { bricks: ceiling }));
        let kind = |w: &Option<MemoryWarning>| w.as_ref().map(std::mem::discriminant);
        if let Some(w) = warning
            && kind(&warning) != kind(&self.warning)
        {
            log::warn!("world memory: {w}");
        }
        self.warning = warning;
    }
}

impl GpuWorld {
    /// Pool slots the brick buffer holds (the sway's receiving bricks
    /// follow): the CPU pool's capacity.
    pub fn brick_capacity(&self) -> u32 {
        self.slots.bricks
    }

    /// Receiving bricks the brick buffer holds after the pool's slots.
    pub fn receiver_capacity(&self) -> u32 {
        self.slots.receivers
    }

    /// Brick slots the sway pass checks: the pool's and the receiving
    /// bricks handed out so far.
    pub fn sway_slots(&self) -> u32 {
        self.slots.bricks + self.upload.sway.recv_high()
    }

    /// Threads of the sway's check: the pool slots ever handed out as of
    /// the last [`GpuWorld::update_levels`] (`WorldUniform::brick_high`)
    /// and the receiving bricks handed out so far.
    pub fn sway_checked(&self) -> u32 {
        self.uniform.brick_high + self.upload.sway.recv_high()
    }

    /// Receiving bricks of the sway in use: GPU-only slots of the empty
    /// bricks a swayed voxel can move into.
    pub fn sway_receivers(&self) -> u32 {
        self.upload.sway.recv_in_use()
    }

    /// Empty bricks a swayed voxel can move into that got no receiving
    /// brick: 0 unless the receivers ran out.
    pub fn sway_receivers_short(&self) -> u32 {
        self.upload.sway.recv_short()
    }

    /// Total bytes of the world buffers.
    pub fn buffer_bytes(&self) -> u64 {
        self.bricks.size()
            + self.chunks.size()
            + self.level_tables.size()
            + self.materials.size()
            + self.attr_index.size()
            + self.attr_pages.size()
            + self.objects.size()
            + self.chunk_boxes.size()
            + self.sway.bytes()
    }

    /// The RAM and VRAM the world's memory is checked against
    /// ([`GpuWorld::memory_warning`]).
    pub fn set_memory_budget(&mut self, budget: MemoryBudget, world: &World) {
        self.memory.budget = budget;
        self.check_memory(world);
    }

    /// While the world's memory is past the safe share of RAM or VRAM
    /// ([`MemoryBudget`]) or its brick pool is at its limit: what to tell
    /// the player.
    pub fn memory_warning(&self) -> Option<MemoryWarning> {
        self.memory.warning
    }

    pub(super) fn check_memory(&mut self, world: &World) {
        let short = self.upload.sway.recv_short();
        if short > 0 && !std::mem::replace(&mut self.memory.recv_warned, true) {
            log::warn!(
                "sway: the {} receiving bricks are in use; foliage swaying into {short} further empty bricks is cut at their faces",
                self.slots.receivers
            );
        }
        self.memory.recv_warned &= short > 0;
        let cpu = world.bricks.len() as u64 * size_of::<Brick>() as u64;
        self.memory.check(
            cpu,
            self.buffer_bytes(),
            world.bricks.used(),
            world.config.streaming_brick_limit(),
            world.bricks.capacity(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_gets_a_quarter_of_receiving_bricks_and_half_of_rest_copies() {
        let s = Slots::for_pool(1 << 20, 4_000_000);
        assert_eq!((s.receivers, s.rest), (1 << 18, 1 << 19));
        assert_eq!(s.total(), (1 << 20) + (1 << 18));
        // The binding caps the receiving bricks, never the pool.
        let tight = Slots::for_pool(1 << 20, (1 << 20) + 1000);
        assert_eq!((tight.bricks, tight.receivers), (1 << 20, 1000));
        // The presets' largest pool and its receiving bricks fit within a
        // single 2,047 MB storage buffer binding.
        let one = binding_slots(2047 << 20);
        assert_eq!(one, 3_726_449);
        let ultra = Slots::for_pool(2_600_000, one);
        assert_eq!(ultra.receivers, 650_000);
        assert!(ultra.total() <= one);
    }
}
