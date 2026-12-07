//! The sway's copy of the level 0 and 1 tables: which cells changed, and
//! the bookkeeping each change queues.

use glam::IVec3;
use lithium_core::Level;
use lithium_core::raycast::distance::WindowSlots;
use lithium_core::sway::SWAY_LEVELS;

use super::SwayMasks;
use crate::gpu_world::REF_EMPTY_FAR;

/// A table entry as the sway sees it: every entry without content (`EMPTY`,
/// `UNLOADED`, an empty chunk's distance) is one, so a window step that
/// only changed distances changes nothing here (each such cell queued its
/// neighbourhood, 30, 000-130, 000 cells a step).
fn content(e: u32) -> u32 {
    if e >= REF_EMPTY_FAR {
        lithium_core::ChunkRef::EMPTY.0
    } else {
        e
    }
}

impl SwayMasks {
    /// Level `li`'s GPU table was written as `gpu` (slot order) for
    /// `level`'s window, whose slot maps are `slots`.
    pub(in crate::gpu_world) fn table(
        &mut self,
        li: usize,
        level: &Level,
        slots: &WindowSlots,
        gpu: &[u32],
    ) {
        if li >= SWAY_LEVELS {
            return;
        }
        let old = std::mem::take(&mut self.tables[li]);
        let mut win = std::mem::take(&mut self.table_scratch);
        win.clear();
        slots.for_each(|_, slot| win.push(content(gpu[slot])));
        let (o, d) = (level.origin, level.dims.as_ivec3());
        // The window `old` covers (none: empty dims).
        let (po, pd) = match self.origins[li] {
            Some((po, pd)) if old.len() == (pd.x * pd.y * pd.z) as usize => (po, pd.as_ivec3()),
            _ => (o, IVec3::ZERO),
        };
        let moved = (po, pd) != (o, d);
        let inside = |c: IVec3, o: IVec3, d: IVec3| c.cmpge(o).all() && c.cmplt(o + d).all();
        // The absolute x range both windows cover.
        let (lo, hi) = (o.x.max(po.x), (o.x + d.x).min(po.x + pd.x));
        if moved {
            // A chunk the window left keeps no receiving bricks, and no
            // place at this level (its slot may come back as a chunk of
            // a level the sway does not see). The chunks the window kept
            // keep theirs.
            let (kl, kh) = ((lo - po.x).clamp(0, pd.x), (hi - po.x).clamp(0, pd.x));
            for z in 0..pd.z {
                for y in 0..pd.y {
                    let a = po + IVec3::new(0, y, z);
                    let row = ((z * pd.y + y) * pd.x) as usize;
                    let kept = (o.y..o.y + d.y).contains(&a.y) && (o.z..o.z + d.z).contains(&a.z);
                    let (kl, kh) = if kept && kl < kh {
                        (kl, kh)
                    } else {
                        (pd.x, pd.x)
                    };
                    for x in (0..kl).chain(kh..pd.x) {
                        let e = old[row + x as usize];
                        if e & 0x8000_0000 == 0 {
                            self.recv_todo.push(e);
                            self.unplace(li as u8, a + IVec3::new(x, 0, 0), e as usize);
                        }
                    }
                }
            }
            // The chunks short of receiving bricks may get the freed ones.
            self.recv_todo.extend(self.recv.short_chunks());
            // A border cell whose neighbour left the window lost it (an
            // empty one counts as no neighbour already).
            let held = |n: IVec3| {
                let r = n - po;
                old[((r.z * pd.y + r.y) * pd.x + r.x) as usize] != lithium_core::ChunkRef::EMPTY.0
            };
            // Of a step, only the faces the window moved away from: beyond
            // one it moved towards, no cell was in the old window.
            let (s, same) = (o - po, pd == d);
            let trailing = |v: i32, n: i32, s: i32| (s > 0 && v == 0) || (s < 0 && v == n - 1);
            for z in 0..d.z {
                let edge = if same {
                    trailing(z, d.z, s.z)
                } else {
                    z == 0 || z == d.z - 1
                };
                let ends = if same && s.x == 0 {
                    0..0
                } else if same {
                    let x = if s.x > 0 { 0 } else { d.x - 1 };
                    x..x + 1
                } else {
                    0..d.x
                };
                for y in 0..d.y {
                    let step = if edge || same {
                        1
                    } else {
                        (d.x - 1).max(1) as usize
                    };
                    let xs = if edge { 0..d.x } else { ends.clone() };
                    for x in xs.step_by(step) {
                        let c = o + IVec3::new(x, y, z);
                        let lost = (-1..=1).any(|dz| {
                            (-1..=1).any(|dx| {
                                let n = c + IVec3::new(dx, 0, dz);
                                !inside(n, o, d) && inside(n, po, pd) && held(n)
                            })
                        });
                        if lost {
                            self.todo.push((li as u8, c));
                        }
                    }
                }
            }
        }
        // The cells either window alone covers changed; of the cells both
        // cover, those whose entry differs (a whole row is compared at once).
        let (nl, nh) = ((lo - o.x).clamp(0, d.x), (hi - o.x).clamp(0, d.x));
        for z in 0..d.z {
            for y in 0..d.y {
                let a = o + IVec3::new(0, y, z);
                let row = ((z * d.y + y) * d.x) as usize;
                let r = a - po;
                let kept = nl < nh && r.y >= 0 && r.z >= 0 && r.y < pd.y && r.z < pd.z;
                let (nl, nh) = if kept { (nl, nh) } else { (0, 0) };
                let orow = ((r.z * pd.y + r.y) * pd.x + (o.x + nl - po.x)) as usize;
                for x in 0..nl {
                    self.cell_changed(
                        li as u8,
                        a + IVec3::new(x, 0, 0),
                        None,
                        win[row + x as usize],
                    );
                }
                let (cur, was) = (
                    &win[row + nl as usize..row + nh as usize],
                    if kept {
                        &old[orow..orow + (nh - nl) as usize]
                    } else {
                        &[][..]
                    },
                );
                if cur != was {
                    for (k, (&e, &w)) in cur.iter().zip(was).enumerate() {
                        if e != w {
                            let c = a + IVec3::new(nl + k as i32, 0, 0);
                            self.cell_changed(li as u8, c, Some(w), e);
                        }
                    }
                }
                for x in nh..d.x {
                    self.cell_changed(
                        li as u8,
                        a + IVec3::new(x, 0, 0),
                        None,
                        win[row + x as usize],
                    );
                }
            }
        }
        self.table_scratch = old;
        self.tables[li] = win;
        self.origins[li] = Some((level.origin, level.dims));
    }

    /// Level `li`'s GPU table changed only at the window cells `changed`
    /// (window index, new entry) since the last [`SwayMasks::table`] or
    /// call of this, the window unmoved: the same bookkeeping for those
    /// cells alone. Returns false (and does nothing) if the window it
    /// knows is not `level`'s; the caller then passes the whole table.
    pub(in crate::gpu_world) fn cells(
        &mut self,
        li: usize,
        level: &Level,
        changed: &[(u32, u32)],
    ) -> bool {
        if li >= SWAY_LEVELS {
            return true;
        }
        if self.origins[li] != Some((level.origin, level.dims))
            || self.tables[li].len() != level.table.len()
        {
            return false;
        }
        let d = level.dims.as_ivec3();
        for &(i, e) in changed {
            let e = content(e);
            let was = std::mem::replace(&mut self.tables[li][i as usize], e);
            if was == e {
                continue;
            }
            let i = i as i32;
            let r = IVec3::new(i % d.x, (i / d.x) % d.y, i / (d.x * d.y));
            self.cell_changed(li as u8, level.origin + r, Some(was), e);
        }
        true
    }

    /// The tables of the swaying levels as last given, window order
    /// (tests).
    #[cfg(test)]
    pub(in crate::gpu_world) fn window_tables(&self) -> &[Vec<u32>; SWAY_LEVELS] {
        &self.tables
    }

    /// Level `li`'s table entry at absolute chunk `c` became `e` (from
    /// `was`, if the cell was in the window). A cell outside the window
    /// counts as empty, so an empty cell coming in changes nothing.
    fn cell_changed(&mut self, li: u8, c: IVec3, was: Option<u32>, e: u32) {
        if was.is_none() && e == lithium_core::ChunkRef::EMPTY.0 {
            return;
        }
        if let Some(was) = was.filter(|w| w & 0x8000_0000 == 0) {
            // The chunk that was here keeps no receiving bricks unless
            // placed elsewhere, and no place here.
            self.recv_todo.push(was);
            self.unplace(li, c, was as usize);
        }
        if e & 0x8000_0000 == 0 {
            let ci = e as usize;
            self.grow_chunks(ci);
            let pos = Some((li, c));
            if std::mem::replace(&mut self.chunk_pos[ci], pos) != pos {
                self.q_pos.push(ci as u32);
                self.q_placed.push(ci as u32);
            }
            self.uploaded_chunks.push(ci as u32);
            self.recv_todo.push(ci as u32);
        }
        // The sway bricks the cell held and holds (all, if its chunk may
        // already hold another cell's content).
        let sway = match was {
            Some(w) if w & 0x8000_0000 == 0 => [u64::MAX; 8],
            _ => {
                let (old, new) = (self.entry_class(was).any(), self.entry_class(Some(e)).any());
                std::array::from_fn(|z| old[z] | new[z])
            }
        };
        self.borders.push((li, c, sway));
        self.push_around(li, c);
    }

    /// Chunk slot `ci` left level `li`'s cell `c`: it has no place there
    /// any more (unless a later cell of this pass placed it elsewhere,
    /// which this leaves alone). Without this a slot reused for a chunk of
    /// a level the sway does not see kept its old place, and its bricks
    /// were swayed as the old chunk's: coarse bricks overwritten after a
    /// fast flight (trees vanished).
    fn unplace(&mut self, li: u8, c: IVec3, ci: usize) {
        if self.chunk_pos.get(ci).copied().flatten() == Some((li, c)) {
            self.chunk_pos[ci] = None;
            self.q_pos.push(ci as u32);
            self.q_placed.push(ci as u32);
        }
    }

    pub(super) fn push_around(&mut self, li: u8, c: IVec3) {
        for dz in -1..=1 {
            for dx in -1..=1 {
                self.todo.push((li, c + IVec3::new(dx, 0, dz)));
            }
        }
    }
}
