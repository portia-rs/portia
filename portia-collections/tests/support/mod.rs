//! What the tests share: a source collection fed by edit commands, and
//! strategies for random runs of transactions over it.

#![allow(dead_code)] // each test file uses part of it

use std::cell::RefCell;
use std::rc::Rc;

use imbl::OrdMap;
use portia::Leaf;
use portia::prelude::*;
use portia_collections::keyed::Map;
use portia_collections::positional::Edit;
use proptest::prelude::*;

pub type Key = u8;

/// A value with a field to sort by and a field that's only payload, so an
/// update may move a row or leave it where it is.
pub type Val = (u8, u8);

/// The keys the random runs use: few enough that edits collide.
pub const KEYS: Key = 24;

/// One edit command. The source collection's input carries these, so the
/// intent is in the input, and the collection is what they accumulate to.
#[derive(Clone, Debug)]
pub enum Op {
    Put(Key, Val),
    Remove(Key),
}

/// A keyed collection fed by an input of edit batches, one per
/// transaction, accumulated in the graph.
pub fn source(
    b: &mut BuildContext,
    initial: OrdMap<Key, Val>,
) -> (Input<Vec<Op>>, Cell<Map<Key, Val>>) {
    let (edits, edits_in) = b.input::<Vec<Op>>();
    let map = edits.accumulate(b, Leaf(initial), |ops, map: &Map<Key, Val>| {
        let mut map = map.0.clone();
        for op in ops {
            match op {
                Op::Put(k, v) => {
                    map.insert(k, v);
                }
                Op::Remove(k) => {
                    map.remove(&k);
                }
            }
        }
        Leaf(map)
    });
    (edits_in, map)
}

/// A shared log and a closure that appends to it.
pub fn recorder<T: 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(T) + 'static) {
    let log = Rc::new(RefCell::new(Vec::new()));
    let writer = log.clone();
    (log, move |v| writer.borrow_mut().push(v))
}

/// A list view's side: its own rows, edited by index with `Vec`'s code, so
/// a wrong index fails against it even if the list agrees with itself.
pub fn apply<T: Clone>(rows: &mut Vec<T>, edits: &[Edit<T>]) {
    for edit in edits {
        match edit.clone() {
            Edit::Insert { index, value } => rows.insert(index, value),
            Edit::Remove { index } => {
                rows.remove(index);
            }
            Edit::Set { index, value } => rows[index] = value,
            Edit::Move { from, to } => {
                let row = rows.remove(from);
                rows.insert(to, row);
            }
        }
    }
}

pub fn value() -> impl Strategy<Value = Val> {
    (0..8u8, 0..4u8)
}

pub fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..KEYS, value()).prop_map(|(k, v)| Op::Put(k, v)),
        (0..KEYS).prop_map(Op::Remove),
    ]
}

pub fn initial() -> impl Strategy<Value = OrdMap<Key, Val>> {
    prop::collection::btree_map(0..KEYS, value(), 0..KEYS as usize)
        .prop_map(|m| m.into_iter().collect())
}

/// Up to twenty transactions of up to five edits each. An empty one steps
/// the source to an equal map.
pub fn transactions() -> impl Strategy<Value = Vec<Vec<Op>>> {
    prop::collection::vec(prop::collection::vec(op(), 0..6), 0..20)
}
