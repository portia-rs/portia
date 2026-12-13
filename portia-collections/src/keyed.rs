//! Keyed collections: a cell holding a persistent ordered map, and the
//! changes between its versions.

use imbl::OrdMap;
use imbl::ordmap::DiffItem;
use portia::prelude::*;
use portia::{Leaf, Listener};

/// A keyed collection's value: a persistent ordered map, wrapped so it can
/// live in a cell. It holds no tokens.
pub type Map<K, V> = Leaf<OrdMap<K, V>>;

/// What happened to one key between two versions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change<V> {
    /// The key is new, with this value.
    Insert(V),
    /// The key's value changed.
    Update {
        /// The value before.
        old: V,
        /// The value after.
        new: V,
    },
    /// The key is gone. This was its value.
    Remove(V),
}

/// The net changes between two versions, in key order, each key at most
/// once. Applying them to the older version gives the newer one.
pub type Diff<K, V> = Vec<(K, Change<V>)>;

/// The changes that turn `old` into `new`.
///
/// It skips the subtrees the two maps share, so when `new` was made by
/// editing `old` it costs about what the edits did.
pub fn diff<K, V>(old: &OrdMap<K, V>, new: &OrdMap<K, V>) -> Diff<K, V>
where
    K: Ord + Clone,
    V: PartialEq + Clone,
{
    old.diff(new)
        .map(|item| match item {
            DiffItem::Add(k, v) => (k.clone(), Change::Insert(v.clone())),
            DiffItem::Update {
                old: (k, old),
                new: (_, new),
            } => (
                k.clone(),
                Change::Update {
                    old: old.clone(),
                    new: new.clone(),
                },
            ),
            DiffItem::Remove(k, v) => (k.clone(), Change::Remove(v.clone())),
        })
        .collect()
}

/// Applies `changes` to `map` in place.
///
/// It checks each change against the map: an insert needs the key absent,
/// and an update or a remove needs the key's value to be the change's old
/// one. Applying a diff to anything but the version it was taken from, or
/// applying it twice, panics, where a lenient apply would quietly give a
/// map that looks right.
pub fn apply<K, V>(map: &mut OrdMap<K, V>, changes: &[(K, Change<V>)])
where
    K: Ord + Clone,
    V: PartialEq + Clone,
{
    for (k, change) in changes {
        let fits = match (map.get(k), change) {
            (None, Change::Insert(_)) => true,
            (Some(now), Change::Update { old, .. } | Change::Remove(old)) => now == old,
            _ => false,
        };
        assert!(fits, "a change that doesn't fit the map it's applied to");
        match change {
            Change::Insert(v) | Change::Update { new: v, .. } => {
                map.insert(k.clone(), v.clone());
            }
            Change::Remove(_) => {
                map.remove(k);
            }
        }
    }
}

/// A stream of the map's changes: in each instant the map steps in, the
/// diff from its value before the instant to its value after it. It
/// doesn't fire for a step to an equal value.
///
/// It reads the cell the way [`Cell::calm`] does, so it depends only on
/// what the cell holds, never on how it was built. A view started from a
/// `sample` of the map, which reads the value before the instant, and fed
/// this stream, which carries the instant's change, misses nothing and
/// applies nothing twice, even when it is built in the instant the map
/// steps in.
pub fn changes<K, V>(b: &mut BuildContext, map: Cell<Map<K, V>>) -> Stream<Diff<K, V>>
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
{
    map.steps(b)
        .snapshot(map, |now: Map<K, V>, before: &Map<K, V>| diff(before, &now))
        .filter(|d: &Diff<K, V>| !d.is_empty())
        .node(b)
}

/// What a [`listen_collection`] listener hears.
pub enum Heard<'a, K, V> {
    /// The whole map, once, at registration.
    Snapshot(&'a OrdMap<K, V>),
    /// The changes of one transaction, after its commit.
    Changes(&'a Diff<K, V>),
}

/// Listens to a keyed collection from I/O code: `f` hears the whole map
/// now, then the changes of every transaction that changes it.
///
/// It is [`Runtime::listen_cell`] with the last value kept and diffed, so
/// the snapshot and the changes line up: applying every change in order
/// to the snapshot gives the map's value after each transaction.
pub fn listen_collection<K, V, F>(rt: &mut Runtime, map: Cell<Map<K, V>>, mut f: F) -> Listener
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
    F: FnMut(Heard<'_, K, V>) + 'static,
{
    let mut last: Option<OrdMap<K, V>> = None;
    rt.listen_cell(map, move |now: &Map<K, V>| {
        match &last {
            None => f(Heard::Snapshot(now)),
            Some(before) => {
                let changes = diff(before, now);
                if !changes.is_empty() {
                    f(Heard::Changes(&changes));
                }
            }
        }
        last = Some(now.0.clone());
    })
}

/// The entries `keep` accepts.
///
/// It is an `accumulate` over [`changes`], so `keep` runs once for each
/// key that was inserted or updated in the instant, never over the whole
/// map, and the result is made by editing its own previous value, so it
/// shares structure with it and the next diff of it is cheap too. When an
/// instant's changes all miss the result, it steps to its previous value,
/// unchanged and shared, and a `changes` of it fires nothing.
pub fn filter<K, V, P>(b: &mut BuildContext, map: Cell<Map<K, V>>, keep: P) -> Cell<Map<K, V>>
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
    P: Fn(&K, &V) -> bool + 'static,
{
    let initial: OrdMap<K, V> = map
        .sample(b)
        .iter()
        .filter(|(k, v)| keep(k, v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    changes(b, map).accumulate(b, Leaf(initial), move |changes, out: &Map<K, V>| {
        let mut out = out.0.clone();
        for (k, change) in changes {
            match change {
                Change::Insert(v) | Change::Update { new: v, .. } if keep(&k, &v) => {
                    out.insert(k, v);
                }
                // Removing only what's there keeps an untouched result shared.
                _ if out.contains_key(&k) => {
                    out.remove(&k);
                }
                _ => {}
            }
        }
        Leaf(out)
    })
}

/// Each value through `f`, keyed as before. `f` runs once for each key
/// inserted or updated in the instant, as [`filter`]'s `keep` does.
pub fn map_values<K, V, W, F>(b: &mut BuildContext, map: Cell<Map<K, V>>, f: F) -> Cell<Map<K, W>>
where
    K: Ord + Clone + 'static,
    V: PartialEq + Clone + 'static,
    W: Clone + 'static,
    F: Fn(&K, &V) -> W + 'static,
{
    let initial: OrdMap<K, W> = map
        .sample(b)
        .iter()
        .map(|(k, v)| (k.clone(), f(k, v)))
        .collect();
    changes(b, map).accumulate(b, Leaf(initial), move |changes, out: &Map<K, W>| {
        let mut out = out.0.clone();
        for (k, change) in changes {
            match change {
                Change::Insert(v) | Change::Update { new: v, .. } => {
                    let w = f(&k, &v);
                    out.insert(k, w);
                }
                Change::Remove(_) => {
                    out.remove(&k);
                }
            }
        }
        Leaf(out)
    })
}
