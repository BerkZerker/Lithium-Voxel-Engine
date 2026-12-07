//! The checks that find still groups and freeze them (see the module
//! docs of `bake`).

use std::collections::{BTreeMap, BTreeSet};

use glam::IVec3;

use super::{Bake, Members};
use crate::water::FILL;
use crate::water::core::WaterCore;
use crate::water::core::column::tile::{TKey, tile_of};
use crate::water::core::fall::arc::Hit;
use crate::water::core::fall::lip_key;

const F: i64 = FILL as i64;

/// A union-find over node indices (the smaller root wins: the result
/// does not depend on the order of unions).
fn find(uf: &mut [usize], mut x: usize) -> usize {
    while uf[x] != x {
        uf[x] = uf[uf[x]];
        x = uf[x];
    }
    x
}

fn union(uf: &mut [usize], a: usize, b: usize) {
    let (ra, rb) = (find(uf, a), find(uf, b));
    if ra != rb {
        let (lo, hi) = (ra.min(rb), ra.max(rb));
        uf[hi] = lo;
    }
}

/// A node of the groups' graph, in key order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Tile(TKey),
    Stream(crate::water::core::fall::LipKey),
    Body(u32),
}

/// One group found at a check: its members, and whether its streams or
/// a busy body (a sea, or one gaining) keep it moving.
#[derive(Debug, Default)]
struct Group {
    members: Members,
    streams: usize,
    busy: bool,
}

impl WaterCore {
    /// Find the groups and freeze the still ones (see the module docs),
    /// from water step `next`.
    pub(super) fn bake_check(&mut self, next: u64, p: &crate::water::core::fluid::FluidParams) {
        // The nodes: wet tiles, streams with water, and candidate bodies.
        let mut nodes: BTreeSet<Node> = BTreeSet::new();
        let mut links: Vec<(Node, Node)> = Vec::new();
        let mut touch: Vec<(Node, u32)> = Vec::new();
        for k in self.columns.wet_tiles() {
            nodes.insert(Node::Tile(k));
        }
        for (key, s) in &self.streams.list {
            if s.ring.is_empty() && s.idle > 0 {
                continue;
            }
            let n = Node::Stream(*key);
            nodes.insert(n);
            let lip = Node::Tile(tile_of(IVec3::new(key.2, key.1, key.0)));
            nodes.insert(lip);
            links.push((n, lip));
            match s.arc.hit {
                Some(Hit::Open(v)) => {
                    let t = Node::Tile(tile_of(v));
                    nodes.insert(t);
                    links.push((n, t));
                }
                Some(Hit::Water(v)) => {
                    if let Some(id) = self.bodies.owner(v) {
                        touch.push((n, id));
                    }
                }
                None => {}
            }
        }
        for b in self.bodies.list.values() {
            if let Some(at) = b.spill_point() {
                let n = Node::Stream(lip_key(at, 4));
                if nodes.contains(&n) {
                    touch.push((n, b.id()));
                }
            }
        }
        for (id, k) in self.columns.body_links() {
            let t = Node::Tile(k);
            if nodes.contains(&t) && !self.columns.is_frozen(k) {
                touch.push((t, id));
            }
        }
        // Bodies: members, or busy (seas, those gaining).
        let mut volume: BTreeMap<u32, i64> = BTreeMap::new();
        let mut outlet: BTreeSet<u32> = BTreeSet::new();
        for &(_, id) in &touch {
            let Some(b) = self.bodies.get(id) else {
                continue;
            };
            if self.bakes.by_body.contains_key(&id) {
                outlet.insert(id);
                continue;
            }
            volume.insert(id, b.volume());
            let gained = self
                .bakes
                .prev_volume
                .get(&id)
                .is_some_and(|v0| b.volume() - v0 > F);
            if b.is_infinite() || gained {
                outlet.insert(id);
            } else {
                nodes.insert(Node::Body(id));
            }
        }
        // Union-find over the sorted nodes.
        let list: Vec<Node> = nodes.iter().copied().collect();
        let at = |n: &Node| list.binary_search(n).ok();
        let mut uf: Vec<usize> = (0..list.len()).collect();
        for (a, b) in &links {
            if let (Some(i), Some(j)) = (at(a), at(b)) {
                union(&mut uf, i, j);
            }
        }
        for (n, id) in &touch {
            if let (Some(i), Some(j)) = (at(n), at(&Node::Body(*id))) {
                union(&mut uf, i, j);
            }
        }
        for (i, n) in list.iter().enumerate() {
            if let Node::Tile(k) = n {
                for nb in [(k.0, k.1 + 1), (k.0 + 1, k.1)] {
                    if let Some(j) = at(&Node::Tile(nb)) {
                        union(&mut uf, i, j);
                    }
                }
            }
        }
        let mut groups: BTreeMap<usize, Group> = BTreeMap::new();
        for (i, n) in list.iter().enumerate() {
            let g = groups.entry(find(&mut uf, i)).or_default();
            match n {
                Node::Tile(k) => g.members.tiles.push(*k),
                Node::Stream(_) => g.streams += 1,
                Node::Body(id) => g.members.bodies.push(*id),
            }
        }
        for (n, id) in &touch {
            if outlet.contains(id)
                && let Some(i) = at(n)
            {
                let r = find(&mut uf, i);
                if let Some(g) = groups.get_mut(&r) {
                    g.busy = true;
                }
            }
        }
        // Each group: still (water.md "Rest and settling") when no stream
        // or busy body keeps it moving, every wet span of its tiles is
        // quiet (the quiet clock, which reads the reach rule's rest
        // marks) and no face about it carries momentum.
        let mut still_groups: Vec<Members> = Vec::new();
        for g in groups.into_values() {
            if g.busy
                || g.streams > 0
                || g.members.tiles.is_empty()
                || !self.columns.tiles_quiet(&g.members.tiles, p)
            {
                continue;
            }
            // Quiet spans can hide a slow circulation. Its wet tile/body
            // faces must also have zero momentum before their solver stops.
            // Check only candidates, not every tick or moving group.
            if self
                .columns
                .has_momentum(&g.members.tiles, &g.members.bodies)
            {
                continue;
            }
            still_groups.push(g.members);
        }
        self.bakes.prev_volume = volume;
        for m in still_groups {
            self.freeze(m, next);
        }
    }

    /// Freeze each tile the last step found at rest ([`Columns::rested`])
    /// alone, as still water: no streams about it, no body link moving
    /// water and no body opening into it that pours (`super::pours`: a
    /// puddle standing under the film over its opening gives nothing, and
    /// one that rises to it thaws the tile), not frozen, not waiting for a
    /// build and no momentum on its stored faces.
    pub(super) fn freeze_rested(&mut self, next: u64, p: &crate::water::core::fluid::FluidParams) {
        let rested = std::mem::take(&mut self.columns.rested);
        if rested.is_empty() {
            return;
        }
        let mut busy: BTreeSet<TKey> = self.columns.moving_body_links().collect();
        for b in self.bodies.list.values() {
            busy.extend(
                b.outlets()
                    .iter()
                    .filter(|o| super::pours(b, o, p))
                    .map(|o| tile_of(o.open)),
            );
        }
        for (key, s) in &self.streams.list {
            busy.insert(tile_of(IVec3::new(key.2, key.1, key.0)));
            if let Some(Hit::Open(v)) = s.arc.hit {
                busy.insert(tile_of(v));
            }
        }
        let ok: Vec<TKey> = rested
            .into_iter()
            .filter(|&k| {
                let one = [k];
                !(busy.contains(&k)
                    || self.columns.is_frozen(k)
                    || self.columns.is_pending(k)
                    || !self.columns.tile_wet(k)
                    || self.columns.has_momentum(&one, &[]))
            })
            .collect();
        for k in ok {
            let m = Members {
                tiles: vec![k],
                ..Members::default()
            };
            self.freeze(m, next);
        }
    }

    /// Freeze still group `m` from water step `next`.
    fn freeze(&mut self, m: Members, next: u64) {
        let volumes = m
            .bodies
            .iter()
            .map(|id| self.bodies.get(*id).map_or(0, |b| b.volume()))
            .collect();
        let id = self.bakes.next;
        self.bakes.next += 1;
        self.bakes.made += 1;
        let tiles: BTreeSet<TKey> = m.tiles.iter().copied().collect();
        self.columns.set_frozen(&tiles, true);
        for k in &m.tiles {
            self.bakes.by_tile.insert(*k, id);
        }
        for b in &m.bodies {
            self.bakes.by_body.insert(*b, id);
        }
        self.bakes.list.insert(
            id,
            Bake {
                volumes,
                members: m,
                since: next,
            },
        );
    }
}
