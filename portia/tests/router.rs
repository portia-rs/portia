//! Routers with keys the caller chooses: random graphs built with routers
//! and with filters, which must agree, and the shapes that would go wrong
//! by hand.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use portia::Router;
use portia::prelude::*;
use proptest::prelude::*;

const SEEDS: [Option<u64>; 6] = [None, Some(0), Some(1), Some(7), Some(42), Some(1 << 40)];

// ------------------------------------------------ random graphs, both ways

/// One generated node. Indices pick among the streams or cells so far.
#[derive(Clone, Debug)]
enum Op {
    Map(usize),
    Odd(usize),
    Merge(usize, usize),
    Hold(usize),
    Steps(usize),
    Lift(usize, usize),
    Snapshot(usize, usize),
    /// A cell switching between two cells: its steps view reads the new
    /// inner after the instant, which is no static dependency.
    SwitchCell(usize, usize, usize),
    SwitchStream(usize, usize, usize),
    /// Selects of keys 0..4; event `n` is for `n % 4` and `n / 4 % 4`.
    Route(usize),
    /// A construct that selects from a router over another stream.
    Build(usize, usize),
    /// A construct that builds a switch_stream between two streams, whose
    /// first run may be asked for before the order reaches it.
    Grow(usize, usize, usize),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    let i = any::<usize>;
    prop::collection::vec(
        prop_oneof![
            2 => i().prop_map(Op::Map),
            1 => i().prop_map(Op::Odd),
            3 => (i(), i()).prop_map(|(a, b)| Op::Merge(a, b)),
            2 => i().prop_map(Op::Hold),
            2 => i().prop_map(Op::Steps),
            2 => (i(), i()).prop_map(|(a, b)| Op::Lift(a, b)),
            2 => (i(), i()).prop_map(|(a, b)| Op::Snapshot(a, b)),
            2 => (i(), i(), i()).prop_map(|(a, b, c)| Op::SwitchCell(a, b, c)),
            1 => (i(), i(), i()).prop_map(|(a, b, c)| Op::SwitchStream(a, b, c)),
            4 => i().prop_map(Op::Route),
            2 => (i(), i()).prop_map(|(a, b)| Op::Build(a, b)),
            3 => (i(), i(), i()).prop_map(|(a, b, c)| Op::Grow(a, b, c)),
        ],
        1..28,
    )
}

fn keys(n: &u32, out: &mut Vec<u32>) {
    out.push(n % 4);
    if n / 4 % 4 != n % 4 {
        out.push(n / 4 % 4);
    }
}

fn is_for(n: &u32, k: u32) -> bool {
    n % 4 == k || n / 4 % 4 == k
}

type Log = Vec<(usize, usize, u32)>;

/// Every event of every stream, by instant, stream and value. `None` if
/// the graph panicked, as an illegal switch does in either version.
macro_rules! runner {
    ($name:ident, $graph:expr, |$outer:ident| $view:expr) => {
        fn $name(ops: &[Op], sends: &[(bool, u32)], routed: bool, seed: Option<u64>) -> Log {
            let mut graph = $graph;
            graph.set_shuffle_seed(seed);
            let (ins, streams) = graph.build(|$outer| {
                let b = &mut $view;
                let (x, x_in) = b.input::<u32>();
                let (y, y_in) = b.input::<u32>();
                let mut ss: Vec<Shared<u32>> = vec![x.share(b), y.share(b)];
                let mut cs: Vec<Cell<u32>> = vec![b.constant(3)];
                for op in ops {
                    let s = |i: usize| ss[i % ss.len()];
                    let c = |i: usize| cs[i % cs.len()];
                    match *op {
                        Op::Map(i) => {
                            let n = s(i).map(|v| v.wrapping_mul(7) % 101).share(b);
                            ss.push(n);
                        }
                        Op::Odd(i) => {
                            let n = s(i).filter(|v| v % 2 == 1).share(b);
                            ss.push(n);
                        }
                        Op::Merge(i, j) => {
                            let n = s(i).merge(b, s(j), |l, r| (l * 3 + r) % 101).share(b);
                            ss.push(n);
                        }
                        Op::Hold(i) => {
                            let n = s(i).hold(b, 0);
                            cs.push(n);
                        }
                        Op::Steps(i) => {
                            let n = c(i).steps(b).share(b);
                            ss.push(n);
                        }
                        Op::Lift(i, j) => {
                            let n = (c(i), c(j)).lift(b, |l: &u32, r: &u32| (l * 5 + r) % 101);
                            cs.push(n);
                        }
                        Op::Snapshot(i, j) => {
                            let n = s(i).snapshot(c(j), |v, c| (v + c) % 101).share(b);
                            ss.push(n);
                        }
                        Op::SwitchCell(i, j, k) => {
                            let (l, r) = (c(i), c(j));
                            let outer =
                                s(k).map(move |v| if v % 2 == 0 { l } else { r }).hold(b, l);
                            b.depends(&outer, &[&l, &r]);
                            let n = outer.switch_cell(b);
                            cs.push(n);
                        }
                        Op::SwitchStream(i, j, k) => {
                            let (l, r) = (s(i), s(j));
                            let outer =
                                s(k).map(move |v| if v % 2 == 0 { l } else { r }).hold(b, l);
                            b.depends(&outer, &[&l, &r]);
                            let n = outer.switch_stream(b).share(b);
                            ss.push(n);
                        }
                        Op::Route(i) => {
                            let from = s(i);
                            let router = routed.then(|| Router::new(b, from, keys));
                            for k in 0..4 {
                                let n = match router {
                                    Some(r) => r.select(b, k).share(b),
                                    None => from.filter(move |n| is_for(n, k)).share(b),
                                };
                                ss.push(n);
                            }
                        }
                        Op::Grow(i, j, k) => {
                            let (when, l, r) = (s(i), s(j), s(k));
                            let built = when.construct(b, move |b, v| {
                                let from = b.constant(if v % 2 == 0 { l } else { r });
                                from.switch_stream(b).hold(b, v)
                            });
                            b.depends(&built, &[&l, &r]);
                            let first = b.constant(0);
                            let n = built.hold(b, first).switch_cell(b);
                            cs.push(n);
                        }
                        Op::Build(i, j) => {
                            let (when, from) = (s(i), s(j));
                            let router = routed.then(|| Router::new(b, from, keys));
                            let built = when.construct(b, move |b, v| {
                                let k = v % 4;
                                match router {
                                    Some(r) => r.select(b, k).share(b),
                                    None => from.filter(move |n| is_for(n, k)).share(b),
                                }
                            });
                            match router {
                                Some(r) => b.depends(&built, &[&r]),
                                None => b.depends(&built, &[&from]),
                            }
                            let outer = built.hold(b, from);
                            let n = outer.switch_stream(b).share(b);
                            ss.push(n);
                        }
                    }
                }
                ((x_in, y_in), ss)
            });
            let now = Arc::new(Mutex::new(0));
            let log: Arc<Mutex<Log>> = Arc::default();
            for (i, &s) in streams.iter().enumerate() {
                let (now, log) = (now.clone(), log.clone());
                graph
                    .listen(s, move |v| {
                        log.lock().unwrap().push((*now.lock().unwrap(), i, v))
                    })
                    .keep();
            }
            for (t, &(both, v)) in sends.iter().enumerate() {
                *now.lock().unwrap() = t;
                if t % 5 == 4 {
                    graph.collect_garbage();
                }
                graph.transaction(|tx| {
                    tx.send(ins.0, v);
                    if both {
                        tx.send(ins.1, v / 3);
                    }
                });
            }
            let mut log = std::mem::take(&mut *log.lock().unwrap());
            log.sort_unstable();
            log
        }
    };
}
runner!(in_local, Runtime::local(), |b| *b);
runner!(in_portable_local, Runtime::local(), |b| b.portable());
runner!(in_portable_threaded, Runtime::threaded(), |b| b.portable());
type Run = fn(&[Op], &[(bool, u32)], bool, Option<u64>) -> Log;

fn outcome(
    run: Run,
    ops: &[Op],
    sends: &[(bool, u32)],
    routed: bool,
    seed: Option<u64>,
) -> Option<Log> {
    std::panic::catch_unwind(|| run(ops, sends, routed, seed)).ok()
}

fn agree(run: Run, ops: &[Op], sends: &[(bool, u32)]) -> Result<(), TestCaseError> {
    let expected = outcome(in_local, ops, sends, false, None);
    prop_assert!(expected.is_some(), "the filtered graph runs");
    prop_assert_eq!(
        &outcome(run, ops, sends, false, None),
        &expected,
        "filters, in this builder"
    );
    for seed in SEEDS {
        prop_assert_eq!(
            &outcome(run, ops, sends, true, seed),
            &expected,
            "under {:?}",
            seed
        );
    }
    Ok(())
}

fn sends() -> impl Strategy<Value = Vec<(bool, u32)>> {
    prop::collection::vec((any::<bool>(), 0u32..101), 1..16)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]
    #[test]
    fn a_routed_graph_is_the_filtered_one(ops in ops(), sends in sends()) {
        agree(in_local, &ops, &sends)?;
    }
    #[test]
    fn and_in_portable_over_local(ops in ops(), sends in sends()) {
        agree(in_portable_local, &ops, &sends)?;
    }
    #[test]
    fn and_in_portable_over_threaded(ops in ops(), sends in sends()) {
        agree(in_portable_threaded, &ops, &sends)?;
    }
}

// ------------------------------------------------ the hazards, by hand

/// A node reading a select and something else the same event reaches must
/// see both at once, whichever order the walk meets them in.
#[test]
fn a_join_of_a_select_and_its_source_sees_one_instant() {
    for seed in SEEDS {
        let mut graph = Runtime::local();
        graph.set_shuffle_seed(seed);
        let (x_in, joined) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let x = x.share(b);
            let beside = x.map(|v| v + 1).hold(b, 0);
            let router = Router::new(b, x, keys);
            let mine = router.select(b, 1).hold(b, 0);
            let joined = (beside, mine).lift(b, |a: &u32, b: &u32| (*a, *b)).steps(b);
            (x_in, joined)
        });
        let log: Rc<RefCell<Vec<(u32, u32)>>> = Rc::default();
        let sink = log.clone();
        graph
            .listen(joined, move |v| sink.borrow_mut().push(v))
            .keep();
        graph.send(x_in, 1);
        graph.send(x_in, 2);
        graph.send(x_in, 5);
        assert_eq!(*log.borrow(), [(2, 1), (3, 1), (6, 5)], "under {seed:?}");
    }
}

/// Marked nodes per event do not grow with the selects.
#[cfg(feature = "statistics")]
#[test]
fn dispatch_marks_only_what_it_hits() {
    let cost = |n: u32, routed: bool| {
        let mut graph = Runtime::local();
        let (x_in, _held) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let x = x.share(b);
            let router = Router::new(b, x, |v: &u32, out: &mut Vec<u32>| out.push(*v));
            let held: Vec<Cell<u32>> = (0..n)
                .map(|k| match routed {
                    true => router.select(b, k).hold(b, 0),
                    false => x.filter(move |v| *v == k).node(b).hold(b, 0),
                })
                .collect();
            (x_in, held)
        });
        let before = graph.statistics().ordered;
        graph.send(x_in, 7);
        graph.statistics().ordered - before
    };
    println!(
        "marked per event, filters: {} {}",
        cost(10, false),
        cost(3000, false)
    );
    println!(
        "marked per event, router:  {} {}",
        cost(10, true),
        cost(3000, true)
    );
    assert_eq!(cost(10, true), cost(3000, true));
}

/// A freed select's slot is reused by an unrelated node, which its key
/// must not reach.
#[test]
fn a_reused_slot_is_not_a_dropped_select() {
    let mut graph = Runtime::local();
    let (x_in, open_in, opens) = graph.build(|b| {
        let (x, x_in) = b.input::<u32>();
        let (open, open_in) = b.input::<u32>();
        let router = Router::new(b, x, |v: &u32, out: &mut Vec<u32>| out.push(*v));
        let opens = open.construct(b, move |b, k| {
            let c = router.select(b, k).hold(b, 1000);
            b.anchor(c)
        });
        b.depends(&opens, &[&router]);
        (x_in, open_in, opens)
    });
    let opened: Rc<RefCell<Option<Anchored<Cell<u32>>>>> = Rc::default();
    let sink = opened.clone();
    graph
        .listen(opens, move |c| *sink.borrow_mut() = Some(c))
        .keep();
    let mut live = BTreeMap::new();
    for round in 0..20u32 {
        graph.send(open_in, round);
        let cell = opened.take().unwrap();
        live.insert(round, cell);
        if round >= 2 {
            live.remove(&(round - 2));
            graph.collect_garbage();
        }
        for k in 0..=round {
            graph.send(x_in, k);
        }
        for (k, c) in &live {
            assert_eq!(*graph.sample(**c), *k);
        }
    }
}

/// The second router reads a switch's new inner after the instant, and that
/// inner is behind the first router, which nothing static says.
#[test]
fn a_router_behind_a_switch_waits_for_the_router_it_switches_to() {
    for seed in (0..64).map(Some).chain([None]) {
        let mut graph = Runtime::local();
        graph.set_shuffle_seed(seed);
        let (x_in, out) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let x = x.share(b);
            let first = Router::new(b, x, keys);
            let old = b.constant(0u32);
            let new = first.select(b, 1).hold(b, 0);
            let outer = x.map(move |_| new).hold(b, old);
            b.depends(&outer, &[&new, &old]);
            let stepped = outer.switch_cell(b).steps(b);
            let second = Router::new(b, stepped, keys);
            (x_in, second.select(b, 1))
        });
        let log: Rc<RefCell<Vec<u32>>> = Rc::default();
        let sink = log.clone();
        graph.listen(out, move |v| sink.borrow_mut().push(v)).keep();
        graph.send(x_in, 5);
        assert_eq!(*log.borrow(), [5], "under {seed:?}");
    }
}

/// A construct upstream of a router runs during marking. What it builds on
/// a select must still run after everything else it built.
#[test]
fn nodes_built_during_marking_wait_for_each_other() {
    for seed in SEEDS {
        let mut graph = Runtime::local();
        graph.set_shuffle_seed(seed);
        let log: Rc<RefCell<Vec<u32>>> = Rc::default();
        let (x_in, outs) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let x = x.share(b);
            let first = Router::new(b, x, keys);
            let mine = first.select(b, 1).share(b);
            let built = x.construct(b, move |b, v| {
                let beside = x.map(|v| v * 100).share(b);
                let both = mine.merge(b, beside, |l, r| l + r).hold(b, 0);
                (v, b.anchor(both))
            });
            b.depends(&built, &[&x, &mine]);
            let (values, cells) = built.unzip(b);
            // Something behind the construct, so that the router pulls it.
            let second = Router::new(b, values, keys);
            let hit = second.select(b, 1).hold(b, 0);
            (x_in, (cells, hit))
        });
        let kept: Rc<RefCell<Vec<Anchored<Cell<u32>>>>> = Rc::default();
        let sink = kept.clone();
        graph
            .listen(outs.0, move |c| sink.borrow_mut().push(c))
            .keep();
        graph.send(x_in, 5);
        let got = *graph.sample(*kept.borrow()[0]);
        log.borrow_mut().push(got);
        assert_eq!(*log.borrow(), [505], "under {seed:?}");
        assert_eq!(*graph.sample(outs.1), 5);
    }
}

/// Two selects of one key each get the event, and an event naming a key
/// twice reaches each of them once. A map of entries fits as it is.
#[test]
fn a_map_reaches_each_of_its_keys_and_both_selects_of_one() {
    let mut graph = Runtime::local();
    let (x_in, logs) = graph.build(|b| {
        let (x, x_in) = b.input::<Rc<BTreeMap<u32, u32>>>();
        let r = Router::new(b, x, |m: &Rc<BTreeMap<u32, u32>>, out: &mut Vec<u32>| {
            out.extend(m.keys());
            out.extend(m.keys());
        });
        let logs: Vec<Cell<Vec<u32>>> = [0, 1, 1, 2]
            .map(|k| {
                r.select(b, k)
                    .filter_map(move |m| m.get(&k).copied())
                    .accumulate(b, Vec::new(), |v, log: &Vec<u32>| [&log[..], &[v]].concat())
            })
            .into();
        (x_in, logs)
    });
    graph.send(x_in, Rc::new(BTreeMap::from([(1, 10), (2, 20), (9, 90)])));
    graph.send(x_in, Rc::new(BTreeMap::from([(0, 5)])));
    let got: Vec<Vec<u32>> = logs.iter().map(|c| graph.sample(*c).clone()).collect();
    assert_eq!(got, [vec![5], vec![10], vec![10], vec![20]]);
}

/// A `switch_stream` built upstream of a router is read as soon as it's
/// built, and its inner is behind another router that may still wait.
#[test]
fn a_switch_built_upstream_of_a_router_waits_for_the_router_it_reads() {
    for seed in (0..64).map(Some).chain([None]) {
        let mut graph = Runtime::local();
        graph.set_shuffle_seed(seed);
        let (x_in, out) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let x = x.share(b);
            let mine = Router::new(b, x, keys).select(b, 1).share(b);
            let start = b.constant(0);
            let built = x.construct(b, move |b, _| {
                let from = b.constant(mine);
                from.switch_stream(b).hold(b, 0)
            });
            b.depends(&built, &[&mine]);
            let newest = built.hold(b, start).switch_cell(b).steps(b);
            let second = Router::new(b, newest, keys);
            (x_in, second.select(b, 1))
        });
        let log: Rc<RefCell<Vec<u32>>> = Rc::default();
        let sink = log.clone();
        graph.listen(out, move |v| sink.borrow_mut().push(v)).keep();
        graph.send(x_in, 5);
        assert_eq!(*log.borrow(), [5], "under {seed:?}");
    }
}

/// A router runs everything upstream of it early, on no stack.
#[test]
fn a_router_at_the_end_of_a_long_chain_takes_no_stack() {
    let mut graph = Runtime::local();
    let (x_in, mine) = graph.build(|b| {
        let (x, x_in) = b.input::<u32>();
        let mut end = x.share(b);
        for _ in 0..100_000 {
            end = end.map(|v| v + 1).share(b);
        }
        let router = Router::new(b, end, |v: &u32, keys| keys.push(*v));
        (x_in, router.select(b, 100_005).hold(b, 0))
    });
    graph.send(x_in, 5);
    assert_eq!(*graph.sample(mine), 100_005);
}

/// Which of two routers runs first follows the graph as it is now: here
/// the first is upstream of the second only after a switch moves.
#[test]
fn routers_run_in_the_order_of_the_graph_a_switch_left() {
    for seed in SEEDS {
        let mut graph = Runtime::local();
        graph.set_shuffle_seed(seed);
        let (x_in, turn_in, got) = graph.build(|b| {
            let (x, x_in) = b.input::<u32>();
            let (turn, turn_in) = b.input::<()>();
            let x = x.share(b);
            let mine = Router::new(b, x, keys).select(b, 1).share(b);
            let quiet = b.never::<u32>().share(b);
            let from = turn.map(move |()| mine).hold(b, quiet);
            b.depends(&from, &[&mine]);
            // Both routers are reached straight from the input.
            let either = from.switch_stream(b).merge(b, x, |l, r| l * 100 + r);
            let second = Router::new(b, either, |v: &u32, keys| keys.push(v / 100));
            let got = [0, 1, 5].map(|k| second.select(b, k).hold(b, 0));
            (x_in, turn_in, got)
        });
        let read = |graph: &Runtime| got.map(|c| *graph.sample(c));
        graph.send(x_in, 1);
        assert_eq!(read(&graph), [1, 0, 0], "under {seed:?}");
        graph.send(turn_in, ());
        graph.send(x_in, 1);
        graph.send(x_in, 5);
        assert_eq!(read(&graph), [1, 101, 505], "under {seed:?}");
    }
}

/// A `construct` that doesn't declare its router names the line that built
/// it when the router turns out to be gone.
#[test]
fn an_undeclared_router_names_the_line_that_built_it() {
    let mut graph = Runtime::local();
    let mut line = 0;
    let (open_in, _opens) = graph.build(|b| {
        let (x, _x_in) = b.input::<u32>();
        let (open, open_in) = b.input::<u32>();
        line = line!() + 1;
        let router = Router::new(b, x, keys);
        let opens = open.construct(b, move |b, k| router.select(b, k).hold(b, 0));
        (open_in, opens)
    });
    graph.collect_garbage();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        graph.send(open_in, 1);
    }))
    .expect_err("the router was collected");
    let message = failed.downcast_ref::<String>().expect("a formatted panic");
    let at = format!("{}:{line}:", file!());
    assert!(message.contains(&at), "{message} should name {at}");
}
