//! Detached foliage by its support (generated foliage falls when
//! unsupported or dies away if disconnected from wood): what a
//! check detaches splits into 26-connected parts. A part that touches
//! anything that holds it (ground, rock, attached foliage, anything
//! built, what the check cannot see) dies: it stays a falling job, its
//! voxels go over [`super::FALL_TICKS`] and a share shows as leaves. A
//! part that touches nothing falls as one debris object, which bursts
//! into leaves where it strikes something (`CommandKind::Shed`).

use std::collections::HashMap;
use std::hash::BuildHasherDefault;

use glam::IVec3;

use super::search::BrickHasher;
use crate::consts::brick_index_v;
use crate::object::MAX_OBJECT_VOXELS;
use crate::world::World;

/// Fewest voxels a part needs to fall as an object; a smaller one dies
/// with the held parts (a crumb of leaves is not worth a
/// rigid body).
pub const MIN_FALLING_LEAVES: usize = 16;

/// The 26 neighbour offsets, z, y, x from -1 to 1.
fn neighbours() -> [IVec3; 26] {
    let mut out = [IVec3::ZERO; 26];
    let mut n = 0;
    for z in -1..=1 {
        for y in -1..=1 {
            for x in -1..=1 {
                if (x, y, z) != (0, 0, 0) {
                    out[n] = IVec3::new(x, y, z);
                    n += 1;
                }
            }
        }
    }
    out
}

impl World {
    /// Make the parts of `voxels` (detached foliage, ascending `(z, y,
    /// x)`) that touch nothing holding them into falling debris objects
    /// (removed from the world, the storage bricks written appended to
    /// `written`) and return the voxels that die, ascending. A part the
    /// world has no room for, or longer than an object may be, dies.
    pub(crate) fn drop_unsupported(
        &mut self,
        voxels: Vec<IVec3>,
        written: &mut Vec<IVec3>,
    ) -> Vec<IVec3> {
        if voxels.len() < MIN_FALLING_LEAVES {
            return voxels;
        }
        let dirs = neighbours();
        let index: HashMap<IVec3, usize, BuildHasherDefault<BrickHasher>> =
            voxels.iter().enumerate().map(|(i, &v)| (v, i)).collect();
        let mut part = vec![usize::MAX; voxels.len()];
        let mut parts: Vec<(Vec<IVec3>, bool)> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        for start in 0..voxels.len() {
            if part[start] != usize::MAX {
                continue;
            }
            let p = parts.len();
            part[start] = p;
            stack.push(start);
            let (mut members, mut held) = (Vec::new(), false);
            while let Some(i) = stack.pop() {
                let v = voxels[i];
                members.push(v);
                for d in dirs {
                    let n = v + d;
                    match index.get(&n) {
                        Some(&j) if part[j] == usize::MAX => {
                            part[j] = p;
                            stack.push(j);
                        }
                        Some(_) => {}
                        None => held |= self.holds_leaves(n),
                    }
                }
            }
            members.sort_unstable_by_key(|v| (v.z, v.y, v.x));
            parts.push((members, held));
        }
        let mut dying = Vec::new();
        for (members, held) in parts {
            let (lo, hi) = members
                .iter()
                .fold((IVec3::MAX, IVec3::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            let fits = (hi - lo).cmplt(IVec3::splat(MAX_OBJECT_VOXELS)).all();
            if held
                || members.len() < MIN_FALLING_LEAVES
                || !fits
                || !self.fall_part(&members, written)
            {
                dying.extend(members);
            }
        }
        dying.sort_unstable_by_key(|v| (v.z, v.y, v.x));
        dying
    }

    /// Whether voxel `n` next to detached foliage holds it: any solid that
    /// is not a liquid, and what the walk cannot see.
    fn holds_leaves(&self, n: IVec3) -> bool {
        if !self.level0_resident(n >> 6i32) {
            return true;
        }
        let m = self.get_voxel(0, n);
        m != 0 && !self.materials.flows(m)
    }

    /// Cut `members` out of the world into a new debris object at rest
    /// (an applied serial, as the burn-out settle's). False, and nothing
    /// changed, when the world has no room for it.
    fn fall_part(&mut self, members: &[IVec3], written: &mut Vec<IVec3>) -> bool {
        let voxels: Vec<(IVec3, u8)> = members.iter().map(|&v| (v, self.get_voxel(0, v))).collect();
        let bytes = self.structure_of(&voxels);
        let serial = self.objects.allocate_applied_serial();
        match self.object_from_structured_voxels(&voxels, &bytes, serial) {
            Ok(Some(_)) => {}
            Ok(None) => return false,
            Err(e) => {
                log::debug!("foliage: a falling part of {} not made: {e}", voxels.len());
                return false;
            }
        }
        let mut by_brick = members.to_vec();
        by_brick.sort_unstable_by_key(|v| {
            let b = *v >> 3i32;
            (b.z, b.y, b.x, v.z, v.y, v.x)
        });
        for group in by_brick.chunk_by(|a, b| *a >> 3i32 == *b >> 3i32) {
            let gb = group[0] >> 3i32;
            let chunk = gb >> 3i32;
            let bi = brick_index_v((gb & 7).as_uvec3());
            let mut b = self.expand_brick(self.brick_ref(0, chunk, bi));
            for &v in group {
                b.set_index(brick_index_v((v & 7).as_uvec3()), crate::materials::AIR);
            }
            match self.edit_brick(0, chunk, bi, |dst| *dst = b) {
                Ok(true) => written.push(gb),
                Ok(false) => {}
                Err(e) => log::warn!("foliage: writing brick {gb}: {e}"),
            }
        }
        self.drop_taken_structure(&voxels, &bytes);
        true
    }
}
