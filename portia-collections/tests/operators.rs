//! `filter` and `map_values`: at every instant each equals the same
//! operation done from scratch on its input's value, and each does work
//! for the changed keys only.

mod support;

use std::cell::Cell as Counter;
use std::rc::Rc;

use imbl::OrdMap;
use portia::Leaf;
use portia::prelude::*;
use portia_collections::keyed::{Map, filter, map_values};
use proptest::prelude::*;
use support::{Key, Val, source};

fn keep(_: &Key, v: &Val) -> bool {
    v.0 % 2 == 0
}

fn shown(k: &Key, v: &Val) -> u16 {
    u16::from(v.0) * 100 + u16::from(v.1) * 10 + u16::from(*k % 10)
}

proptest! {
    #[test]
    fn a_filter_and_a_map_over_it_equal_the_same_done_from_scratch(
        initial in support::initial(),
        run in support::transactions(),
    ) {
        let mut rt = Runtime::local();
        let (edits_in, source, kept, labels) = rt.build(|b| {
            let (edits_in, source) = source(b, initial);
            let kept = filter(b, source, keep);
            let labels = map_values(b, kept, shown);
            (edits_in, source, kept, labels)
        });
        let check = |rt: &Runtime| -> Result<(), TestCaseError> {
            let from_scratch: OrdMap<Key, Val> = rt
                .sample(source)
                .iter()
                .filter(|(k, v)| keep(k, v))
                .map(|(k, v)| (*k, *v))
                .collect();
            prop_assert_eq!(&rt.sample(kept).0, &from_scratch);
            let from_scratch: OrdMap<Key, u16> =
                from_scratch.iter().map(|(k, v)| (*k, shown(k, v))).collect();
            prop_assert_eq!(&rt.sample(labels).0, &from_scratch);
            Ok(())
        };
        check(&rt)?;
        for ops in run {
            rt.send(edits_in, ops);
            check(&rt)?;
        }
    }
}

/// Ten thousand entries and five edits: `keep` runs for the four inserted
/// or updated keys and the map's function for the three keys the filter's
/// result gained or changed, not for every entry.
#[test]
fn the_functions_run_once_per_changed_key_not_per_entry() {
    let keep_calls = Rc::new(Counter::new(0));
    let map_calls = Rc::new(Counter::new(0));
    let mut rt = Runtime::local();
    let (edits_in, labels) = rt.build({
        let (keep_calls, map_calls) = (keep_calls.clone(), map_calls.clone());
        move |b| {
            let (edits, edits_in) = b.input::<Vec<(u32, Option<u32>)>>();
            let initial: OrdMap<u32, u32> = (0..10_000u32).map(|i| (i, i)).collect();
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
            let kept = filter(b, source, move |_, v| {
                keep_calls.set(keep_calls.get() + 1);
                v % 3 != 0
            });
            let labels = map_values(b, kept, move |_, v| {
                map_calls.set(map_calls.get() + 1);
                v * 2
            });
            (edits_in, labels)
        }
    });
    assert_eq!((keep_calls.get(), map_calls.get()), (10_000, 6_666));
    keep_calls.set(0);
    map_calls.set(0);
    rt.send(
        edits_in,
        vec![
            (1, Some(1_001)),       // kept, and its label changes
            (4, Some(3)),           // was kept, now dropped
            (3, Some(7)),           // was dropped, now kept
            (5, None),              // kept, now gone
            (20_000, Some(20_000)), // new, and kept
        ],
    );
    assert_eq!(keep_calls.get(), 4);
    assert_eq!(map_calls.get(), 3);
    let labels = &rt.sample(labels).0;
    assert_eq!(labels.get(&1), Some(&2_002));
    assert_eq!(labels.get(&3), Some(&14));
    assert_eq!(labels.get(&4), None);
    assert_eq!(labels.get(&5), None);
    assert_eq!(labels.get(&20_000), Some(&40_000));
}

/// An instant whose changes all miss the filter's result leaves the result
/// the same structure, not an equal copy, so a diff of it costs nothing.
#[test]
fn changes_the_filter_drops_leave_its_result_shared() {
    let mut rt = Runtime::local();
    let initial: OrdMap<Key, Val> = (0..KEYS_ALL).map(|k| (k, (k % 4, 0))).collect();
    let (edits_in, kept) = rt.build(|b| {
        let (edits_in, source) = source(b, initial);
        (edits_in, filter(b, source, keep))
    });
    let before = rt.sample(kept).0.clone();
    // Key 1 is odd before and after; key 3 is odd and goes.
    rt.send(
        edits_in,
        vec![support::Op::Put(1, (5, 1)), support::Op::Remove(3)],
    );
    assert!(rt.sample(kept).0.ptr_eq(&before));
}

const KEYS_ALL: Key = 200;
