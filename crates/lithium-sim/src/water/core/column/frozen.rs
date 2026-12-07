//! The columns' side of baked steady flows (`core/bake.rs`): tiles frozen
//! out of the solver keep their water and fluxes (the queries still see
//! them) and thaw where they were; a save keeps them with every other tile
//! (`save.rs`).

use std::collections::BTreeSet;

use super::Columns;
use super::geom::area;
use super::tile::TKey;
use crate::water::core::fluid::FluidParams;

impl Columns {
    /// Every tile holding water that is not frozen, in key order.
    pub(crate) fn wet_tiles(&self) -> impl Iterator<Item = TKey> + '_ {
        self.tiles
            .iter()
            .filter(|(_, t)| !t.frozen && t.cells.iter().flatten().any(|s| s.volume > 0))
            .map(|(k, _)| *k)
    }

    /// Whether tile `k` exists and is frozen.
    pub(crate) fn is_frozen(&self, k: TKey) -> bool {
        self.tiles.get(&k).is_some_and(|t| t.frozen)
    }

    /// Whether every wet span of tiles `keys` has been still for the
    /// quiet time (the group bake's test, water.md "Rest and settling").
    pub(crate) fn tiles_quiet(&self, keys: &[TKey], p: &FluidParams) -> bool {
        let need = p.quiet_steps();
        keys.iter().all(|k| {
            self.tiles.get(k).is_some_and(|t| {
                t.cells
                    .iter()
                    .flatten()
                    .all(|s| s.volume <= 0 || s.quiet >= need)
            })
        })
    }

    /// Whether a candidate's tiles or member bodies retain any face
    /// momentum. Equal cell volumes alone do not prove a still flow:
    /// circulation can balance every cell while its momentum decays.
    pub(crate) fn has_momentum(&self, tiles: &[TKey], bodies: &[u32]) -> bool {
        let moving = |t: &super::tile::Tile, l: &super::tile::SLink| {
            l.flux != 0
                || match l.carry.signum() {
                    1 => t.cells[l.a.0 as usize][l.a.1 as usize].volume > 0,
                    -1 => self
                        .tiles
                        .get(&l.b.0)
                        .is_none_or(|other| other.cells[l.b.1 as usize][l.b.2 as usize].volume > 0),
                    _ => false,
                }
        };
        // A fractional carry whose donor span (`a` for a positive carry, `b` for
        // a negative one) is empty has no water to circulate (the neck at offset
        // 3 kept a carry out of a dry span into a wet one, and never froze).
        // Body-supported dry spans can retain a nonzero pressure head and
        // sub-fill carry indefinitely. Freezing keeps that carry intact for a
        // later thaw; it cannot move water now.
        tiles.iter().any(|k| {
            self.tiles
                .get(k)
                .is_some_and(|t| t.links.iter().any(|l| moving(t, l)))
                || [(k.0, k.1 - 1), (k.0 - 1, k.1)].iter().any(|owner| {
                    self.tiles
                        .get(owner)
                        .is_some_and(|t| t.links.iter().any(|l| l.b.0 == *k && moving(t, l)))
                })
        }) || bodies.iter().any(|&id| {
            let lo = (id, ((i32::MIN, i32::MIN), 0, 0), 0);
            let hi = (id, ((i32::MAX, i32::MAX), u8::MAX, u8::MAX), u8::MAX);
            self.blinks
                .range(lo..=hi)
                .any(|(_, l)| l.flux != 0 || l.carry != 0)
        })
    }

    /// The body links (body id, tile), in key order.
    pub(crate) fn body_links(&self) -> impl Iterator<Item = (u32, TKey)> + '_ {
        self.blinks.keys().map(|k| (k.0, k.1.0))
    }

    /// The tiles of the body links carrying water (flux or carry).
    pub(crate) fn moving_body_links(&self) -> impl Iterator<Item = TKey> + '_ {
        self.blinks
            .iter()
            .filter(|(_, l)| l.flux != 0 || l.carry != 0)
            .map(|(k, _)| k.1.0)
    }

    /// Freeze or thaw tiles `keys` (the solver's form is built again).
    pub(crate) fn set_frozen(&mut self, keys: &BTreeSet<TKey>, frozen: bool) {
        for k in keys {
            if let Some(t) = self.tiles.get_mut(k) {
                t.frozen = frozen;
            }
        }
        self.stale = true;
    }

    /// Whether a tile touches frozen columns: external inflow there
    /// resets its quiet clock so a changed head wakes the boundary.
    pub(super) fn beside_frozen(&self, k: TKey) -> bool {
        [
            (k.0, k.1 - 1),
            (k.0, k.1 + 1),
            (k.0 - 1, k.1),
            (k.0 + 1, k.1),
        ]
        .iter()
        .any(|n| self.is_frozen(*n))
    }

    /// Whether tile `k` holds water.
    pub(crate) fn tile_wet(&self, k: TKey) -> bool {
        self.tiles
            .get(&k)
            .is_some_and(|t| t.cells.iter().flatten().any(|s| s.volume > 0))
    }

    /// Whether tile `k` waits to be built again (its spans may change).
    pub(crate) fn is_pending(&self, k: TKey) -> bool {
        self.pending.contains(&k)
    }

    /// Frozen tiles reached by non-quiet water across an open boundary
    /// face. Merely sitting beside a quiet sheet does not wake a bake:
    /// local depth rest permits different static heads. A tile `still`
    /// picks (a bake of resting water only) is left to
    /// [`Columns::reached`].
    pub(crate) fn frozen_beside_wet(
        &self,
        p: &FluidParams,
        still: &dyn Fn(TKey) -> bool,
    ) -> Vec<TKey> {
        let mut out = Vec::new();
        let quiet = p.quiet_steps();
        // The previous completed step can already have advanced a newly
        // reset clock by a whole tick, even when snap_quiet_ms is 1.
        let tick = (self.clock_steps * p.steps_per_second as u64)
            .div_ceil(lithium_core::clock::STEPS_PER_SECOND as u64)
            .min(u32::MAX as u64) as u32;
        let quiet = quiet.max(tick);
        for k in self.wet_tiles() {
            for n in [
                (k.0, k.1 - 1),
                (k.0, k.1 + 1),
                (k.0 - 1, k.1),
                (k.0 + 1, k.1),
            ] {
                if !self.is_frozen(n) {
                    continue;
                }
                // Tile links belong to the lower x/z side, including
                // links whose owner is frozen and absent from Flat.
                let (owner, other) = if n < k { (n, k) } else { (k, n) };
                if still(n) {
                    continue;
                }
                let from_frozen = owner == n;
                let owner = &self.tiles[&owner];
                let Some(other) = self.tiles.get(&other) else {
                    continue;
                };
                let incoming = owner
                    .links
                    .iter()
                    .filter(|l| l.b.0 == if from_frozen { k } else { n })
                    .any(|l| {
                        let a = &owner.cells[l.a.0 as usize][l.a.1 as usize];
                        let b = &other.cells[l.b.1 as usize][l.b.2 as usize];
                        let (active, frozen) = if from_frozen { (b, a) } else { (a, b) };
                        active.volume > 0
                            && active.quiet <= quiet
                            && area(l.y_lo, &l.faces, active.level.max(frozen.level)).0 > 0
                    });
                if incoming {
                    out.push(n);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::water::FILL;
    use crate::water::core::body::Woken;
    use crate::water::core::body::flood::{Cells, insert};
    use crate::water::core::column::tests::{T, v};

    /// Every span of tile `k` still for the quiet time (the clock the
    /// group bake reads), as after steps at rest.
    fn still_for_the_quiet_time(c: &mut Columns, k: TKey) {
        let t = c.tiles.get_mut(&k).expect("the tile");
        for s in t.cells.iter_mut().flatten() {
            s.quiet = u32::MAX;
        }
    }

    /// A four-cell circulation has zero net transfer per cell, hence quiet
    /// spans, while its face momentum (even below a whole fill unit) still
    /// needs to be simulated.
    #[test]
    fn zero_source_bakes_wait_for_circulation_momentum_to_stop() {
        use crate::water::core::tests::{T as CoreTest, stone, water};
        use lithium_core::materials::AIR;

        for (flux, carry) in [(64, 0), (0, 17)] {
            let mut t = CoreTest::new(
                &[
                    (v(-4, 0, -4), v(12, 4, 12), stone()),
                    (v(0, 0, 0), v(8, 4, 8), AIR),
                ],
                1,
            );
            t.tick();
            let p = &mut t.core.fluids_mut().of_mut(water()).expect("water").params;
            p.bake_ms = 1000;
            let steps = p.steps_per_second;
            let mut cells = Cells::new();
            for z in 0..8 {
                for x in 0..8 {
                    insert(&mut cells, v(x, 0, z));
                }
            }
            let fill = 64 * FILL as i64;
            assert_eq!(
                t.core.columns.take_in(
                    &t.w,
                    water(),
                    &t.core.bodies,
                    &Woken {
                        cells,
                        top: Some((0, FILL as i64)),
                        fill
                    },
                    &mut t.core.ledger,
                ),
                0
            );
            t.core.ledger_mut().commands -= fill;
            still_for_the_quiet_time(&mut t.core.columns, (0, 0));
            let mass = t.total();
            let tile = t
                .core
                .columns
                .tiles
                .get_mut(&(0, 0))
                .expect("the four cells");
            let mut faces = 0;
            let mut net = [0i64; 64];
            for l in &mut tile.links {
                if l.b.0 != (0, 0) {
                    continue;
                }
                let sign = match (l.a.0, l.b.1) {
                    (0, 1) | (1, 9) => 1,
                    (8, 9) | (0, 8) => -1,
                    _ => continue,
                };
                l.flux = sign * flux;
                l.carry = sign * carry;
                net[l.a.0 as usize] -= sign * (flux * (1 << 16) + carry);
                net[l.b.1 as usize] += sign * (flux * (1 << 16) + carry);
                faces += 1;
            }
            assert_eq!(faces, 4);
            assert!(
                net.iter().all(|&n| n == 0),
                "every cell has balanced inflow/outflow"
            );
            t.core.bake_upkeep(&[], steps, 0);
            t.core.bake_upkeep(&[], steps, 30);
            assert!(
                t.core.baked().is_empty(),
                "equal volumes baked nonzero momentum"
            );
            assert_eq!(t.total(), mass);
            for l in &mut t
                .core
                .columns
                .tiles
                .get_mut(&(0, 0))
                .expect("the tile")
                .links
            {
                l.flux = 0;
                l.carry = 0;
            }
            t.core.bake_upkeep(&[], steps, 60);
            t.core.bake_upkeep(&[], steps, 90);
            assert!(
                !t.core.baked().is_empty(),
                "a genuinely still isolated sheet can bake"
            );
            assert_eq!(t.total(), mass);
        }
    }

    /// Empty spans can retain body-supported heads after a snap, and a
    /// fractional face carry then persists without any donor water.
    /// That inert state must not keep unrelated still water awake.
    #[test]
    fn dry_face_carry_survives_baking_saving_and_thawing() {
        use crate::water::core::tests::{T as CoreTest, stone, water};
        use lithium_core::materials::AIR;

        for threads in [1, 4] {
            for carry in [-18439, 46906] {
                let mut t = CoreTest::new(
                    &[
                        (v(-4, 0, -4), v(20, 4, 8), stone()),
                        (v(0, 0, 0), v(4, 4, 4), AIR),
                        (v(8, 0, 0), v(16, 4, 4), AIR),
                    ],
                    threads,
                );
                t.tick();
                let p = &mut t.core.fluids_mut().of_mut(water()).expect("water").params;
                p.bake_ms = 1000;
                let steps = p.steps_per_second;
                let mut cells = Cells::new();
                for z in 0..4 {
                    for x in 0..4 {
                        insert(&mut cells, v(x, 0, z));
                    }
                }
                let fill = 16 * FILL as i64;
                assert_eq!(
                    t.core.columns.take_in(
                        &t.w,
                        water(),
                        &t.core.bodies,
                        &Woken {
                            cells,
                            top: None,
                            fill
                        },
                        &mut t.core.ledger,
                    ),
                    0
                );
                t.core.ledger_mut().commands -= fill;
                still_for_the_quiet_time(&mut t.core.columns, (0, 0));
                let mass = t.total();
                let tile = t.core.columns.tiles.get_mut(&(0, 0)).expect("the tile");
                assert_eq!(tile.cells[2][0].volume, 0);
                assert_eq!(tile.cells[3][0].volume, 0);
                tile.cells[2][0].level = 21; // A dry, body-supported head.
                let link = tile
                    .links
                    .iter_mut()
                    .find(|l| l.a == (2, 0) && l.b == ((0, 0), 3, 0))
                    .expect("dry face");
                link.carry = carry;
                link.area = (84, 4);
                let faces = t.core.columns.record().tiles[0].links.clone();
                assert!(!t.core.columns.has_momentum(&[(0, 0)], &[]));
                t.core.bake_upkeep(&[], steps, 0);
                t.core.bake_upkeep(&[], steps, 30);
                assert!(
                    t.core.columns.is_frozen((0, 0)),
                    "an inert dry carry permits a still bake"
                );
                let saved = t.core.columns.record();
                assert_eq!(saved.tiles[0].links, faces, "freezing retains carry");
                let mut restored = Columns::default();
                let mut ledger = crate::water::Ledger::default();
                assert!(
                    restored
                        .restore(&t.w, water(), &saved, &mut ledger)
                        .is_empty()
                );
                assert_eq!(
                    restored.record().tiles[0].links,
                    faces,
                    "saving retains carry"
                );
                let id = t.core.bake_at(v(0, 0, 0)).expect("the bake");
                t.core.thaw(id);
                assert_eq!(
                    t.core.columns.record().tiles[0].links,
                    faces,
                    "thawing retains carry"
                );
                assert_eq!(t.total(), mass);
                // `a` wet: the carry matters only when `a` is its donor (a
                // carry out of a dry `b` moves nothing).
                assert!(t.core.columns.add_at(v(8, 0, 0), 1));
                t.core.ledger_mut().commands -= 1;
                assert_eq!(
                    t.core.columns.has_momentum(&[(0, 0)], &[]),
                    carry > 0,
                    "carry matters once its donor is wet"
                );
                assert!(t.core.columns.add_at(v(12, 0, 0), 1));
                t.core.ledger_mut().commands -= 1;
                assert!(
                    t.core.columns.has_momentum(&[(0, 0)], &[]),
                    "both ends wet: carry matters"
                );
                assert_eq!(t.total(), mass);
            }
        }
    }

    #[test]
    fn external_fill_resets_a_quiet_active_boundary_even_above_film_depth() {
        for woken in [false, true] {
            for quiet_ms in [1, 500] {
                let p = FluidParams {
                    snap_quiet_ms: quiet_ms,
                    ..Default::default()
                };
                let mut t = T::new(&[], 1, p);
                t.pour(v(16, 0, 8), v(48, 1, 24));
                t.run(90);
                t.c.set_frozen(&BTreeSet::from([(0, 0)]), true);
                assert!(
                    t.c.frozen_beside_wet(&p, &|_| false).is_empty(),
                    "unchanged quiet heads stay asleep"
                );
                let at = v(32, 0, 12);
                let incoming = 96 * FILL as i64; // 6 voxels of new head in a full 4x4 cell.
                if woken {
                    let mut cells = Cells::new();
                    insert(&mut cells, at);
                    assert_eq!(
                        t.c.add_woken(&Woken {
                            cells,
                            top: None,
                            fill: incoming
                        }),
                        0
                    );
                } else {
                    assert!(t.c.add_at(at, incoming));
                }
                t.ledger.commands -= incoming;
                assert_eq!(
                    t.c.frozen_beside_wet(&p, &|_| false),
                    vec![(0, 0)],
                    "new head invalidates old quiet clock"
                );
                // At 20 simulation ticks/s a completed 60 Hz water tick
                // has already advanced that fresh clock by up to 3 steps.
                t.c.clock_steps = 6;
                t.run(3);
                assert_eq!(
                    t.c.frozen_beside_wet(&p, &|_| false),
                    vec![(0, 0)],
                    "first completed tick, snap_quiet_ms={quiet_ms}"
                );
            }
        }
    }
}
