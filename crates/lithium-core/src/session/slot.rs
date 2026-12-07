//! What one thread at a time holds (ARCHITECTURE §4.5): the world and its
//! session, at home with the frames or away with the simulation thread
//! (`host.rs`).

use crate::session::Session;
use crate::world::World;

/// A value that may be away with the thread that steps the world. It
/// derefs to the value while it is home; touching it while it is away is
/// a programmer error (check [`Slot::is_home`] where a frame may be drawn
/// without it).
#[derive(Debug)]
pub struct Slot<T> {
    value: Option<Box<T>>,
}

/// The world's slot.
pub type WorldSlot = Slot<World>;
/// The session's slot.
pub type SessionSlot = Slot<Session>;

impl<T> Slot<T> {
    /// A slot holding `value`.
    pub fn new(value: T) -> Self {
        Self {
            value: Some(Box::new(value)),
        }
    }

    /// Whether the value is here.
    pub fn is_home(&self) -> bool {
        self.value.is_some()
    }

    pub(super) fn take(&mut self) -> Option<Box<T>> {
        self.value.take()
    }

    pub(super) fn put(&mut self, value: Box<T>) {
        debug_assert!(self.value.is_none(), "one value per slot");
        self.value = Some(value);
    }
}

impl<T> std::ops::Deref for Slot<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
            .as_deref()
            .expect("the world is away with the simulation thread")
    }
}

impl<T> std::ops::DerefMut for Slot<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value
            .as_deref_mut()
            .expect("the world is away with the simulation thread")
    }
}
