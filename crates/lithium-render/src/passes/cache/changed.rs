//! The CPU side of the changed-brick set: the bricks whose content
//! changed since the last frame (and their neighbours, while there is
//! room), uploaded for the light pages' resolve (`light_build.wgsl`) to
//! free and reopen the pages in them.

use glam::IVec3;

/// Slots of the changed-brick set (a power of two); it holds at most
/// half that many bricks.
pub const DIRTY_SET_SIZE: usize = 1 << 14;

/// PCG hash (Jarzynski and Olano 2020), the WGSL `pcg_hash`.
pub(crate) fn pcg_hash(v: u32) -> u32 {
    let state = v.wrapping_mul(747796405).wrapping_add(2891336453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277803737);
    (word >> 22) ^ word
}

/// Slot where the changed-brick set starts probing for `(level, brick)`
/// (WGSL twin: `brick_changed` in `cache.wgsl`).
fn dirty_slot(level: u8, brick: IVec3) -> usize {
    let c = brick.as_uvec3();
    let h = pcg_hash(c.x ^ pcg_hash(c.y ^ pcg_hash(c.z ^ pcg_hash(level as u32))));
    h as usize & (DIRTY_SET_SIZE - 1)
}

/// Open addressing over `[x, y, z, level]` with level -1 marking an empty
/// slot (WGSL twin: `cache_dirty`), uploaded whole when anything changed.
#[derive(Debug)]
pub(super) struct DirtySet {
    pub(super) slots: Vec<[i32; 4]>,
    pub(super) count: u32,
}

impl DirtySet {
    pub(super) fn new() -> Self {
        Self {
            slots: vec![[0, 0, 0, -1]; DIRTY_SET_SIZE],
            count: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.slots.fill([0, 0, 0, -1]);
        self.count = 0;
    }

    /// Insert; false when the set is at its load limit (half full).
    pub(super) fn insert(&mut self, level: u8, brick: IVec3) -> bool {
        let key = [brick.x, brick.y, brick.z, level as i32];
        let mut i = dirty_slot(level, brick);
        loop {
            let s = &mut self.slots[i];
            if *s == key {
                return true;
            }
            if s[3] < 0 {
                if self.count as usize >= DIRTY_SET_SIZE / 2 {
                    return false;
                }
                *s = key;
                self.count += 1;
                return true;
            }
            i = (i + 1) & (DIRTY_SET_SIZE - 1);
        }
    }

    /// Fill the set with `changed` and their 26 neighbours (whose light
    /// changed too) while there is room. False when the changed bricks
    /// themselves do not fit: the caller drops every page instead.
    pub(super) fn fill(&mut self, changed: &[(u8, IVec3)]) -> bool {
        self.clear();
        if !changed.iter().all(|&(level, b)| self.insert(level, b)) {
            return false;
        }
        for &(level, b) in changed {
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if !self.insert(level, b + IVec3::new(dx, dy, dz)) {
                            return true;
                        }
                    }
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcg_matches_the_shader_constants() {
        // Values of the WGSL pcg_hash (common.wgsl), same arithmetic.
        assert_eq!(pcg_hash(0), 129708002);
        assert_ne!(pcg_hash(1), pcg_hash(2));
    }

    #[test]
    fn dirty_set_dedups_and_stops_at_half_load() {
        let mut s = DirtySet::new();
        assert!(s.insert(0, IVec3::new(-1, 2, 3)));
        assert!(s.insert(0, IVec3::new(-1, 2, 3)));
        assert!(s.insert(1, IVec3::new(-1, 2, 3)));
        assert_eq!(s.count, 2);
        let mut n = 0;
        while s.insert(2, IVec3::new(n, 0, 0)) {
            n += 1;
        }
        assert_eq!(s.count as usize, DIRTY_SET_SIZE / 2);
        s.clear();
        assert_eq!(s.count, 0);
        assert!(s.slots.iter().all(|k| k[3] == -1));
    }

    #[test]
    fn fill_adds_neighbours_while_there_is_room() {
        let mut s = DirtySet::new();
        assert!(s.fill(&[(0, IVec3::ZERO), (0, IVec3::X)]));
        // Two 3x3x3 blocks overlapping in 18 bricks.
        assert_eq!(s.count, 27 + 27 - 18);
        let many: Vec<_> = (0..DIRTY_SET_SIZE as i32)
            .map(|i| (0, IVec3::new(i, 0, 0)))
            .collect();
        assert!(!s.fill(&many), "more changed bricks than the set holds");
    }
}
