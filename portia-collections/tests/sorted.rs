//! `sorted_by` and `listen_list`: the rows equal a from-scratch sort of the
//! map at every instant, and a plain `Vec` that starts from the snapshot
//! and applies the edits, the way a list view would, equals the rows after
//! each transaction. The `Vec` applies the edits with its own code, so a
//! wrong index fails here even if the rank map agrees with itself.

mod support;

use std::cell::{Cell as Counter, RefCell};
use std::rc::Rc;

use imbl::OrdMap;
use portia::Leaf;
use portia::prelude::*;
use portia_collections::keyed::{Map, filter};
use portia_collections::positional::{Edit, Heard, List, Row, listen_list, sorted_by};
use portia_collections::rank_map::RankMap;
use proptest::prelude::*;
use support::{Key, Op, Val, recorder, source};

type SortedRow = Row<u8, Key, Val>;

/// The edit batches a listener heard, one per transaction.
type EditLog = Rc<RefCell<Vec<Vec<Edit<SortedRow>>>>>;

fn by_field(_: &Key, v: &Val) -> u8 {
    v.0
}

fn sorted_from_scratch(map: &OrdMap<Key, Val>) -> Vec<SortedRow> {
    let mut rows: Vec<SortedRow> = map
        .iter()
        .map(|(k, v)| Row {
            sort: v.0,
            key: *k,
            value: *v,
        })
        .collect();
    rows.sort_by_key(|r| (r.sort, r.key));
    rows
}

/// The rows of a sorted list, in order.
fn rows_of(rows: &RankMap<(u8, Key), Val>) -> Vec<SortedRow> {
    rows.iter()
        .map(|(&(sort, key), &value)| Row { sort, key, value })
        .collect()
}

/// The list view's side: its own rows, edited by index.
fn apply(rows: &mut Vec<SortedRow>, edits: &[Edit<SortedRow>]) {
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

/// A list view's model of `list`, kept by `listen_list`.
fn view(rt: &mut Runtime, list: List<u8, Key, Val>) -> Rc<RefCell<Vec<SortedRow>>> {
    let model = Rc::new(RefCell::new(Vec::new()));
    let rows = model.clone();
    listen_list(rt, list, move |heard| match heard {
        Heard::Snapshot(snapshot) => *rows.borrow_mut() = rows_of(snapshot),
        Heard::Edits(edits) => apply(&mut rows.borrow_mut(), edits),
    })
    .keep();
    model
}

proptest! {
    /// A sorted view of the source and one of a filter of it.
    #[test]
    fn the_rows_are_the_sorted_map_and_the_edits_rebuild_them(
        initial in support::initial(),
        run in support::transactions(),
    ) {
        let mut rt = Runtime::local();
        let (edits_in, source, kept, all, even) = rt.build(|b| {
            let (edits_in, source) = source(b, initial);
            let kept = filter(b, source, |_, v: &Val| v.0 % 2 == 0);
            let all = sorted_by(b, source, by_field);
            let even = sorted_by(b, kept, by_field);
            (edits_in, source, kept, all, even)
        });
        let all_view = view(&mut rt, all);
        let even_view = view(&mut rt, even);
        let check = |rt: &Runtime| -> Result<(), TestCaseError> {
            for (list, input, model) in [(all, source, &all_view), (even, kept, &even_view)] {
                let rows = rows_of(&rt.sample(list.rows).0);
                prop_assert_eq!(&rows, &sorted_from_scratch(&rt.sample(input).0));
                prop_assert_eq!(&rows, &*model.borrow());
            }
            Ok(())
        };
        check(&rt)?;
        for ops in run {
            rt.send(edits_in, ops);
            check(&rt)?;
        }
    }
}

fn three_rows() -> (Runtime, Input<Vec<Op>>, EditLog) {
    let mut rt = Runtime::local();
    let (edits_in, list) = rt.build(|b| {
        let initial: OrdMap<Key, Val> = [(1, (0, 0)), (2, (1, 0)), (3, (2, 0))]
            .into_iter()
            .collect();
        let (edits_in, source) = source(b, initial);
        (edits_in, sorted_by(b, source, by_field))
    });
    let (log, on) = recorder();
    rt.listen(list.edits, on).keep();
    (rt, edits_in, log)
}

/// The keys say the row is the same row, so a new sort field moves it.
#[test]
fn a_new_sort_field_moves_the_row_and_sets_it() {
    let (mut rt, edits_in, log) = three_rows();
    rt.send(edits_in, vec![Op::Put(1, (5, 9))]);
    let row = Row {
        sort: 5,
        key: 1,
        value: (5, 9),
    };
    assert_eq!(
        *log.borrow(),
        [vec![
            Edit::Move { from: 0, to: 2 },
            Edit::Set {
                index: 2,
                value: row
            }
        ]]
    );
}

#[test]
fn a_change_that_keeps_the_row_s_place_is_a_set() {
    let (mut rt, edits_in, log) = three_rows();
    // A new payload, and a new sort field that still sorts between 1 and 3.
    rt.send(edits_in, vec![Op::Put(2, (1, 7)), Op::Put(3, (1, 0))]);
    assert_eq!(
        *log.borrow(),
        [vec![
            Edit::Set {
                index: 1,
                value: Row {
                    sort: 1,
                    key: 2,
                    value: (1, 7)
                }
            },
            Edit::Set {
                index: 2,
                value: Row {
                    sort: 1,
                    key: 3,
                    value: (1, 0)
                }
            },
        ]]
    );
}

/// Ten thousand rows and four edits: the sort key is computed once for
/// each inserted or removed key and twice for each updated one.
#[test]
fn the_sort_key_runs_per_changed_key_not_per_row() {
    let calls = Rc::new(Counter::new(0));
    let mut rt = Runtime::local();
    let (edits_in, list) = rt.build({
        let calls = calls.clone();
        move |b| {
            let (edits, edits_in) = b.input::<Vec<(u32, Option<u32>)>>();
            let initial: OrdMap<u32, u32> = (0..10_000u32).map(|i| (i, i % 97)).collect();
            let source = edits.accumulate(b, Leaf(initial), |edits, m: &Map<u32, u32>| {
                let mut m = m.0.clone();
                for (k, v) in edits {
                    match v {
                        Some(v) => m.insert(k, v),
                        None => m.remove(&k),
                    };
                }
                Leaf(m)
            });
            let list = sorted_by(b, source, move |_, v: &u32| {
                calls.set(calls.get() + 1);
                *v
            });
            (edits_in, list)
        }
    });
    assert_eq!(calls.get(), 10_000);
    calls.set(0);
    rt.send(
        edits_in,
        vec![
            (1, Some(50)),     // updated, and it moves
            (2, Some(2)),      // updated to the same value: no change
            (3, Some(3_000)),  // updated, and it moves to the end
            (4, None),         // removed
            (20_000, Some(0)), // inserted
        ],
    );
    assert_eq!(calls.get(), 2 + 2 + 1 + 1);
    let rows = &rt.sample(list.rows).0;
    assert_eq!(rows.len(), 10_000);
    assert_eq!(
        rows.select(rows.len() - 1).map(|((_, key), _)| *key),
        Some(3)
    );
}
