//! `changes` and `listen_collection`: the diff of each instant, and a view
//! that starts from a snapshot and folds them, follows the map with
//! nothing missed and nothing applied twice. `apply` panics on a change
//! that doesn't fit, so a doubled or misaligned change fails loudly.

mod support;

use imbl::OrdMap;
use portia::prelude::*;
use portia::{Anchored, Leaf};
use portia_collections::keyed::{Change, Heard, Map, apply, changes, listen_collection};
use proptest::prelude::*;
use support::{Key, Op, Val, recorder, source};

fn map(entries: &[(Key, Val)]) -> OrdMap<Key, Val> {
    entries.iter().copied().collect()
}

#[test]
fn each_changed_key_appears_once_with_its_net_change() {
    let mut rt = Runtime::local();
    let (edits_in, heard) = rt.build(|b| {
        let (edits_in, source) = source(b, map(&[(1, (0, 0)), (3, (0, 0))]));
        (edits_in, changes(b, source))
    });
    let (log, on) = recorder();
    rt.listen(heard, on).keep();
    rt.send(
        edits_in,
        vec![
            Op::Put(1, (1, 0)),
            Op::Put(2, (5, 5)),
            Op::Put(1, (2, 0)),
            Op::Remove(3),
        ],
    );
    assert_eq!(
        *log.borrow(),
        [vec![
            (
                1,
                Change::Update {
                    old: (0, 0),
                    new: (2, 0)
                }
            ),
            (2, Change::Insert((5, 5))),
            (3, Change::Remove((0, 0))),
        ]]
    );
}

/// Relative to the value before the instant, an insert and a remove of a
/// new key are nothing, and so is putting back the value a key had.
#[test]
fn an_edit_that_nets_to_nothing_fires_no_change() {
    let mut rt = Runtime::local();
    let (edits_in, source, heard) = rt.build(|b| {
        let (edits_in, source) = source(b, map(&[(1, (0, 0))]));
        (edits_in, source, changes(b, source))
    });
    let (log, on) = recorder();
    rt.listen(heard, on).keep();
    let (steps, mut on_step) = recorder();
    rt.listen_steps(source, move |_: &Map<Key, Val>| on_step(()))
        .keep();
    rt.send(edits_in, vec![Op::Put(2, (1, 1)), Op::Remove(2)]);
    rt.send(edits_in, vec![Op::Put(1, (0, 0))]);
    rt.send(edits_in, vec![]);
    assert_eq!(steps.borrow().len(), 3, "the source stepped each time");
    assert!(log.borrow().is_empty());
}

/// The alignment claim, in the graph: a view built in the middle of the
/// transaction that changes the map samples the value before it and hears
/// that transaction's change, so it starts out equal to the map and stays
/// equal.
#[test]
fn a_view_built_in_the_instant_the_map_changes_hears_that_change_once() {
    let mut rt = Runtime::local();
    let (edits_in, open_in, source, mirrors) = rt.build(|b| {
        let (edits_in, source) = source(b, map(&[(1, (0, 0)), (2, (0, 0))]));
        let (open, open_in) = b.input::<()>();
        let mirrors = open.construct(b, move |b, ()| {
            let start = source.sample(b).clone();
            let mirror = changes(b, source).accumulate(b, start, |d, m: &Map<Key, Val>| {
                let mut m = m.0.clone();
                apply(&mut m, &d);
                Leaf(m)
            });
            b.anchor(mirror)
        });
        b.depends(&mirrors, &[&source]);
        (edits_in, open_in, source, mirrors)
    });
    let (made, on) = recorder::<Anchored<Cell<Map<Key, Val>>>>();
    rt.listen(mirrors, on).keep();
    rt.transaction(|tx| {
        tx.send(open_in, ());
        tx.send(edits_in, vec![Op::Put(3, (1, 1)), Op::Remove(1)]);
    });
    let mirror = *made.borrow()[0];
    assert_eq!(rt.sample(mirror), rt.sample(source));
    rt.send(edits_in, vec![Op::Put(2, (4, 4))]);
    assert_eq!(rt.sample(mirror), rt.sample(source));
}

proptest! {
    /// From I/O code: the first sample, with every change applied in
    /// order, is the map after each transaction.
    #[test]
    fn the_changes_folded_over_the_first_sample_follow_the_map(
        initial in support::initial(),
        run in support::transactions(),
    ) {
        let mut rt = Runtime::local();
        let (edits_in, source, heard) = rt.build(|b| {
            let (edits_in, source) = source(b, initial);
            (edits_in, source, changes(b, source))
        });
        let (log, on) = recorder();
        rt.listen(heard, on).keep();
        let mut model = rt.sample(source).0.clone();
        for ops in run {
            rt.send(edits_in, ops);
            for d in log.borrow_mut().drain(..) {
                apply(&mut model, &d);
            }
            prop_assert_eq!(&model, &rt.sample(source).0);
        }
    }

    /// `listen_collection` registered at any point hears a snapshot of the
    /// map then, and changes that, folded over it, give the map after each
    /// transaction.
    #[test]
    fn listen_collection_hears_a_snapshot_then_changes_that_follow_the_map(
        initial in support::initial(),
        run in support::transactions(),
        split in 0..20usize,
    ) {
        let mut rt = Runtime::local();
        let (edits_in, source) = rt.build(|b| source(b, initial));
        let split = split.min(run.len());
        for ops in &run[..split] {
            rt.send(edits_in, ops.clone());
        }
        let (log, mut on) = recorder::<Result<OrdMap<Key, Val>, Vec<(Key, Change<Val>)>>>();
        listen_collection(&mut rt, source, move |heard| {
            on(match heard {
                Heard::Snapshot(m) => Ok(m.clone()),
                Heard::Changes(d) => Err(d.clone()),
            })
        })
        .keep();
        let mut model = match log.borrow_mut().pop() {
            Some(Ok(snapshot)) => snapshot,
            other => panic!("expected only a snapshot at registration, heard {other:?}"),
        };
        prop_assert_eq!(&model, &rt.sample(source).0);
        for ops in &run[split..] {
            rt.send(edits_in, ops.clone());
            for heard in log.borrow_mut().drain(..) {
                match heard {
                    Err(d) => {
                        prop_assert!(!d.is_empty(), "an empty change is never heard");
                        apply(&mut model, &d);
                    }
                    Ok(_) => prop_assert!(false, "a second snapshot"),
                }
            }
            prop_assert_eq!(&model, &rt.sample(source).0);
        }
    }
}
