//! [`Room`], a list the audio thread fills.

use core::ops::{Deref, DerefMut};

/// A list whose room is made with it: a push past it is refused, and the item comes back.
#[derive(Debug)]
pub(crate) struct Room<T> {
    items: Vec<T>,
    room: usize,
}

impl<T> Room<T> {
    /// An empty list of at most `room` items.
    pub(crate) fn new(room: usize) -> Self {
        Self {
            items: Vec::with_capacity(room),
            room,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.items.len() >= self.room
    }

    pub(crate) fn push(&mut self, item: T) -> Result<(), T> {
        if self.is_full() {
            return Err(item);
        }
        self.items.push(item);
        Ok(())
    }

    /// Takes out the item at `at`, the last taking its place.
    pub(crate) fn swap_remove(&mut self, at: usize) -> T {
        self.items.swap_remove(at)
    }

    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }
}

impl<T> Deref for Room<T> {
    type Target = [T];

    fn deref(&self) -> &[T] {
        &self.items
    }
}

impl<T> DerefMut for Room<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        &mut self.items
    }
}

#[cfg(test)]
mod tests {
    use super::Room;

    #[test]
    fn a_push_past_the_room_gives_the_item_back() {
        let mut list = Room::new(2);
        assert_eq!(
            (list.push(1), list.push(2), list.push(3)),
            (Ok(()), Ok(()), Err(3))
        );
        assert_eq!(*list, [1, 2]);
        list.clear();
        assert_eq!(list.push(4), Ok(()));
    }
}
