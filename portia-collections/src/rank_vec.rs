//! A persistent sequence with insert, remove and replace at any index in
//! O(log n), for lists whose order is the data. It's the
//! [`RankMap`](crate::rank_map::RankMap) tree with every key `()`, so an
//! entry has only its position, which the counts on the way down give.

use std::fmt;

use crate::rank_map::{self, RankMap};

/// A persistent sequence. A clone is a pointer copy, and an edit copies
/// only the nodes on its path.
pub struct RankVec<T, const B: usize = 32>(RankMap<(), T, B>);

impl<T, const B: usize> RankVec<T, B> {
    pub fn new() -> Self {
        RankVec(RankMap::new())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the two are the same version, not just equal.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.0.ptr_eq(&other.0)
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.0.select(index).map(|(_, value)| value)
    }

    pub fn iter(&self) -> Iter<'_, T> {
        Iter(self.0.iter())
    }
}

impl<T: Clone, const B: usize> RankVec<T, B> {
    /// Inserts `value` at `index`, before the value that was there.
    /// Panics if `index` is past the end.
    pub fn insert(&mut self, index: usize, value: T) {
        self.0.insert_at(index, value);
    }

    /// Removes the value at `index` and returns it. Panics if there's none.
    pub fn remove(&mut self, index: usize) -> T {
        self.0.remove_at(index).1
    }

    /// Replaces the value at `index`, returning the one replaced. Panics if
    /// there's none.
    pub fn set(&mut self, index: usize, value: T) -> T {
        self.0.set_at(index, value)
    }

    /// Checks the tree's invariants, as [`RankMap::check`] does, but the
    /// keys.
    #[doc(hidden)]
    pub fn check(&self) {
        self.0.check_tree(false);
    }
}

/// The values of a [`RankVec`] in order.
pub struct Iter<'a, T>(rank_map::Iter<'a, (), T>);

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;

    fn next(&mut self) -> Option<&'a T> {
        self.0.next().map(|(_, value)| value)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}

impl<'a, T, const B: usize> IntoIterator for &'a RankVec<T, B> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T, const B: usize> Clone for RankVec<T, B> {
    fn clone(&self) -> Self {
        RankVec(self.0.clone())
    }
}

impl<T, const B: usize> Default for RankVec<T, B> {
    fn default() -> Self {
        RankVec::new()
    }
}

impl<T: PartialEq, const B: usize> PartialEq for RankVec<T, B> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<T: Eq, const B: usize> Eq for RankVec<T, B> {}

impl<T: fmt::Debug, const B: usize> fmt::Debug for RankVec<T, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: Clone, const B: usize> FromIterator<T> for RankVec<T, B> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let mut vec = RankVec::new();
        for value in iter {
            vec.insert(vec.len(), value);
        }
        vec
    }
}
