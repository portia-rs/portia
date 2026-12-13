//! `Recorder`: it edits like a `Vec` doing the same, and the edits it
//! records, replayed by a list view's own code on the rows it started
//! from, reach the rows it finished with. The version it started from is
//! left as it was.

mod support;

use portia_collections::positional::{Edit, Recorder};
use portia_collections::rank_vec::RankVec;
use proptest::prelude::*;
use support::apply;

/// An edit at raw positions, which [`step`] brings into range of the rows
/// it's applied to.
#[derive(Clone, Debug)]
enum Op {
    Insert(usize, u8),
    Remove(usize),
    Set(usize, u8),
    Move(usize, usize),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<usize>(), any::<u8>()).prop_map(|(i, v)| Op::Insert(i, v)),
        any::<usize>().prop_map(Op::Remove),
        (any::<usize>(), any::<u8>()).prop_map(|(i, v)| Op::Set(i, v)),
        (any::<usize>(), any::<usize>()).prop_map(|(from, to)| Op::Move(from, to)),
    ]
}

/// Applies `op` to both and checks they gave the same answer.
fn step(recorder: &mut Recorder<u8>, model: &mut Vec<u8>, op: &Op) -> Result<(), TestCaseError> {
    let len = model.len();
    match *op {
        Op::Insert(i, v) => {
            let i = i % (len + 1);
            recorder.insert(i, v);
            model.insert(i, v);
        }
        Op::Remove(i) if len > 0 => {
            prop_assert_eq!(recorder.remove(i % len), model.remove(i % len));
        }
        Op::Set(i, v) if len > 0 => {
            let i = i % len;
            prop_assert_eq!(recorder.set(i, v), std::mem::replace(&mut model[i], v));
        }
        Op::Move(from, to) if len > 0 => {
            // `to` is an index in the rows without the one moving.
            let (from, to) = (from % len, to % len);
            recorder.move_to(from, to);
            let row = model.remove(from);
            model.insert(to, row);
        }
        Op::Remove(_) | Op::Set(..) | Op::Move(..) => {}
    }
    Ok(())
}

proptest! {
    #[test]
    fn the_recorded_edits_replayed_reach_the_rows_it_finished_with(
        initial in prop::collection::vec(any::<u8>(), 0..300),
        ops in prop::collection::vec(op(), 0..60),
    ) {
        let start: RankVec<u8> = initial.iter().copied().collect();
        let mut recorder = Recorder::new(start.clone());
        let mut model = initial.clone();
        for op in &ops {
            step(&mut recorder, &mut model, op)?;
            prop_assert!(recorder.rows().iter().eq(model.iter()));
        }
        let (rows, edits) = recorder.finish();
        rows.check();
        prop_assert!(rows.iter().eq(model.iter()));

        let mut replayed = initial.clone();
        apply(&mut replayed, &edits);
        prop_assert_eq!(replayed, model);

        prop_assert!(start.iter().eq(initial.iter()), "the version it started from changed");
    }
}

/// What recording keeps that diffing two versions can't: a move is one
/// edit, not a remove and an insert.
#[test]
fn a_move_is_recorded_as_a_move() {
    let start: RankVec<char> = "abcd".chars().collect();
    let mut recorder = Recorder::new(start);
    recorder.move_to(0, 3);
    let (rows, edits) = recorder.finish();
    assert!(rows.iter().copied().eq("bcda".chars()));
    assert_eq!(edits, [Edit::Move { from: 0, to: 3 }]);
}

#[test]
fn a_recorder_that_edits_nothing_gives_back_the_version_it_was_given() {
    let start: RankVec<u8> = (0..100).collect();
    let (rows, edits) = Recorder::new(start.clone()).finish();
    assert!(rows.ptr_eq(&start));
    assert!(edits.is_empty());
}
