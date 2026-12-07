//! The absorbed-water budget (water.md "Porous ground"): every fill unit
//! porous ground soaks up adds to one integer that a game reads, spends and
//! sets a threshold on. It is bookkeeping, not a store: the soaked water
//! itself left the world into the ledger's `soaked`, and spending the
//! budget moves no water. Saved and hashed.

/// The absorbed-water budget of one world (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct Absorbed {
    /// Fill units porous ground soaked up and no game has spent.
    pub(crate) total: i64,
    /// A game's threshold on [`Absorbed::total`] (not saved: the game
    /// sets it), and the crossings not taken yet.
    pub(crate) threshold: Option<i64>,
    pub(crate) crossings: Vec<AbsorbedCrossing>,
}

/// The absorbed-water budget rose to a game's threshold
/// ([`crate::Simulation::set_absorbed_threshold`]): a hook for what the
/// game does then (a rain, a quest), taken with
/// [`crate::Simulation::take_absorbed_crossings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbsorbedCrossing {
    /// The simulation tick it rose in.
    pub tick: u64,
    /// The budget then, fill units ([`crate::water::FILL`] a voxel).
    pub absorbed: i64,
}

impl Absorbed {
    /// Book `fill` soaked into the ground at tick `t`, noting a rise to
    /// the threshold.
    pub(crate) fn absorb(&mut self, fill: i64, t: u64) {
        let before = self.total;
        self.total = self.total.saturating_add(fill.max(0));
        if let Some(th) = self.threshold
            && before < th
            && self.total >= th
        {
            self.crossings.push(AbsorbedCrossing {
                tick: t,
                absorbed: self.total,
            });
        }
    }

    /// Forget the budget and its crossings (a load or reset; the game's
    /// threshold stays).
    pub(crate) fn clear(&mut self) {
        self.total = 0;
        self.crossings.clear();
    }

    /// A digest of the budget (0 while it is empty).
    pub(crate) fn digest(&self) -> u64 {
        match self.total {
            0 => 0,
            a => lithium_core::hash::mix64(0xAB50_0208 ^ a as u64),
        }
    }
}
