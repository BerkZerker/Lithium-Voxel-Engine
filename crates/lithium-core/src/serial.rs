//! Serial counters for objects (networking-readiness §9.3 item 1).
//!
//! A serial space has two disjoint ranges. Below [`APPLIED_SERIAL_BASE`]
//! the authority hands out serials before it issues a command that names
//! them (a spawn, a cut, a destroy's debris block); it may reserve a block and never issue the command, or issue
//! it later, so that counter is not the same on a replay or a peer. From
//! [`APPLIED_SERIAL_BASE`] up, a command takes serials while it applies
//! (the pieces a load check or a settle drops); only applies move that
//! counter, so every world that applies the same commands names those
//! objects alike, and
//! they never collide with a block the authority holds.

/// First serial of the range commands take while they apply. The
/// authority's counter never reaches it (2^48 serials).
pub const APPLIED_SERIAL_BASE: u64 = 1 << 48;

/// The two counters of one serial space (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SerialCounter {
    next: u64,
    applied: u64,
}

impl Default for SerialCounter {
    fn default() -> Self {
        Self {
            next: 0,
            applied: APPLIED_SERIAL_BASE,
        }
    }
}

impl SerialCounter {
    /// `n` fresh consecutive serials of the authority's range; the first.
    pub fn allocate(&mut self, n: u64) -> u64 {
        let s = self.next;
        self.next += n;
        assert!(
            self.next <= APPLIED_SERIAL_BASE,
            "serial invariant: the authority's range is never exhausted"
        );
        s
    }

    /// A fresh serial of the applied range (only applying commands call
    /// this).
    pub fn allocate_applied(&mut self) -> u64 {
        let s = self.applied;
        self.applied += 1;
        s
    }

    /// The authority's next serial.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// The applied range's next serial.
    pub fn applied(&self) -> u64 {
        self.applied
    }

    /// Move the counter of `serial`'s range past it (something with that
    /// serial was made or loaded).
    pub fn note(&mut self, serial: u64) {
        if is_applied(serial) {
            self.applied = self.applied.max(serial + 1);
        } else {
            self.next = self.next.max(serial + 1);
        }
    }

    /// Move the authority's counter to at least `next` (a command that
    /// names a block of the authority's range takes the whole block); a
    /// block in the applied range leaves it alone.
    pub fn reserve(&mut self, next: u64) {
        if next <= APPLIED_SERIAL_BASE {
            self.next = self.next.max(next);
        }
    }

    /// Set both counters (loading).
    pub fn set(&mut self, next: u64, applied: u64) {
        self.next = next;
        self.applied = applied;
    }

    /// Whether `serial` was handed out already (it is below its range's
    /// counter): what a save's serials must be.
    pub fn issued(&self, serial: u64) -> bool {
        if is_applied(serial) {
            serial < self.applied
        } else {
            serial < self.next
        }
    }
}

/// Whether `serial` lies in the applied range.
pub fn is_applied(serial: u64) -> bool {
    serial >= APPLIED_SERIAL_BASE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_ranges_move_apart() {
        let mut c = SerialCounter::default();
        assert_eq!(c.allocate(132), 0);
        assert_eq!(c.allocate_applied(), APPLIED_SERIAL_BASE);
        assert_eq!(c.next(), 132);
        c.note(APPLIED_SERIAL_BASE + 9);
        assert_eq!(c.applied(), APPLIED_SERIAL_BASE + 10);
        assert_eq!(c.next(), 132, "an applied serial leaves the authority's");
        c.note(200);
        c.reserve(150);
        assert_eq!(c.next(), 201);
        assert!(c.issued(200) && !c.issued(201));
        assert!(c.issued(APPLIED_SERIAL_BASE + 9) && !c.issued(APPLIED_SERIAL_BASE + 10));
    }
}
