//! `RankMap` against `BTreeMap` as the model: after every operation the
//! same answers, the same entries in order, every key's rank and every
//! index's entry, and the tree's invariants. Each run goes twice: with
//! nodes of four, so a few hundred keys make a deep tree that splits and
//! merges at every level, and with the default width. The diff goes
//! against a merge of the two models in key order.

use std::collections::BTreeMap;

use portia_collections::rank_map::{DiffItem, RankMap};
use proptest::prelude::*;

const KEYS: u16 = 300;

#[derive(Clone, Debug)]
enum Op {
    Insert(u16, u8),
    Remove(u16),
}

/// Inserts and removes in equal measure, so the tree grows, shrinks and
/// grows again, through every split and merge.
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0..KEYS, any::<u8>()).prop_map(|(k, v)| Op::Insert(k, v)),
        (0..KEYS).prop_map(Op::Remove),
    ]
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(op(), 0..400)
}

/// Applies `op` to both and checks they gave the same answer.
fn step<const B: usize>(
    map: &mut RankMap<u16, u8, B>,
    model: &mut BTreeMap<u16, u8>,
    op: &Op,
) -> Result<(), TestCaseError> {
    match *op {
        Op::Insert(k, v) => prop_assert_eq!(map.insert(k, v), model.insert(k, v)),
        Op::Remove(k) => {
            let before = map.clone();
            prop_assert_eq!(map.remove(&k), model.remove(&k));
            if before.get(&k).is_none() {
                prop_assert!(map.ptr_eq(&before), "removing an absent key copied");
            }
        }
    }
    Ok(())
}

/// Every answer the map gives agrees with the model.
fn agrees<const B: usize>(
    map: &RankMap<u16, u8, B>,
    model: &BTreeMap<u16, u8>,
) -> Result<(), TestCaseError> {
    map.check();
    prop_assert_eq!(map.len(), model.len());
    prop_assert!(
        map.iter()
            .map(|(k, v)| (*k, *v))
            .eq(model.iter().map(|(k, v)| (*k, *v)))
    );
    let keys: Vec<u16> = model.keys().copied().collect();
    for k in 0..KEYS {
        prop_assert_eq!(map.rank(&k), keys.binary_search(&k));
        prop_assert_eq!(map.get(&k), model.get(&k));
    }
    for (i, (k, v)) in model.iter().enumerate() {
        prop_assert_eq!(map.select(i), Some((k, v)));
    }
    prop_assert_eq!(map.select(model.len()), None);
    Ok(())
}

fn follows_the_model<const B: usize>(ops: &[Op]) -> Result<(), TestCaseError> {
    let mut map = RankMap::<u16, u8, B>::new();
    let mut model = BTreeMap::new();
    for op in ops {
        step(&mut map, &mut model, op)?;
        map.check();
    }
    agrees(&map, &model)
}

/// Every version kept along the way still holds what it held: an edit
/// copies the nodes it changes and leaves the shared ones alone.
fn keeps_old_versions<const B: usize>(ops: &[Op]) -> Result<(), TestCaseError> {
    let mut map = RankMap::<u16, u8, B>::new();
    let mut model = BTreeMap::new();
    let mut kept = Vec::new();
    for op in ops {
        kept.push((map.clone(), model.clone()));
        step(&mut map, &mut model, op)?;
    }
    for (old, old_model) in &kept {
        agrees(old, old_model)?;
    }
    agrees(&map, &model)
}

proptest! {
    #[test]
    fn a_deep_tree_follows_the_model(ops in ops()) {
        follows_the_model::<4>(&ops)?;
    }

    #[test]
    fn a_wide_tree_follows_the_model(ops in ops()) {
        follows_the_model::<32>(&ops)?;
    }

    #[test]
    fn edits_leave_earlier_versions_as_they_were(ops in prop::collection::vec(op(), 0..120)) {
        keeps_old_versions::<4>(&ops)?;
    }
}

/// Filled in an order that makes a tree several levels deep, then emptied
/// in another, it shrinks back to an empty leaf with every step valid.
#[test]
fn a_tree_emptied_in_any_order_shrinks_back_to_nothing() {
    let mut map = RankMap::<u32, u32, 4>::new();
    for i in 0..2_000u32 {
        map.insert((i * 7) % 2_000, i);
    }
    map.check();
    for i in 0..2_000u32 {
        let k = (i * 13) % 2_000;
        assert!(map.remove(&k).is_some());
        map.check();
    }
    assert!(map.is_empty());
}

#[test]
fn a_hundred_thousand_in_any_order_rank_where_they_sort() {
    let mut map = RankMap::<u32, (), 32>::new();
    // A permutation of 0..100_000: 7919 is prime to it.
    for i in 0..100_000u32 {
        map.insert((i * 7_919) % 100_000, ());
    }
    map.check();
    assert_eq!(map.len(), 100_000);
    for k in (0..100_000).step_by(997) {
        assert_eq!(map.rank(&k), Ok(k as usize));
        assert_eq!(map.select(k as usize), Some((&k, &())));
    }
}

/// A difference as owned values: the key, its value before, its value after.
type Changed = (u16, Option<u8>, Option<u8>);

fn changed(item: DiffItem<'_, u16, u8>) -> Changed {
    match item {
        DiffItem::Add(k, v) => (*k, None, Some(*v)),
        DiffItem::Update { key, old, new } => (*key, Some(*old), Some(*new)),
        DiffItem::Remove(k, v) => (*k, Some(*v), None),
    }
}

/// Every key whose value differs between the two, in key order.
fn model_diff(old: &BTreeMap<u16, u8>, new: &BTreeMap<u16, u8>) -> Vec<Changed> {
    (0..KEYS)
        .map(|k| (k, old.get(&k).copied(), new.get(&k).copied()))
        .filter(|(_, old, new)| old != new)
        .collect()
}

/// Builds a version from `base`, edits a clone of it with `edits`, and
/// diffs the two both ways.
fn diffs_versions<const B: usize>(base: &[Op], edits: &[Op]) -> Result<(), TestCaseError> {
    let mut old = RankMap::<u16, u8, B>::new();
    let mut old_model = BTreeMap::new();
    for op in base {
        step(&mut old, &mut old_model, op)?;
    }
    let mut new = old.clone();
    let mut new_model = old_model.clone();
    for op in edits {
        step(&mut new, &mut new_model, op)?;
    }
    let forward: Vec<Changed> = old.diff(&new).map(changed).collect();
    prop_assert_eq!(forward, model_diff(&old_model, &new_model));
    let back: Vec<Changed> = new.diff(&old).map(changed).collect();
    prop_assert_eq!(back, model_diff(&new_model, &old_model));
    Ok(())
}

proptest! {
    #[test]
    fn a_deep_tree_diffs_against_its_edits(base in ops(), edits in ops()) {
        diffs_versions::<4>(&base, &edits)?;
    }

    #[test]
    fn a_wide_tree_diffs_against_its_edits(base in ops(), edits in ops()) {
        diffs_versions::<32>(&base, &edits)?;
    }

    /// Two maps built apart share nothing, so the diff walks both whole.
    #[test]
    fn maps_built_apart_diff_by_their_entries(a in ops(), b in ops()) {
        let (mut left, mut left_model) = (RankMap::<u16, u8, 4>::new(), BTreeMap::new());
        let (mut right, mut right_model) = (RankMap::<u16, u8, 4>::new(), BTreeMap::new());
        for op in &a {
            step(&mut left, &mut left_model, op)?;
        }
        for op in &b {
            step(&mut right, &mut right_model, op)?;
        }
        let diff: Vec<Changed> = left.diff(&right).map(changed).collect();
        prop_assert_eq!(diff, model_diff(&left_model, &right_model));
    }
}

/// A version made by a few edits diffs against the one it came from by
/// opening the nodes on the edited paths, not the whole tree. The edits
/// update, insert and remove, in a tree of nodes of four, deep enough that
/// a split or merge reaches up several levels. Every node but the root has
/// at least two children, so the paths are at most 17 deep. The same
/// entries built apart are equal but share nothing, so their diff opens
/// every node: the yardstick.
#[test]
fn a_diff_opens_the_edited_paths_not_the_tree() {
    let build = || -> RankMap<u32, u32, 4> { (0..100_000u32).map(|k| (k * 2, k)).collect() };
    let old = build();
    let mut new = old.clone();
    for i in 0..10u32 {
        let k = i * 9_973 * 2;
        new.insert(k, u32::MAX); // an update: no entry holds this
        new.insert(k + 1, 0); // a key between two, so new
        new.remove(&(k + 2));
    }
    let mut edited = old.diff(&new);
    assert_eq!(edited.by_ref().count(), 30);
    let same = build();
    let mut apart = old.diff(&same);
    assert_eq!(apart.by_ref().count(), 0);
    let paths = 30 * 2 * 17;
    assert!(
        edited.opened() <= paths && edited.opened() * 100 < apart.opened(),
        "{} nodes for thirty edits, against {paths} on their paths and {} in the trees",
        edited.opened(),
        apart.opened()
    );
}
