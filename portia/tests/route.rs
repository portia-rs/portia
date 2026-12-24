//! The laws of a router: a dispatch of one stream to many consumers by a
//! key each event carries, the dual of `switch_stream`, which picks one
//! source for one consumer.
//!
//! They're checked through minted keys, a counter over [`Router`] that hands
//! out a key nobody else holds, since that's what gives each key one
//! consumer. `tests/router.rs` checks keys the caller chooses.
//!
//! The laws, for random runs of opens, sends and drops:
//!
//! 1. A select carries exactly what a plain filter on its key, built at the
//!    same moment, carries. That includes a select built in a `construct`,
//!    which takes the event that triggered the construct when the event
//!    carries its key, as everything built at t does.
//! 2. Each event reaches only its own key's select. An event whose key's
//!    select is gone, or whose key was never minted, reaches none.
//! 3. A dropped select is collected, and the router keeps nothing of it.
//! 4. None of this depends on the order nodes evaluate in (RFD 1).
//!
//! Every case runs under the plain order and five shuffle seeds.

use std::cell::{Cell as StdCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use proptest::prelude::*;

use portia::Router;
use portia::prelude::*;

/// The plain order, then seeds for RFD 1's order shuffle.
const SEEDS: [Option<u64>; 6] = [None, Some(0), Some(1), Some(7), Some(42), Some(1 << 40)];

/// A key that was minted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Trace)]
struct Key(u64);

/// Minted keys, as a layer over a router.
struct Minted<A> {
    router: Router<Key, Rc<A>>,
    /// Minting names a consumer; no cell depends on it.
    next: Rc<StdCell<u64>>,
}

impl<A: 'static> Minted<A> {
    fn new(
        b: &mut BuildContext,
        source: Shared<Rc<A>>,
        key: impl Fn(&A) -> Option<Key> + 'static,
    ) -> Self {
        Minted {
            router: Router::new(b, source, move |a, keys| keys.extend(key(a))),
            next: Rc::default(),
        }
    }

    fn select_fresh(&self, b: &mut BuildContext) -> (Key, Stream<Rc<A>>) {
        let k = Key(self.next.get());
        self.next.set(k.0 + 1);
        (k, self.router.select(b, k))
    }
}

#[derive(Debug, Trace)]
enum Event {
    /// Opens a consumer: the construct it triggers mints a key and selects
    /// it. The event is addressed to the key it mints, which the test
    /// predicts, since minting counts up, so the new select must take it.
    Open(Key, u32),
    /// A payload for a key.
    To(Key, u32),
}

/// A driver step. The indices pick among the live or the dropped keys,
/// modulo how many there are.
#[derive(Clone, Copy, Debug)]
enum Step {
    Open,
    ToLive(usize),
    ToDropped(usize),
    ToNeverMinted,
    Drop(usize),
    Collect,
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    prop::collection::vec(
        prop_oneof![
            2 => Just(Step::Open),
            4 => any::<usize>().prop_map(Step::ToLive),
            1 => any::<usize>().prop_map(Step::ToDropped),
            1 => Just(Step::ToNeverMinted),
            1 => any::<usize>().prop_map(Step::Drop),
            1 => Just(Step::Collect),
        ],
        0..64,
    )
}

/// What an open built: its key, the log of its select, and the log of the
/// filter beside it.
type Opened = Anchored<(Key, Cell<Vec<u32>>, Cell<Vec<u32>>)>;

/// What one run observed.
#[derive(Debug, PartialEq)]
struct Outcome {
    /// Each key's select log and filter log, read when it was dropped or
    /// at the end.
    logs: BTreeMap<Key, (Vec<u32>, Vec<u32>)>,
    /// The payloads sent to each key while its select was live, in order.
    expected: BTreeMap<Key, Vec<u32>>,
    /// Live nodes before the first open, and after dropping every select
    /// and collecting.
    nodes: (usize, usize),
}

fn run(steps: &[Step], seed: Option<u64>) -> Outcome {
    let mut graph = Runtime::local();
    graph.set_shuffle_seed(seed);
    let (events_in, opens) = graph.build(|b| {
        let (events, events_in) = b.input::<Rc<Event>>();
        let events = events.share(b);
        let minted = Minted::new(b, events, |e: &Event| match e {
            Event::Open(k, _) | Event::To(k, _) => Some(*k),
        });
        let beside = events;
        let router = minted.router;
        let opens = events.construct(b, move |b, e| {
            let Event::Open(..) = *e else { return None };
            let (k, selected) = minted.select_fresh(b);
            let filtered = beside
                .filter(move |a| matches!(**a, Event::Open(j, _) | Event::To(j, _) if j == k))
                .node(b);
            let selected = log(b, selected);
            let filtered = log(b, filtered);
            Some(b.anchor((k, selected, filtered)))
        });
        b.depends(&opens, &[&router, &beside]);
        (events_in, opens)
    });
    let opened: Rc<RefCell<Vec<Opened>>> = Rc::default();
    let sink = opened.clone();
    graph
        .listen(opens, move |o| sink.borrow_mut().extend(o))
        .keep();

    graph.collect_garbage();
    let before = graph.live_nodes();
    let mut live: Vec<Opened> = Vec::new();
    let mut dropped: Vec<Key> = Vec::new();
    let mut logs = BTreeMap::new();
    let mut expected: BTreeMap<Key, Vec<u32>> = BTreeMap::new();
    let mut minted = 0;
    let read = |graph: &Runtime, o: &Opened| {
        let (k, selected, filtered) = **o;
        let logs = (
            graph.sample(selected).clone(),
            graph.sample(filtered).clone(),
        );
        (k, logs)
    };

    for (payload, step) in (0..).zip(steps) {
        match *step {
            Step::Open => {
                let k = Key(minted);
                minted += 1;
                graph.send(events_in, Rc::new(Event::Open(k, payload)));
                let o = opened.borrow_mut().pop().expect("an open builds");
                assert_eq!(o.0, k, "minting counts up from 0");
                expected.entry(k).or_default().push(payload);
                live.push(o);
            }
            Step::ToLive(i) if !live.is_empty() => {
                let k = live[i % live.len()].0;
                graph.send(events_in, Rc::new(Event::To(k, payload)));
                expected.entry(k).or_default().push(payload);
            }
            Step::ToDropped(i) if !dropped.is_empty() => {
                let k = dropped[i % dropped.len()];
                graph.send(events_in, Rc::new(Event::To(k, payload)));
            }
            Step::ToNeverMinted => {
                graph.send(events_in, Rc::new(Event::To(Key(u64::MAX), payload)));
            }
            Step::Drop(i) if !live.is_empty() => {
                let o = live.remove(i % live.len());
                let (k, l) = read(&graph, &o);
                logs.insert(k, l);
                dropped.push(k);
            }
            Step::Collect => graph.collect_garbage(),
            _ => {}
        }
    }
    for o in live.drain(..) {
        let (k, l) = read(&graph, &o);
        logs.insert(k, l);
    }
    graph.collect_garbage();
    Outcome {
        logs,
        expected,
        nodes: (before, graph.live_nodes()),
    }
}

/// A cell that logs a select's payloads.
fn log(b: &mut BuildContext, s: Stream<Rc<Event>>) -> Cell<Vec<u32>> {
    s.map(|e| match *e {
        Event::Open(_, v) | Event::To(_, v) => v,
    })
    .accumulate(b, Vec::new(), |v, log: &Vec<u32>| {
        let mut log = log.clone();
        log.push(v);
        log
    })
}

proptest! {
    #[test]
    fn a_select_carries_what_a_filter_on_its_key_carries(steps in steps()) {
        for seed in SEEDS {
            for (k, (selected, filtered)) in run(&steps, seed).logs {
                prop_assert_eq!(selected, filtered, "{:?} under {:?}", k, seed);
            }
        }
    }

    #[test]
    fn each_event_reaches_only_its_own_key_s_select(steps in steps()) {
        for seed in SEEDS {
            let outcome = run(&steps, seed);
            let selected: BTreeMap<Key, Vec<u32>> = outcome
                .logs
                .into_iter()
                .map(|(k, (selected, _))| (k, selected))
                .collect();
            prop_assert_eq!(selected, outcome.expected, "under {:?}", seed);
        }
    }

    #[test]
    fn a_dropped_select_is_collected(steps in steps()) {
        for seed in SEEDS {
            let (before, after) = run(&steps, seed).nodes;
            prop_assert_eq!(after, before, "under {:?}", seed);
        }
    }

    #[test]
    fn routing_does_not_depend_on_the_order(steps in steps()) {
        let plain = run(&steps, SEEDS[0]);
        for seed in &SEEDS[1..] {
            prop_assert_eq!(&run(&steps, *seed), &plain, "under {:?}", seed);
        }
    }
}
