//! Positional lists: rows in order, and the edits that turned the last
//! version into this one, made together and carried on one stream so they
//! can't disagree.
//!
//! Diffing two versions of a sequence can't tell a move from a remove and
//! an insert, and an index shift touches everything after it, so here the
//! edits are recorded as they're made instead. A sorted view of a keyed
//! collection ([`sorted_by`]) records them as it goes, finding each row's
//! index as its rank in a [`RankMap`]. A list whose order is itself the
//! data takes the opt-in path: a [`Recorder`] edits a vector and keeps what
//! it did. It moves onto the rank map once that has edits by index.

use imbl::Vector;
use portia::prelude::*;
use portia::{Leaf, Listener, Tracer};

use crate::keyed::{Change, Map, changes};
use crate::rank_map::RankMap;

/// One positional edit. Each index refers to the list as the edits before
/// it in the same batch left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit<T> {
    /// `value` goes in at `index`.
    Insert { index: usize, value: T },
    /// The row at `index` goes.
    Remove { index: usize },
    /// The row at `index` becomes `value`, in place.
    Set { index: usize, value: T },
    /// The row at `from` moves to `to`, an index in the list without it.
    Move { from: usize, to: usize },
}

/// Edits a vector and records each edit.
///
/// It owns a clone of the version it started from, which shares that
/// version's structure, so each edit copies only the path it changes.
pub struct Recorder<T: Clone> {
    rows: Vector<T>,
    edits: Vec<Edit<T>>,
}

impl<T: Clone> Recorder<T> {
    /// Starts editing `rows`.
    pub fn new(rows: Vector<T>) -> Self {
        Recorder {
            rows,
            edits: Vec::new(),
        }
    }

    /// The rows as the edits so far left them.
    pub fn rows(&self) -> &Vector<T> {
        &self.rows
    }

    pub fn insert(&mut self, index: usize, value: T) {
        self.rows.insert(index, value.clone());
        self.edits.push(Edit::Insert { index, value });
    }

    pub fn remove(&mut self, index: usize) -> T {
        self.edits.push(Edit::Remove { index });
        self.rows.remove(index)
    }

    pub fn set(&mut self, index: usize, value: T) -> T {
        self.edits.push(Edit::Set {
            index,
            value: value.clone(),
        });
        self.rows.set(index, value)
    }

    pub fn move_to(&mut self, from: usize, to: usize) {
        let row = self.rows.remove(from);
        self.rows.insert(to, row);
        self.edits.push(Edit::Move { from, to });
    }

    /// The new version and the edits that made it from the old one.
    pub fn finish(self) -> (Vector<T>, Vec<Edit<T>>) {
        (self.rows, self.edits)
    }
}

/// A row of a sorted view: the value's sort key, its key and the value.
/// Rows are ordered by sort key, then by key, so ties have one order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<S, K, V> {
    pub sort: S,
    pub key: K,
    pub value: V,
}

/// A sorted list's rows: values keyed by sort key and key, so the order of
/// the map is the order of the list and a row's index is its rank. Wrapped
/// so it can live in a cell; it holds no tokens.
pub type SortedRows<S, K, V> = Leaf<RankMap<(S, K), V>>;

/// A sorted list in the graph: its rows, and the edits of each instant
/// they change in. Both come from one stream event, so after each
/// instant, the rows before it with the instant's edits applied are the
/// rows after it.
pub struct List<S, K, V> {
    pub rows: Cell<SortedRows<S, K, V>>,
    pub edits: Shared<Vec<Edit<Row<S, K, V>>>>,
}

impl<S, K, V> Clone for List<S, K, V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S, K, V> Copy for List<S, K, V> {}

impl<S, K, V> Trace for List<S, K, V> {
    fn trace(&self, tracer: &mut Tracer) {
        self.rows.trace(tracer);
        self.edits.trace(tracer);
    }
}

/// The map as a list sorted by `sort`, with the edits of each instant.
///
/// The keyed changes say which row is which, so a value whose sort key
/// changes is a [`Edit::Move`] and a [`Edit::Set`], not a remove and an
/// insert: the identity diffing loses for sequences, keys keep. `sort`
/// runs once for each inserted or removed key and twice for each updated
/// one, and each edit finds its row's index as its rank, in O(log n).
pub fn sorted_by<K, V, S, F>(b: &mut BuildContext, map: Cell<Map<K, V>>, sort: F) -> List<S, K, V>
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
    S: Ord + Clone + 'static,
    F: Fn(&K, &V) -> S + 'static,
{
    let initial: RankMap<(S, K), V> = map
        .sample(b)
        .iter()
        .map(|(k, v)| ((sort(k, v), k.clone()), v.clone()))
        .collect();

    let (rows, rows_loop) = b.cell_loop::<SortedRows<S, K, V>>();
    let step = changes(b, map)
        .snapshot(rows, move |changes, before: &SortedRows<S, K, V>| {
            let mut rows = before.0.clone();
            let mut edits = Vec::new();
            for (key, change) in changes {
                match change {
                    Change::Insert(value) => {
                        let at = (sort(&key, &value), key);
                        let Err(index) = rows.rank(&at) else {
                            panic!("an inserted key already has a row");
                        };
                        rows.insert(at.clone(), value.clone());
                        let (sort, key) = at;
                        let value = Row { sort, key, value };
                        edits.push(Edit::Insert { index, value });
                    }
                    Change::Remove(old) => {
                        let at = (sort(&key, &old), key);
                        let index = rows.rank(&at).expect("a removed key has a row");
                        rows.remove(&at);
                        edits.push(Edit::Remove { index });
                    }
                    Change::Update { old, new } => {
                        let was = (sort(&key, &old), key.clone());
                        let from = rows.rank(&was).expect("an updated key has a row");
                        let now = (sort(&key, &new), key);
                        let index = if now == was {
                            from
                        } else {
                            rows.remove(&was);
                            // Its rank with the row out is an index in the
                            // list without it, as a move's `to` is.
                            let Err(to) = rows.rank(&now) else {
                                panic!("two rows for one key");
                            };
                            if to != from {
                                edits.push(Edit::Move { from, to });
                            }
                            to
                        };
                        rows.insert(now.clone(), new.clone());
                        let (sort, key) = now;
                        let value = Row {
                            sort,
                            key,
                            value: new,
                        };
                        edits.push(Edit::Set { index, value });
                    }
                }
            }
            (Leaf(rows), edits)
        })
        .share(b);
    let next = step.map(|(rows, _)| rows).hold(b, Leaf(initial));
    rows_loop.close(b, next);
    let edits = step.map(|(_, edits)| edits).share(b);
    List { rows, edits }
}

/// What a [`listen_list`] listener hears.
pub enum Heard<'a, S, K, V> {
    /// The whole list, once, at registration, in order.
    Snapshot(&'a RankMap<(S, K), V>),
    /// The edits of one transaction, after its commit.
    Edits(&'a [Edit<Row<S, K, V>>]),
}

/// Listens to a list from I/O code: `f` hears the whole list now, then the
/// edits of every transaction that changes it. Nothing runs between the
/// snapshot and the registration, which both happen here, outside any
/// transaction.
pub fn listen_list<S, K, V, F>(rt: &mut Runtime, list: List<S, K, V>, mut f: F) -> Listener
where
    S: Clone + 'static,
    K: Clone + 'static,
    V: Clone + 'static,
    F: FnMut(Heard<'_, S, K, V>) + 'static,
{
    f(Heard::Snapshot(&rt.sample(list.rows).0));
    rt.listen(list.edits, move |edits: Vec<Edit<Row<S, K, V>>>| {
        f(Heard::Edits(&edits))
    })
}
