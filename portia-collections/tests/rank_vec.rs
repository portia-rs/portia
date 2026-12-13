//! `RankVec` against `Vec` as the model: after every operation the same
//! answers, the same values in order, every index's value, and the tree's
//! invariants. As for the rank map, each run goes with nodes of four, for a
//! deep tree, and with the default width.

use portia_collections::rank_vec::RankVec;
use proptest::prelude::*;

/// An edit at a raw position, which [`step`] brings into range of the
/// sequence it's applied to, so every run is all valid edits.
#[derive(Clone, Debug)]
enum Op {
    Insert(usize, u8),
    Remove(usize),
    Set(usize, u8),
}

/// More inserts than removes, so the tree grows deep enough to split and
/// merge at every level, and still shrinks often.
fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (any::<usize>(), any::<u8>()).prop_map(|(i, v)| Op::Insert(i, v)),
        2 => any::<usize>().prop_map(Op::Remove),
        1 => (any::<usize>(), any::<u8>()).prop_map(|(i, v)| Op::Set(i, v)),
    ]
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    prop::collection::vec(op(), 0..400)
}

/// Applies `op` to both and checks they gave the same answer.
fn step<const B: usize>(
    vec: &mut RankVec<u8, B>,
    model: &mut Vec<u8>,
    op: &Op,
) -> Result<(), TestCaseError> {
    match *op {
        Op::Insert(i, v) => {
            let i = i % (model.len() + 1);
            vec.insert(i, v);
            model.insert(i, v);
        }
        Op::Remove(i) if !model.is_empty() => {
            let i = i % model.len();
            prop_assert_eq!(vec.remove(i), model.remove(i));
        }
        Op::Set(i, v) if !model.is_empty() => {
            let i = i % model.len();
            prop_assert_eq!(vec.set(i, v), std::mem::replace(&mut model[i], v));
        }
        Op::Remove(_) | Op::Set(..) => {}
    }
    Ok(())
}

/// Every answer the sequence gives agrees with the model.
fn agrees<const B: usize>(vec: &RankVec<u8, B>, model: &[u8]) -> Result<(), TestCaseError> {
    vec.check();
    prop_assert_eq!(vec.len(), model.len());
    prop_assert!(vec.iter().eq(model.iter()));
    for (i, v) in model.iter().enumerate() {
        prop_assert_eq!(vec.get(i), Some(v));
    }
    prop_assert_eq!(vec.get(model.len()), None);
    Ok(())
}

fn follows_the_model<const B: usize>(ops: &[Op]) -> Result<(), TestCaseError> {
    let mut vec = RankVec::<u8, B>::new();
    let mut model = Vec::new();
    for op in ops {
        step(&mut vec, &mut model, op)?;
        vec.check();
    }
    agrees(&vec, &model)
}

/// Every version kept along the way still holds what it held.
fn keeps_old_versions<const B: usize>(ops: &[Op]) -> Result<(), TestCaseError> {
    let mut vec = RankVec::<u8, B>::new();
    let mut model = Vec::new();
    let mut kept = Vec::new();
    for op in ops {
        kept.push((vec.clone(), model.clone()));
        step(&mut vec, &mut model, op)?;
    }
    for (old, old_model) in &kept {
        agrees(old, old_model)?;
    }
    agrees(&vec, &model)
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

/// Grown by inserts at scattered positions to a tree several levels deep,
/// then emptied by removes at others, with every step valid.
#[test]
fn a_sequence_built_and_emptied_anywhere_ends_empty() {
    let mut vec = RankVec::<u32, 4>::new();
    let mut model = Vec::new();
    for i in 0..2_000u32 {
        let at = (i as usize * 7) % (model.len() + 1);
        vec.insert(at, i);
        model.insert(at, i);
        vec.check();
    }
    assert!(vec.iter().eq(model.iter()));
    for i in 0..2_000usize {
        let at = (i * 13) % model.len();
        assert_eq!(vec.remove(at), model.remove(at));
        vec.check();
    }
    assert!(vec.is_empty());
}

/// Pushing at the front and back only puts every insert at a boundary
/// between children, where the position could go either way.
#[test]
fn inserts_at_both_ends_keep_their_order() {
    let mut vec = RankVec::<u32, 4>::new();
    for i in 0..500u32 {
        if i % 2 == 0 {
            vec.insert(0, i);
        } else {
            vec.insert(vec.len(), i);
        }
        vec.check();
    }
    let evens = (0..500u32).rev().filter(|i| i % 2 == 0);
    let odds = (0..500u32).filter(|i| i % 2 == 1);
    assert!(vec.iter().copied().eq(evens.chain(odds)));
}

#[test]
#[should_panic(expected = "inserting at 4 of 3")]
fn an_insert_past_the_end_panics() {
    let mut vec: RankVec<u8> = [1, 2, 3].into_iter().collect();
    vec.insert(4, 0);
}
