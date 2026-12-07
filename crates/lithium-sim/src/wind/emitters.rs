//! Emitter lifecycle: spawn with a fresh id, expire when the envelope is
//! over (wind-math §4).

use lithium_core::wind::{MAX_EMITTERS, WindEmitter, WindField};

/// The id [`Emitters::spawn`] gave an emitter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EmitterId(pub u64);

/// Hands out emitter ids and keeps a field's emitter list tidy. Emitters
/// are presentation and physics input, never simulation state: a game
/// that wants an emitter to steer fire changes the prevailing wind
/// instead (wind.md §12).
#[derive(Debug, Clone, Default)]
pub struct Emitters {
    next: u64,
}

impl Emitters {
    /// A fresh id source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add `emitter` to `field` under a fresh id (its `id` field is
    /// overwritten). `None` when the field already holds
    /// [`MAX_EMITTERS`]: the caller may expire or remove some first.
    pub fn spawn(&mut self, field: &mut WindField, mut emitter: WindEmitter) -> Option<EmitterId> {
        if field.emitters.len() >= MAX_EMITTERS {
            return None;
        }
        self.next += 1;
        emitter.id = self.next;
        field.emitters.push(emitter);
        Some(EmitterId(self.next))
    }

    /// Remove emitter `id` now (a helicopter that landed). Returns
    /// whether it was there.
    pub fn remove(field: &mut WindField, id: EmitterId) -> bool {
        let n = field.emitters.len();
        field.emitters.retain(|e| e.id != id.0);
        field.emitters.len() != n
    }

    /// Drop the emitters whose envelope is over at clock step `step`;
    /// returns how many. Call once per frame or step.
    pub fn expire(field: &mut WindField, step: u64) -> usize {
        let n = field.emitters.len();
        field.emitters.retain(|e| e.end_step() > step);
        n - field.emitters.len()
    }

    /// Move emitter `id` (a helicopter flying over the meadow). Returns
    /// whether it exists.
    pub fn move_to(field: &mut WindField, id: EmitterId, centre: glam::DVec3) -> bool {
        match field.emitters.iter_mut().find(|e| e.id == id.0) {
            Some(e) => {
                e.centre = centre;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use glam::DVec3;
    use lithium_core::wind::EmitterKind;

    use super::*;

    fn blast(start: u64) -> WindEmitter {
        WindEmitter {
            id: 0,
            kind: EmitterKind::Blast,
            centre: DVec3::ZERO,
            radius: 6.0,
            strength: 20.0,
            start_step: start,
            attack: 6,
            hold: 12,
            release: 60,
        }
    }

    #[test]
    fn emitters_spawn_decay_and_cap() {
        let mut f = WindField::default();
        let mut e = Emitters::new();
        let a = e.spawn(&mut f, blast(0)).unwrap();
        let b = e.spawn(&mut f, blast(100)).unwrap();
        assert_ne!(a, b);
        assert!(Emitters::move_to(&mut f, b, DVec3::X));
        assert_eq!(Emitters::expire(&mut f, 77), 0);
        assert_eq!(Emitters::expire(&mut f, 78), 1, "a's envelope ended at 78");
        assert_eq!(f.emitters[0].id, b.0);
        assert!(Emitters::remove(&mut f, b));
        assert!(!Emitters::remove(&mut f, b));
        for _ in 0..MAX_EMITTERS {
            e.spawn(&mut f, blast(0)).unwrap();
        }
        assert!(e.spawn(&mut f, blast(0)).is_none());
    }
}
