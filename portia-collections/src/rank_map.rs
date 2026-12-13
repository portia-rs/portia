//! A persistent ordered map that knows each key's position: the spike for
//! backing sorted views, where every edit needs the index it lands at.
//!
//! It's a B+ tree. Entries live in the leaves; a branch keeps, for each
//! child, a separator key and the number of entries under it, so a key's
//! rank is the sum of the counts to its left on the way down. Nodes are
//! behind `Arc`, so a clone is a pointer copy, and an edit copies only the
//! nodes on its path (`Arc::make_mut`), leaving every other version as it
//! was. `B` is the most entries a leaf holds and the most children a branch
//! has; every node but the root holds at least `B / 2`.
//!
//! The counts alone find a position, so the edits by position work on any
//! keys. With every key `()` they're all a tree needs, and that's
//! [`RankVec`](crate::rank_vec::RankVec).

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

/// A persistent ordered map with [`rank`](RankMap::rank) and
/// [`select`](RankMap::select) in O(log n).
pub struct RankMap<K, V, const B: usize = 32> {
    root: Arc<Node<K, V>>,
    len: usize,
}

#[derive(Clone)]
enum Node<K, V> {
    Leaf(Vec<(K, V)>),
    Branch(Branch<K, V>),
}

#[derive(Clone)]
struct Branch<K, V> {
    /// `seps[i]` lies between `children[i]` and `children[i + 1]`: every key
    /// under the first is below it, every key under the second at or above.
    seps: Vec<K>,
    children: Vec<Arc<Node<K, V>>>,
    /// The number of entries under each child.
    counts: Vec<usize>,
}

impl<K, V> Node<K, V> {
    /// The entries under this node.
    fn len(&self) -> usize {
        match self {
            Node::Leaf(entries) => entries.len(),
            Node::Branch(b) => b.counts.iter().sum(),
        }
    }
}

impl<K: Ord, V> Branch<K, V> {
    /// The child whose range holds `key`.
    fn child(&self, key: &K) -> usize {
        self.seps.partition_point(|sep| sep <= key)
    }
}

impl<K, V> Branch<K, V> {
    /// The child that position `index` falls in, and the position within
    /// it. A position past the end falls in the last child, which is where
    /// an insert at the end goes.
    fn locate(&self, mut index: usize) -> (usize, usize) {
        let last = self.counts.len() - 1;
        let mut i = 0;
        while i < last && index >= self.counts[i] {
            index -= self.counts[i];
            i += 1;
        }
        (i, index)
    }
}

impl<K, V, const B: usize> RankMap<K, V, B> {
    pub fn new() -> Self {
        const { assert!(B >= 4, "a node must hold at least four") };
        RankMap {
            root: Arc::new(Node::Leaf(Vec::new())),
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether the two are the same version, not just equal.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.root, &other.root)
    }

    /// The entries in key order.
    pub fn iter(&self) -> Iter<'_, K, V> {
        let mut iter = Iter {
            stack: Vec::new(),
            leaf: [].iter(),
            remaining: self.len,
        };
        iter.descend(&self.root);
        iter
    }

    /// The entry at `index` in key order.
    pub fn select(&self, mut index: usize) -> Option<(&K, &V)> {
        if index >= self.len {
            return None;
        }
        let mut node = &*self.root;
        loop {
            match node {
                Node::Branch(b) => {
                    let (i, within) = b.locate(index);
                    index = within;
                    node = &b.children[i];
                }
                Node::Leaf(entries) => {
                    let (k, v) = &entries[index];
                    return Some((k, v));
                }
            }
        }
    }
}

impl<K: Ord, V, const B: usize> RankMap<K, V, B> {
    pub fn get(&self, key: &K) -> Option<&V> {
        let mut node = &*self.root;
        loop {
            match node {
                Node::Branch(b) => node = &b.children[b.child(key)],
                Node::Leaf(entries) => {
                    let i = entries.binary_search_by(|(k, _)| k.cmp(key)).ok()?;
                    return Some(&entries[i].1);
                }
            }
        }
    }

    /// The index of `key` in key order, or, if it's absent, the index it
    /// would be inserted at, as [`slice::binary_search`] answers.
    pub fn rank(&self, key: &K) -> Result<usize, usize> {
        let mut node = &*self.root;
        let mut before = 0;
        loop {
            match node {
                Node::Branch(b) => {
                    let i = b.child(key);
                    before += b.counts[..i].iter().sum::<usize>();
                    node = &b.children[i];
                }
                Node::Leaf(entries) => {
                    return match entries.binary_search_by(|(k, _)| k.cmp(key)) {
                        Ok(i) => Ok(before + i),
                        Err(i) => Err(before + i),
                    };
                }
            }
        }
    }
}

impl<K: Ord + Clone, V: Clone, const B: usize> RankMap<K, V, B> {
    /// Inserts or replaces, returning the value replaced.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        let root = Arc::make_mut(&mut self.root);
        let (old, split) = insert::<K, V, B>(root, key, value);
        if let Some(split) = split {
            grow(root, split);
        }
        if old.is_none() {
            self.len += 1;
        }
        old
    }

    /// Removes `key`, returning its value. Removing a key that isn't there
    /// copies nothing, so the map stays the same version.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let index = self.rank(key).ok()?;
        Some(self.remove_at(index).1)
    }
}

/// Edits by position. Removing an entry or replacing its value leaves the
/// keys in order, so any map has these. An insert by position doesn't,
/// unless the keys are all `()`: only then can an entry go anywhere, so
/// only [`RankVec`](crate::rank_vec::RankVec), which is that, has it.
impl<K: Clone, V: Clone, const B: usize> RankMap<K, V, B> {
    /// Removes the entry at `index` and returns it.
    pub(crate) fn remove_at(&mut self, index: usize) -> (K, V) {
        assert!(index < self.len, "removing {index} of {}", self.len);
        let root = Arc::make_mut(&mut self.root);
        let old = remove_at::<K, V, B>(root, index);
        // A merge below can leave the root a branch of one: it gives way.
        let only = match root {
            Node::Branch(b) if b.children.len() == 1 => b.children.pop(),
            _ => None,
        };
        if let Some(only) = only {
            self.root = only;
        }
        self.len -= 1;
        old
    }

    /// Replaces the value at `index`, returning the one replaced.
    pub(crate) fn set_at(&mut self, index: usize, value: V) -> V {
        assert!(index < self.len, "setting {index} of {}", self.len);
        set_at(Arc::make_mut(&mut self.root), index, value)
    }
}

impl<V: Clone, const B: usize> RankMap<(), V, B> {
    /// Inserts `value` at `index`, before the entry that was there.
    pub(crate) fn insert_at(&mut self, index: usize, value: V) {
        assert!(index <= self.len, "inserting at {index} of {}", self.len);
        let root = Arc::make_mut(&mut self.root);
        if let Some(split) = insert_at::<(), V, B>(root, index, ((), value)) {
            grow(root, split);
        }
        self.len += 1;
    }
}

impl<K, V> Node<K, V> {
    /// A leaf's entries or a branch's children: what must stay within
    /// `B / 2..=B`.
    fn width(&self) -> usize {
        match self {
            Node::Leaf(entries) => entries.len(),
            Node::Branch(b) => b.children.len(),
        }
    }
}

fn remove_at<K: Clone, V: Clone, const B: usize>(node: &mut Node<K, V>, index: usize) -> (K, V) {
    match node {
        Node::Leaf(entries) => entries.remove(index),
        Node::Branch(b) => {
            let (i, index) = b.locate(index);
            let child = Arc::make_mut(&mut b.children[i]);
            let old = remove_at::<K, V, B>(child, index);
            let thin = child.width() < B / 2;
            b.counts[i] -= 1;
            if thin {
                rebalance::<K, V, B>(b, i);
            }
            old
        }
    }
}

fn set_at<K: Clone, V: Clone>(node: &mut Node<K, V>, index: usize, value: V) -> V {
    match node {
        Node::Leaf(entries) => std::mem::replace(&mut entries[index].1, value),
        Node::Branch(b) => {
            let (i, index) = b.locate(index);
            set_at(Arc::make_mut(&mut b.children[i]), index, value)
        }
    }
}

/// Child `i` of `b` has fallen below half full. With a neighbour it either
/// fits in one node, and the two merge, or it doesn't, and the two split
/// what they hold evenly, which leaves both at least half full.
fn rebalance<K: Clone, V: Clone, const B: usize>(b: &mut Branch<K, V>, i: usize) {
    let j = i.saturating_sub(1); // the pair is children j and j + 1
    if b.children[j].width() + b.children[j + 1].width() <= B {
        let right = Arc::unwrap_or_clone(b.children.remove(j + 1));
        let moved = b.counts.remove(j + 1);
        let sep = b.seps.remove(j);
        b.counts[j] += moved;
        match (Arc::make_mut(&mut b.children[j]), right) {
            (Node::Leaf(l), Node::Leaf(r)) => l.extend(r),
            (Node::Branch(l), Node::Branch(r)) => {
                l.seps.push(sep);
                l.seps.extend(r.seps);
                l.children.extend(r.children);
                l.counts.extend(r.counts);
            }
            _ => unreachable!("siblings are at one depth"),
        }
        return;
    }
    let (left, right) = b.children.split_at_mut(j + 1);
    match (Arc::make_mut(&mut left[j]), Arc::make_mut(&mut right[0])) {
        (Node::Leaf(l), Node::Leaf(r)) => {
            let mut all = std::mem::take(l);
            all.append(r);
            *r = all.split_off(all.len() / 2);
            *l = all;
            b.seps[j] = r[0].0.clone();
            b.counts[j] = l.len();
            b.counts[j + 1] = r.len();
        }
        (Node::Branch(l), Node::Branch(r)) => {
            // The parent's separator goes down between the two, and the
            // one at the new middle comes up.
            let mut children = std::mem::take(&mut l.children);
            children.append(&mut r.children);
            let mut counts = std::mem::take(&mut l.counts);
            counts.append(&mut r.counts);
            let mut seps = std::mem::take(&mut l.seps);
            seps.push(b.seps[j].clone());
            seps.append(&mut r.seps);
            let mid = children.len() / 2;
            r.children = children.split_off(mid);
            r.counts = counts.split_off(mid);
            r.seps = seps.split_off(mid);
            b.seps[j] = seps
                .pop()
                .expect("a branch has one separator fewer than children");
            l.children = children;
            l.counts = counts;
            l.seps = seps;
            b.counts[j] = l.counts.iter().sum();
            b.counts[j + 1] = r.counts.iter().sum();
        }
        _ => unreachable!("siblings are at one depth"),
    }
}

/// A node that overflowed splits in half, and hands up a separator and the
/// half split off to its right.
type Split<K, V> = (K, Node<K, V>);

/// Inserts into the subtree, returning the value replaced and the split.
fn insert<K: Ord + Clone, V: Clone, const B: usize>(
    node: &mut Node<K, V>,
    key: K,
    value: V,
) -> (Option<V>, Option<Split<K, V>>) {
    match node {
        Node::Leaf(entries) => match entries.binary_search_by(|(k, _)| k.cmp(&key)) {
            Ok(i) => (Some(std::mem::replace(&mut entries[i].1, value)), None),
            Err(i) => {
                entries.insert(i, (key, value));
                (None, split_leaf::<K, V, B>(entries))
            }
        },
        Node::Branch(b) => {
            let i = b.child(&key);
            let (old, split) = insert::<K, V, B>(Arc::make_mut(&mut b.children[i]), key, value);
            if old.is_none() {
                b.counts[i] += 1;
            }
            (old, split.and_then(|split| adopt::<K, V, B>(b, i, split)))
        }
    }
}

/// Inserts `entry` at position `index` of the subtree, whatever its key.
fn insert_at<K: Clone, V: Clone, const B: usize>(
    node: &mut Node<K, V>,
    index: usize,
    entry: (K, V),
) -> Option<Split<K, V>> {
    match node {
        Node::Leaf(entries) => {
            entries.insert(index, entry);
            split_leaf::<K, V, B>(entries)
        }
        Node::Branch(b) => {
            let (i, index) = b.locate(index);
            b.counts[i] += 1;
            let split = insert_at::<K, V, B>(Arc::make_mut(&mut b.children[i]), index, entry);
            split.and_then(|split| adopt::<K, V, B>(b, i, split))
        }
    }
}

/// A leaf over `B` splits.
fn split_leaf<K: Clone, V, const B: usize>(entries: &mut Vec<(K, V)>) -> Option<Split<K, V>> {
    if entries.len() <= B {
        return None;
    }
    let right = entries.split_off(entries.len() / 2);
    Some((right[0].0.clone(), Node::Leaf(right)))
}

/// Child `i` of `b` split: the half split off goes in to its right, and if
/// that puts `b` over `B`, `b` splits in turn.
fn adopt<K, V, const B: usize>(
    b: &mut Branch<K, V>,
    i: usize,
    (sep, right): Split<K, V>,
) -> Option<Split<K, V>> {
    let moved = right.len();
    b.counts[i] -= moved;
    b.seps.insert(i, sep);
    b.children.insert(i + 1, Arc::new(right));
    b.counts.insert(i + 1, moved);
    if b.children.len() <= B {
        return None;
    }
    let mid = b.children.len() / 2;
    let children = b.children.split_off(mid);
    let counts = b.counts.split_off(mid);
    let seps = b.seps.split_off(mid);
    let up = b
        .seps
        .pop()
        .expect("a branch has one separator fewer than children");
    let right = Branch {
        seps,
        children,
        counts,
    };
    Some((up, Node::Branch(right)))
}

/// The root split: it becomes a branch over its two halves.
fn grow<K, V>(root: &mut Node<K, V>, (sep, right): Split<K, V>) {
    let left = std::mem::replace(root, Node::Leaf(Vec::new()));
    let counts = vec![left.len(), right.len()];
    *root = Node::Branch(Branch {
        seps: vec![sep],
        children: vec![Arc::new(left), Arc::new(right)],
        counts,
    });
}

impl<K: Ord, V, const B: usize> RankMap<K, V, B> {
    /// Checks every invariant, panicking at the first that fails: keys in
    /// order and within their separators, counts that match, every leaf at
    /// one depth, and every node but the root at least half full.
    #[doc(hidden)]
    pub fn check(&self) {
        self.check_tree(true);
    }

    /// The same, skipping the keys unless `keyed`: a tree whose keys are
    /// all `()` has them tie everywhere.
    pub(crate) fn check_tree(&self, keyed: bool) {
        let mut depth = None;
        let len = check::<K, V, B>(&self.root, keyed, None, None, 0, &mut depth, true);
        assert_eq!(len, self.len, "the map's length");
    }
}

fn check<K: Ord, V, const B: usize>(
    node: &Node<K, V>,
    keyed: bool,
    low: Option<&K>,
    high: Option<&K>,
    depth: usize,
    leaf_depth: &mut Option<usize>,
    root: bool,
) -> usize {
    let in_range = |k: &K| low.is_none_or(|low| low <= k) && high.is_none_or(|high| k < high);
    match node {
        Node::Leaf(entries) => {
            assert!(
                root || (B / 2..=B).contains(&entries.len()),
                "a leaf of {}",
                entries.len()
            );
            assert!(
                !keyed || entries.windows(2).all(|w| w[0].0 < w[1].0),
                "leaf keys in order"
            );
            assert!(
                !keyed || entries.iter().all(|(k, _)| in_range(k)),
                "leaf keys in range"
            );
            assert_eq!(
                *leaf_depth.get_or_insert(depth),
                depth,
                "leaves at one depth"
            );
            entries.len()
        }
        Node::Branch(b) => {
            let width = b.children.len();
            assert!(
                (if root { 2 } else { B / 2 }..=B).contains(&width),
                "a branch of {width}"
            );
            assert_eq!(b.seps.len(), width - 1, "separators");
            assert_eq!(b.counts.len(), width, "counts");
            assert!(
                !keyed || b.seps.windows(2).all(|w| w[0] < w[1]),
                "separators in order"
            );
            assert!(!keyed || b.seps.iter().all(in_range), "separators in range");
            let mut total = 0;
            for (i, child) in b.children.iter().enumerate() {
                let low = if i == 0 { low } else { Some(&b.seps[i - 1]) };
                let high = b.seps.get(i).or(high);
                let len = check::<K, V, B>(child, keyed, low, high, depth + 1, leaf_depth, false);
                assert_eq!(len, b.counts[i], "a child's count");
                total += len;
            }
            total
        }
    }
}

impl<K: Ord, V: PartialEq, const B: usize> RankMap<K, V, B> {
    /// What changed from this version to `other`, in key order. A subtree
    /// the two share is skipped whole, so when one was made by editing the
    /// other, the diff costs what the edits did, not the size of the map.
    pub fn diff<'a>(&'a self, other: &'a Self) -> Diff<'a, K, V> {
        Diff {
            old: Cursor::new(&self.root),
            new: Cursor::new(&other.root),
        }
    }
}

/// One difference between two versions of a [`RankMap`].
#[derive(Debug, PartialEq, Eq)]
pub enum DiffItem<'a, K, V> {
    Add(&'a K, &'a V),
    Update { key: &'a K, old: &'a V, new: &'a V },
    Remove(&'a K, &'a V),
}

/// The differences between two versions of a [`RankMap`], in key order.
pub struct Diff<'a, K, V> {
    old: Cursor<'a, K, V>,
    new: Cursor<'a, K, V>,
}

impl<K, V> Diff<'_, K, V> {
    /// The nodes opened so far, on both sides: what the diff has cost.
    #[doc(hidden)]
    pub fn opened(&self) -> usize {
        self.old.opened + self.new.opened
    }
}

impl<'a, K: Ord, V: PartialEq> Iterator for Diff<'a, K, V> {
    type Item = DiffItem<'a, K, V>;

    fn next(&mut self) -> Option<DiffItem<'a, K, V>> {
        loop {
            match (self.old.peek(), self.new.peek()) {
                (None, None) => return None,
                (Some(Peek::Node(a, _)), Some(Peek::Node(b, _))) if Arc::ptr_eq(a, b) => {
                    // Everything before it is behind both sides, so it's
                    // the same entries at the same point of each.
                    self.old.step();
                    self.new.step();
                }
                // The taller opens, the old when they're level, which
                // leaves the new taller: so the two come level, and their
                // children can match.
                (Some(Peek::Node(_, a)), Some(Peek::Node(_, b))) if a < b => self.new.open(),
                (Some(Peek::Node(..)), _) => self.old.open(),
                (_, Some(Peek::Node(..))) => self.new.open(),
                (Some(Peek::Entry((k, old))), Some(Peek::Entry((key, new)))) => match k.cmp(key) {
                    Ordering::Less => {
                        self.old.step();
                        return Some(DiffItem::Remove(k, old));
                    }
                    Ordering::Greater => {
                        self.new.step();
                        return Some(DiffItem::Add(key, new));
                    }
                    Ordering::Equal => {
                        self.old.step();
                        self.new.step();
                        if old != new {
                            return Some(DiffItem::Update { key, old, new });
                        }
                    }
                },
                (Some(Peek::Entry((k, v))), None) => {
                    self.old.step();
                    return Some(DiffItem::Remove(k, v));
                }
                (None, Some(Peek::Entry((k, v)))) => {
                    self.new.step();
                    return Some(DiffItem::Add(k, v));
                }
            }
        }
    }
}

/// One side of a diff: what's left of its tree, as the subtrees and
/// entries still to visit, in key order.
struct Cursor<'a, K, V> {
    stack: Vec<Frame<'a, K, V>>,
    opened: usize,
}

enum Frame<'a, K, V> {
    /// Subtrees, all of one height: a leaf's is 0.
    Nodes(&'a [Arc<Node<K, V>>], usize),
    Entries(&'a [(K, V)]),
}

/// What comes next on one side: a subtree, and its height, or an entry.
enum Peek<'a, K, V> {
    Node(&'a Arc<Node<K, V>>, usize),
    Entry(&'a (K, V)),
}

impl<'a, K, V> Cursor<'a, K, V> {
    fn new(root: &'a Arc<Node<K, V>>) -> Self {
        let mut height = 0;
        let mut node = &**root;
        while let Node::Branch(b) = node {
            node = &b.children[0];
            height += 1;
        }
        Cursor {
            stack: vec![Frame::Nodes(std::slice::from_ref(root), height)],
            opened: 0,
        }
    }

    fn peek(&mut self) -> Option<Peek<'a, K, V>> {
        loop {
            match *self.stack.last()? {
                Frame::Nodes([node, ..], height) => return Some(Peek::Node(node, height)),
                Frame::Entries([entry, ..]) => return Some(Peek::Entry(entry)),
                _ => {
                    self.stack.pop();
                }
            }
        }
    }

    /// Steps past what `peek` gave.
    fn step(&mut self) {
        match self.stack.last_mut() {
            Some(Frame::Nodes(nodes, _)) => *nodes = &nodes[1..],
            Some(Frame::Entries(entries)) => *entries = &entries[1..],
            None => unreachable!("a step past the end"),
        }
    }

    /// Steps into the subtree `peek` gave: what it holds comes next.
    fn open(&mut self) {
        let Some(&mut Frame::Nodes(nodes, height)) = self.stack.last_mut() else {
            unreachable!("only a subtree opens");
        };
        self.step();
        self.opened += 1;
        match &*nodes[0] {
            Node::Leaf(entries) => self.stack.push(Frame::Entries(entries)),
            Node::Branch(b) => self.stack.push(Frame::Nodes(&b.children, height - 1)),
        }
    }
}

/// The entries of a [`RankMap`] in key order.
pub struct Iter<'a, K, V> {
    /// The children still to visit, one iterator per branch on the way down.
    stack: Vec<std::slice::Iter<'a, Arc<Node<K, V>>>>,
    leaf: std::slice::Iter<'a, (K, V)>,
    remaining: usize,
}

impl<'a, K, V> Iter<'a, K, V> {
    /// Goes down the leftmost path of `node` to its first leaf.
    fn descend(&mut self, mut node: &'a Node<K, V>) {
        loop {
            match node {
                Node::Leaf(entries) => {
                    self.leaf = entries.iter();
                    return;
                }
                Node::Branch(b) => {
                    let mut children = b.children.iter();
                    node = children.next().expect("a branch has children");
                    self.stack.push(children);
                }
            }
        }
    }
}

impl<'a, K, V> Iterator for Iter<'a, K, V> {
    type Item = (&'a K, &'a V);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((k, v)) = self.leaf.next() {
                self.remaining -= 1;
                return Some((k, v));
            }
            let next = loop {
                match self.stack.last_mut()?.next() {
                    Some(child) => break child,
                    None => {
                        self.stack.pop();
                    }
                }
            };
            self.descend(next);
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<K, V> ExactSizeIterator for Iter<'_, K, V> {}

impl<'a, K, V, const B: usize> IntoIterator for &'a RankMap<K, V, B> {
    type Item = (&'a K, &'a V);
    type IntoIter = Iter<'a, K, V>;

    fn into_iter(self) -> Iter<'a, K, V> {
        self.iter()
    }
}

impl<K, V, const B: usize> Clone for RankMap<K, V, B> {
    fn clone(&self) -> Self {
        RankMap {
            root: self.root.clone(),
            len: self.len,
        }
    }
}

impl<K, V, const B: usize> Default for RankMap<K, V, B> {
    fn default() -> Self {
        RankMap::new()
    }
}

impl<K: PartialEq, V: PartialEq, const B: usize> PartialEq for RankMap<K, V, B> {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other) || (self.len == other.len && self.iter().eq(other.iter()))
    }
}

impl<K: Eq, V: Eq, const B: usize> Eq for RankMap<K, V, B> {}

impl<K: fmt::Debug, V: fmt::Debug, const B: usize> fmt::Debug for RankMap<K, V, B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl<K: Ord + Clone, V: Clone, const B: usize> FromIterator<(K, V)> for RankMap<K, V, B> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut map = RankMap::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}
