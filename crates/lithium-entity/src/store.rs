//! [`Entities`]: every player entity's components in plain vectors sorted
//! by serial (characters.md §3), so every pass runs in serial order and
//! nothing iterates a hash map: the transform and the movement state.

use glam::DVec3;

use crate::player::{PlayerInput, PlayerState};

/// An entity's stable name: a serial from the authority (like object
/// serials), never a slot index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntityId(pub u64);

/// Where an entity stands: the centre of its box's footprint at the
/// feet, and its heading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    /// World position of the feet, metres.
    pub position: DVec3,
    /// Heading, radians about +y; 0 faces +z.
    pub yaw: f32,
}

/// The entity store.
#[derive(Debug, Clone, Default)]
pub struct Entities {
    ids: Vec<EntityId>,
    transforms: Vec<Transform>,
    players: Vec<PlayerState>,
}

impl Entities {
    /// Add player `id` standing at `transform` with movement state
    /// `player`; false if it exists.
    pub fn insert(&mut self, id: EntityId, transform: Transform, player: PlayerState) -> bool {
        let Err(i) = self.ids.binary_search(&id) else {
            return false;
        };
        self.ids.insert(i, id);
        self.transforms.insert(i, transform);
        self.players.insert(i, player);
        true
    }

    /// Remove entity `id`, returning its transform and state.
    pub fn remove(&mut self, id: EntityId) -> Option<(Transform, PlayerState)> {
        let i = self.ids.binary_search(&id).ok()?;
        self.ids.remove(i);
        Some((self.transforms.remove(i), self.players.remove(i)))
    }

    /// Entity `id`'s transform.
    pub fn transform(&self, id: EntityId) -> Option<&Transform> {
        let i = self.ids.binary_search(&id).ok()?;
        Some(&self.transforms[i])
    }

    /// Move entity `id` (a teleport): its speeds are cleared and its box
    /// is put down again at the next step. Returns whether it exists.
    pub fn set_transform(&mut self, id: EntityId, transform: Transform) -> bool {
        let Ok(i) = self.ids.binary_search(&id) else {
            return false;
        };
        self.transforms[i] = transform;
        let p = &mut self.players[i];
        p.body = None;
        p.previous = transform.position;
        p.vertical_speed = 0.0;
        p.velocity = glam::Vec3::ZERO;
        true
    }

    /// Entity `id`'s movement state.
    pub fn player(&self, id: EntityId) -> Option<&PlayerState> {
        let i = self.ids.binary_search(&id).ok()?;
        Some(&self.players[i])
    }

    /// Set the input of entity `id` (the input command, taken in at the
    /// next step). Returns whether it exists.
    pub(crate) fn set_input(&mut self, id: EntityId, input: PlayerInput) -> bool {
        let Ok(i) = self.ids.binary_search(&id) else {
            return false;
        };
        self.players[i].input = input;
        true
    }

    /// Put entity `id` at `transform` in movement state `player`, keeping
    /// its input (a `lithium.player_state` correction). Returns whether it
    /// exists.
    pub(crate) fn set_state(
        &mut self,
        id: EntityId,
        transform: Transform,
        player: PlayerState,
    ) -> bool {
        let Ok(i) = self.ids.binary_search(&id) else {
            return false;
        };
        self.transforms[i] = transform;
        let input = self.players[i].input;
        self.players[i] = PlayerState { input, ..player };
        true
    }

    /// Entity `id`'s movement state, to change (the commands' events).
    pub(crate) fn player_mut(&mut self, id: EntityId) -> Option<&mut PlayerState> {
        let i = self.ids.binary_search(&id).ok()?;
        Some(&mut self.players[i])
    }

    /// The entities, in serial order.
    pub fn players(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.ids.iter().copied()
    }

    /// Whether entity `id` exists.
    pub fn contains(&self, id: EntityId) -> bool {
        self.ids.binary_search(&id).is_ok()
    }

    /// Every entity in serial order with its transform and state.
    pub fn iter(&self) -> impl Iterator<Item = (EntityId, &Transform, &PlayerState)> + '_ {
        self.ids
            .iter()
            .zip(&self.transforms)
            .zip(&self.players)
            .map(|((&id, t), p)| (id, t, p))
    }

    /// Visit every entity mutably, in serial order.
    pub(crate) fn for_each_mut(
        &mut self,
        mut f: impl FnMut(EntityId, &mut Transform, &mut PlayerState),
    ) {
        for i in 0..self.ids.len() {
            f(self.ids[i], &mut self.transforms[i], &mut self.players[i]);
        }
    }

    /// Number of entities.
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use glam::DVec3;

    use super::{Entities, EntityId, Transform};
    use crate::player::PlayerState;

    /// Entities iterate in serial order whatever the insertion order.
    #[test]
    fn serial_order() {
        let mut e = Entities::default();
        let t = Transform {
            position: DVec3::ZERO,
            yaw: 0.0,
        };
        let p = PlayerState::new(DVec3::ZERO);
        for s in [5, 1, 3] {
            assert!(e.insert(EntityId(s), t, p));
        }
        assert!(!e.insert(EntityId(3), t, p));
        assert_eq!(e.iter().map(|(id, ..)| id.0).collect::<Vec<_>>(), [1, 3, 5]);
        assert!(e.remove(EntityId(3)).is_some());
        assert!(e.remove(EntityId(3)).is_none());
        assert_eq!(e.len(), 2);
        assert!(e.contains(EntityId(5)) && !e.contains(EntityId(3)));
    }
}
