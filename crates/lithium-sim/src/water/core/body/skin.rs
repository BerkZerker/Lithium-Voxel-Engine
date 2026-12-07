//! Surface water a rule turned solid: a cold lake skinning over with ice
//! loses a few hundred voxels of its free surface a tick, scattered over
//! its whole surface, and each refresh re-found the lake (20 ms a tick for
//! the default pack's 870,000-voxel lake at a 128 m reach) and split off the
//! water the ice cut loose, which merged back at the next refresh. A voxel
//! whose loss cannot change the body's water or shape beyond itself leaves
//! the body in place instead: its fill goes with it, its region voxel and
//! its outlets go, and the level follows from the volume without a refresh.
//!
//! The loss is local when the voxel is in the body's region with open air above
//! it (the free surface) or a solid (the ice over it, the freeze-over thickening
//! under its sheet), not one of its seeds, no held water at it or beside it (held
//! groups' anchors are the pool's), the body's water beside it still joined round
//! it inside the 9 x 9 x 9 block about it (so no part is cut off; a voxel with
//! none beside it is water the ice already cut loose), the air above it in the
//! region only beside more of the region, and no other body indexed in its brick
//! or the bricks beside it (none can meet it). Water under the ice stays the
//! lake's pool. The voxels of one write are judged in order, each after the ones
//! before it left. Anything else books as before: the body is refreshed.

use glam::IVec3;

use super::cells::{F, remove};
use super::flood::Reader;
use super::{Bodies, Body};

/// The four sides in x and z.
const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
/// The six faces.
const SIX: [IVec3; 6] = [
    IVec3::X,
    IVec3::NEG_X,
    IVec3::Y,
    IVec3::NEG_Y,
    IVec3::Z,
    IVec3::NEG_Z,
];

/// How far from the voxel (in x, y and z) [`joined_around`] looks.
const AROUND: i32 = 4;

/// Whether body `b`'s water voxels `near` (beside `v`) are joined through
/// its water inside the block of [`AROUND`] voxels about `v`, without
/// `v`: then any path through `v` goes round it.
fn joined_around(b: &Body, v: IVec3, near: &[IVec3]) -> bool {
    let inside = |u: IVec3| u != v && (u - v).abs().max_element() <= AROUND && b.owns(u);
    let key = |u: IVec3| (u.y, u.z, u.x);
    let mut seen = std::collections::BTreeSet::from([key(near[0])]);
    let mut queue = vec![near[0]];
    let mut left = near.len() - 1;
    let mut i = 0;
    while i < queue.len() && left > 0 {
        let u = queue[i];
        i += 1;
        for d in SIX {
            let w = u + d;
            if inside(w) && seen.insert(key(w)) {
                if near.contains(&w) {
                    left -= 1;
                }
                queue.push(w);
            }
        }
    }
    left == 0
}

impl Bodies {
    /// Whether body `id`'s water voxel `v`, solid now by a rule's write,
    /// may leave it without a refresh (see the module docs). `rd` reads
    /// the world after the writes.
    pub(super) fn skin_local(&self, rd: &mut Reader<'_>, id: u32, v: IVec3) -> bool {
        let Some(b) = self.list.get(&id) else {
            return false;
        };
        if b.infinite
            || b.join
            || b.restored
            || b.bed
            || b.shape.counts.is_empty()
            || b.seeds.contains(&v)
            || !b.owns(v)
            || !b.shape.contains(v)
            || rd.is_wet(v + IVec3::Y)
        {
            return false;
        }
        // No held group touches it (their anchors are the pool's).
        let held = |u: IVec3| b.shape.held.iter().any(|h| super::flood::has(&h.cells, u));
        if std::iter::once(IVec3::ZERO).chain(SIX).any(|d| held(v + d)) {
            return false;
        }
        // Its body neighbours stay joined around it inside the 9 x 9 x 9
        // block about it (so the body's water stays connected; a voxel
        // with none is water the ice already cut off). The water beside
        // and under it stays pool: under ice it is the lake's (the layer
        // flood that finds the pool would call it held where the ice
        // closes over a whole patch; skin booking keeps it in the lake).
        let near: Vec<IVec3> = SIX.iter().map(|d| v + *d).filter(|u| b.owns(*u)).collect();
        if !near.is_empty() && !joined_around(b, v, &near) {
            return false;
        }
        let up = v + IVec3::Y;
        if b.shape.contains(up) && !SIDES.iter().any(|d| b.shape.contains(up + *d)) {
            return false;
        }
        let others = |g: IVec3| self.ids_in(g).any(|o| o != id);
        !(others(v >> 3) || SIX.iter().any(|d| others((v + *d) >> 3)))
    }

    /// Take water voxel `v` out of body `id` after [`Bodies::skin_local`]
    /// held: its fill, its region voxel and the outlets it fed go, and its
    /// level follows at the settle. The body is marked patched (a save
    /// refreshes it in full, as a load does).
    pub(super) fn skin_take(&mut self, id: u32, v: IVec3) {
        let Some(b) = self.list.get_mut(&id) else {
            return;
        };
        remove(&mut b.owned, v);
        b.found_in = 0;
        b.written -= 1;
        b.volume -= F;
        drop_region_voxel(b, v);
        b.outlets_revision = b.outlets_revision.wrapping_add(1);
        b.outlets.retain(|o| o.cell != v);
        b.outlet_count = b.outlets.len() as u32;
        b.patched = true;
        self.levelled.insert(id);
    }
}

/// Clear voxel `v` from body `b`'s region and its layer count.
fn drop_region_voxel(b: &mut Body, v: IVec3) {
    let s = &mut b.shape;
    let i = v.y - s.y_lo;
    if i < 0 || i as usize >= s.region.len() {
        return;
    }
    let rows = &mut s.region[i as usize];
    let c = (v.z >> 3, v.x >> 3);
    let Ok(j) = rows.binary_search_by_key(&c, |r| r.0) else {
        return;
    };
    let bit = 1u64 << ((v.x & 7) + 8 * (v.z & 7));
    if rows[j].1 & bit == 0 {
        return;
    }
    rows[j].1 &= !bit;
    if rows[j].1 == 0 {
        rows.remove(j);
    }
    s.counts[i as usize] -= 1;
}
