//! Generational prototype: what a minor collection must keep, and what it
//! frees. An old node can name a young one only through its value, since
//! `depends` refuses a younger token, so the one case to keep is a value:
//! a cell's, or a scan's state.
//! Each runtime collects after every unit, so a minor collection runs after
//! each send; a debug build also checks each one against a full mark and
//! panics if it frees a node that marking reaches.

use portia::{Builder, CollectionPolicy, Runtime, Source};

fn generational() -> Runtime {
    let mut graph = Runtime::local();
    graph.set_collection_policy(CollectionPolicy::Generational);
    graph.set_collect_after_every_unit(true);
    graph
}

/// An old hold steps to a value naming a young node, which nothing else
/// reaches: the hold fired, so it's remembered, and the minor collection
/// after the send keeps what it names. No switch reads the hold, since a
/// switch's move would remember the new screen on its own.
#[test]
fn an_old_hold_keeps_the_young_node_its_new_value_names() {
    let mut graph = generational();
    let (show_in, current) = graph.build(|b| {
        let (show, show_in) = b.input::<u32>();
        let blank = b.constant(0u32);
        let current = show.construct(b, |b, n| b.constant(n)).hold(b, blank);
        (show_in, current)
    });
    for n in 1..=5 {
        graph.send(show_in, n);
        let screen = *graph.sample(current);
        assert_eq!(*graph.sample(screen), n);
    }
}

/// An old scan keeps the latest screen in its state, and emits the one
/// before: nothing but the state reaches the latest. A scan's state lives
/// in its program and changes when it fires, with no commit, so the scan
/// must be remembered as a hold is.
#[test]
fn an_old_scan_keeps_the_young_node_its_state_names() {
    let mut graph = generational();
    let (show_in, previous) = graph.build(|b| {
        let (show, show_in) = b.input::<u32>();
        let screens = show.construct(b, |b, n| b.constant(n));
        let blank = b.constant(0u32);
        let previous = screens
            .scan(b, blank, |screen, before| (*before, screen))
            .hold(b, blank)
            .switch_cell(b);
        (show_in, previous)
    });
    for n in 1..=5 {
        graph.send(show_in, n);
        assert_eq!(*graph.sample(previous), n - 1);
    }
}

/// A replaced screen is young garbage, and the minor collection after the
/// next send frees it, so the live count stays at the graph plus one
/// screen. The blank was promoted by the full collection after the build,
/// so once replaced it's old garbage, which waits for a full collection.
#[test]
fn a_minor_collection_frees_young_garbage_and_leaves_old() {
    let mut graph = generational();
    let (show_in, current) = graph.build(|b| {
        let (show, show_in) = b.input::<u32>();
        let blank = b.constant(0u32);
        let current = show
            .construct(b, |b, n| b.constant(n).map_cell(b, |v| v + 1))
            .hold(b, blank)
            .switch_cell(b);
        (show_in, current)
    });
    let base = graph.live_nodes();
    graph.send(show_in, 1);
    let one_screen = graph.live_nodes();
    for n in 2..10 {
        graph.send(show_in, n);
        assert_eq!(*graph.sample(current), n + 1);
        assert_eq!(graph.live_nodes(), one_screen, "after screen {n}");
    }
    graph.collect_garbage();
    assert!(graph.live_nodes() < one_screen, "the blank was old garbage");
    assert!(graph.live_nodes() > base, "one screen is live");
}
