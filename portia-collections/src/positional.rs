//! Positional lists: a cell holding a persistent vector, and the edits
//! that turned its last version into this one, made together and carried
//! on one stream so they can't disagree.
//!
//! Diffing two versions of a sequence can't tell a move from a remove and
//! an insert, and an index shift touches everything after it, so here the
//! edits are recorded as they're made instead. That's the opt-in path: a
//! [`Recorder`] edits a vector and keeps what it did.

use imbl::Vector;
use portia::prelude::*;
use portia::{Leaf, Listener, Tracer};

use crate::keyed::{Change, Map, changes};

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

/// A positional list's value: a persistent vector, wrapped so it can live
/// in a cell. It holds no tokens.
pub type Rows<T> = Leaf<Vector<T>>;

/// A positional list in the graph: its rows, and the edits of each instant
/// they change in. Both come from one stream event, so after each
/// instant, the rows before it with the instant's edits applied are the
/// rows after it.
pub struct List<T> {
    pub rows: Cell<Rows<T>>,
    pub edits: Shared<Vec<Edit<T>>>,
}

impl<T> Clone for List<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for List<T> {}

impl<T> Trace for List<T> {
    fn trace(&self, tracer: &mut Tracer) {
        self.rows.trace(tracer);
        self.edits.trace(tracer);
    }
}

/// Where the row for `(sort, key)` is, or where it would go.
fn position<S: Ord, K: Ord, V>(
    rows: &Vector<Row<S, K, V>>,
    sort: &S,
    key: &K,
) -> Result<usize, usize> {
    rows.binary_search_by(|row| (&row.sort, &row.key).cmp(&(sort, key)))
}

/// The map as a list sorted by `sort`, with the edits of each instant.
///
/// The keyed changes say which row is which, so a value whose sort key
/// changes is a [`Edit::Move`] and a [`Edit::Set`], not a remove and an
/// insert: the identity diffing loses for sequences, keys keep. `sort`
/// runs once for each inserted or removed key and twice for each updated
/// one, and each edit finds its row by binary search.
pub fn sorted_by<K, V, S, F>(
    b: &mut BuildContext,
    map: Cell<Map<K, V>>,
    sort: F,
) -> List<Row<S, K, V>>
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
    S: Ord + Clone + 'static,
    F: Fn(&K, &V) -> S + 'static,
{
    let mut initial: Vec<Row<S, K, V>> = map
        .sample(b)
        .iter()
        .map(|(k, v)| Row {
            sort: sort(k, v),
            key: k.clone(),
            value: v.clone(),
        })
        .collect();
    initial.sort_by(|a, b| (&a.sort, &a.key).cmp(&(&b.sort, &b.key)));
    let initial: Vector<Row<S, K, V>> = initial.into_iter().collect();

    let (rows, rows_loop) = b.cell_loop::<Rows<Row<S, K, V>>>();
    let step = changes(b, map)
        .snapshot(rows, move |changes, before: &Rows<Row<S, K, V>>| {
            let mut rec = Recorder::new(before.0.clone());
            for (key, change) in changes {
                match change {
                    Change::Insert(value) => {
                        let s = sort(&key, &value);
                        let Err(at) = position(rec.rows(), &s, &key) else {
                            panic!("an inserted key already has a row");
                        };
                        rec.insert(
                            at,
                            Row {
                                sort: s,
                                key,
                                value,
                            },
                        );
                    }
                    Change::Remove(old) => {
                        let at = position(rec.rows(), &sort(&key, &old), &key)
                            .expect("a removed key has a row");
                        rec.remove(at);
                    }
                    Change::Update { old, new } => {
                        let from = position(rec.rows(), &sort(&key, &old), &key)
                            .expect("an updated key has a row");
                        let s = sort(&key, &new);
                        let to = match position(rec.rows(), &s, &key) {
                            Ok(at) => at,
                            // An index in the list with the row still in it.
                            Err(at) if at > from => at - 1,
                            Err(at) => at,
                        };
                        if to != from {
                            rec.move_to(from, to);
                        }
                        let row = Row {
                            sort: s,
                            key,
                            value: new,
                        };
                        rec.set(to, row);
                    }
                }
            }
            rec.finish()
        })
        .share(b);
    let next = step.map(|(rows, _)| Leaf(rows)).hold(b, Leaf(initial));
    rows_loop.close(b, next);
    let edits = step.map(|(_, edits)| edits).share(b);
    List { rows, edits }
}

/// What a [`listen_list`] listener hears.
pub enum Heard<'a, T> {
    /// The whole list, once, at registration.
    Snapshot(&'a Vector<T>),
    /// The edits of one transaction, after its commit.
    Edits(&'a [Edit<T>]),
}

/// Listens to a list from I/O code: `f` hears the whole list now, then the
/// edits of every transaction that changes it. Nothing runs between the
/// snapshot and the registration, which both happen here, outside any
/// transaction.
pub fn listen_list<T, F>(rt: &mut Runtime, list: List<T>, mut f: F) -> Listener
where
    T: Clone + 'static,
    F: FnMut(Heard<'_, T>) + 'static,
{
    f(Heard::Snapshot(&rt.sample(list.rows).0));
    rt.listen(list.edits, move |edits: Vec<Edit<T>>| {
        f(Heard::Edits(&edits))
    })
}
