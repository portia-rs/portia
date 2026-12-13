//! What the build benchmarks measure: one build of [`N`] calls to one
//! node-creating entrypoint, into a graph of a given [`Size`].
//!
//! Each entrypoint is an [`Entry`]. Its setup builds whatever its calls
//! consume, N of each since streams are affine, and reserves room for the
//! nodes the calls make; its run is the measured build. The reasons are in
//! the regression bench's `build_benches` module.

use portia::{
    BuildContext, Builder, Cell, CellLoop, CollectionPolicy, Input, Lift, Local, Mode, Portable,
    Runtime, Shared, Source, State, StateLoop, Stream, StreamLoop, Threaded, Trace,
};

use std::marker::PhantomData;

use portia::Accepts;

use crate::Frame;

/// Calls in one measured build: enough that a build's fixed cost, about a
/// quarter of one hold's, is under half a percent of what is measured.
pub const N: usize = 100;

/// The graph a measured build goes into.
#[derive(Clone, Copy, Debug)]
pub enum Size {
    /// A fresh runtime.
    Empty,
    /// The frame shape's 10,002 nodes. The shape is `Local`, so only
    /// `Local` entries are measured at this size.
    Frame,
}

impl Size {
    /// A runtime of this size that collects only when asked.
    pub fn runtime(self) -> Runtime {
        let mut graph = match self {
            Size::Empty => Runtime::local(),
            Size::Frame => Frame::new().graph,
        };
        graph.set_collection_policy(CollectionPolicy::Manual);
        graph
    }
}

/// Where an entry's calls are made: the runtime's mode, and the sizes it is
/// measured at.
pub trait Setting {
    type Mode: Mode;

    /// What an entry in this setting holds: [`Calls`] for a build, and
    /// [`TxCalls`] for a construct at transaction time.
    type Harness<P, M>;

    /// The sizes an entry in this setting is measured and tested at.
    const SIZES: &'static [Size];

    /// A runtime of `size` that collects only when asked.
    fn runtime(size: Size) -> Runtime<Self::Mode>;
}

impl Setting for Local {
    type Harness<P, M> = Calls<Local, P, M>;

    type Mode = Local;

    const SIZES: &'static [Size] = &[Size::Empty, Size::Frame];

    fn runtime(size: Size) -> Runtime {
        size.runtime()
    }
}

impl Setting for Threaded {
    type Harness<P, M> = Calls<Threaded, P, M>;

    type Mode = Threaded;

    const SIZES: &'static [Size] = &[Size::Empty];

    fn runtime(size: Size) -> Runtime<Threaded> {
        assert!(
            matches!(size, Size::Empty),
            "Threaded entries are measured on a fresh runtime only"
        );
        let mut graph = Runtime::threaded();
        graph.set_collection_policy(CollectionPolicy::Manual);
        graph
    }
}

/// Calls through a [`Portable`] over a `Threaded` runtime: one `portable()`
/// a build, as a core that runs in both modes would make.
pub struct PortableThreaded;

impl Setting for PortableThreaded {
    type Harness<P, M> = Calls<PortableThreaded, P, M>;

    type Mode = Threaded;

    const SIZES: &'static [Size] = Threaded::SIZES;

    fn runtime(size: Size) -> Runtime<Threaded> {
        Threaded::runtime(size)
    }
}

/// A setting's entries at transaction time: the calls are made by a
/// construct's closure, in the transaction an input's event fires it in,
/// on the builder the closure is given.
pub struct Tx<S>(PhantomData<S>);

impl<S: Setting> Setting for Tx<S> {
    type Mode = S::Mode;

    type Harness<P, M> = TxCalls<S, P, M>;

    /// A fresh runtime only: on `Local` the frame size found nothing at
    /// build time, and costs twice the bench time of a fresh runtime.
    const SIZES: &'static [Size] = &[Size::Empty];

    fn runtime(size: Size) -> Runtime<S::Mode> {
        S::runtime(size)
    }
}

/// One node-creating entrypoint in one setting: what its measured build
/// needs, and the build.
pub trait Entry: Sized {
    type Setting: Setting;

    /// Nodes one call makes, as `Runtime::live_nodes` counts them.
    const NODES: usize;

    /// A runtime of `size`, the N calls' prerequisites, and room for the
    /// `N * NODES` nodes they make.
    fn setup(size: Size) -> Self;

    /// The measured build: N calls.
    fn run(&mut self);

    fn runtime(&self) -> &Runtime<<Self::Setting as Setting>::Mode>;
}

/// N calls to one entrypoint: the runtime, a prerequisite for each call,
/// and what each call made, kept so the measured build drops nothing.
pub struct Calls<S: Setting, P, M> {
    graph: Runtime<S::Mode>,
    prerequisites: Vec<P>,
    made: Vec<M>,
}

impl<S: Setting, P: Trace + 'static, M> Calls<S, P, M> {
    /// A runtime of `size` with N prerequisites made by `prerequisite` in
    /// one build, and room reserved for `nodes` nodes a call.
    fn new(
        size: Size,
        nodes: usize,
        mut prerequisite: impl FnMut(&mut BuildContext<S::Mode>) -> P,
    ) -> Self {
        let mut graph = S::runtime(size);
        let prerequisites = graph.build(|b| (0..N).map(|_| prerequisite(b)).collect());
        graph.reserve_nodes(N * nodes);
        Calls {
            graph,
            prerequisites,
            made: Vec::with_capacity(N),
        }
    }

    /// The measured build: `call` on each prerequisite, on the build
    /// context itself.
    fn run(&mut self, mut call: impl FnMut(&mut BuildContext<S::Mode>, P) -> M) {
        let (prerequisites, made) = (&mut self.prerequisites, &mut self.made);
        self.graph.build(|b| {
            for p in prerequisites.drain(..) {
                made.push(call(b, p));
            }
        });
    }
}

impl<P: Trace + 'static, M> Calls<PortableThreaded, P, M> {
    /// The measured build: `call` on each prerequisite, through one
    /// `Portable` that borrows the build context.
    fn run_portable(&mut self, mut call: impl FnMut(&mut Portable<'_>, P) -> M) {
        let (prerequisites, made) = (&mut self.prerequisites, &mut self.made);
        self.graph.build(|b| {
            let mut portable = b.portable();
            for p in prerequisites.drain(..) {
                made.push(call(&mut portable, p));
            }
        });
    }
}

/// N calls to one entrypoint at transaction time: the runtime, the N
/// prerequisites, and the input whose event carries them to a construct
/// that makes the calls. The closure returns what they made as its event,
/// and keeps the emptied buffer the prerequisites came in, so nothing is
/// dropped in the measured transaction: the event stays in the
/// construct's slot after it, and the empty `Vec` the closure swaps out
/// for the buffer never allocated. It captures no token, so there is
/// nothing to declare with `depends`.
pub struct TxCalls<S: Setting, P, M> {
    graph: Runtime<S::Mode>,
    prerequisites: Vec<P>,
    input: Input<Vec<P>>,
    _made: Stream<Vec<M>>,
}

impl<S: Setting, P: Trace + 'static, M> TxCalls<S, P, M>
where
    S::Mode: Accepts<Vec<P>>,
{
    /// A runtime of `size` with N prerequisites made by `prerequisite` in
    /// one build, the input and construct `construct` makes in another,
    /// and room reserved for `nodes` nodes a call.
    fn new(
        size: Size,
        nodes: usize,
        mut prerequisite: impl FnMut(&mut BuildContext<S::Mode>) -> P,
        construct: impl FnOnce(&mut BuildContext<S::Mode>) -> (Input<Vec<P>>, Stream<Vec<M>>),
    ) -> Self {
        let mut graph = S::runtime(size);
        let prerequisites = graph.build(|b| (0..N).map(|_| prerequisite(b)).collect());
        let (input, made) = graph.build(construct);
        graph.reserve_nodes(N * nodes);
        TxCalls {
            graph,
            prerequisites,
            input,
            _made: made,
        }
    }

    /// The measured transaction: the prerequisites sent to the construct,
    /// which makes the calls.
    fn run(&mut self) {
        let prerequisites = std::mem::take(&mut self.prerequisites);
        self.graph.send(self.input, prerequisites);
    }
}

/// An entrypoint's [`Entry`] in each setting: its node count, the
/// prerequisite each call consumes, and the call. It also makes the
/// entry's tests, in a module named `$test`, one for each setting.
macro_rules! entry {
    (
        $(#[$doc:meta])*
        $name:ident, $test:ident, $nodes:expr,
        $p:ty => |$pb:ident| $prerequisite:expr,
        $m:ty => |$b:ident, $arg:pat_param| $call:expr $(,)?
    ) => {
        $(#[$doc])*
        pub struct $name<S: Setting>(S::Harness<$p, $m>);

        entry!(@direct $name, $nodes, Local, |$pb| $prerequisite, |$b, $arg| $call);
        entry!(@direct $name, $nodes, Threaded, |$pb| $prerequisite, |$b, $arg| $call);

        entry!(@tx $name, $nodes, Local, $p, $m, |$pb| $prerequisite, |$b, $arg| $call);
        entry!(@tx $name, $nodes, Threaded, $p, $m, |$pb| $prerequisite, |$b, $arg| $call);

        impl Entry for $name<Tx<PortableThreaded>> {
            type Setting = Tx<PortableThreaded>;

            const NODES: usize = $nodes;

            fn setup(size: Size) -> Self {
                $name(TxCalls::new(
                    size,
                    Self::NODES,
                    |$pb| $prerequisite,
                    |b: &mut BuildContext<Threaded>| {
                        let (events, input) = b.input::<Vec<$p>>();
                        let mut made: Vec<$m> = Vec::with_capacity(N);
                        let mut kept: Vec<$p> = Vec::new();
                        let made = events.construct(
                            &mut b.portable(),
                            move |$b: &mut Portable<'_>, mut prerequisites: Vec<$p>| {
                                for $arg in prerequisites.drain(..) {
                                    made.push($call);
                                }
                                std::mem::swap(&mut kept, &mut prerequisites);
                                std::mem::take(&mut made)
                            },
                        );
                        (input, made)
                    },
                ))
            }

            fn run(&mut self) {
                self.0.run();
            }

            fn runtime(&self) -> &Runtime<Threaded> {
                &self.0.graph
            }
        }

        impl Entry for $name<PortableThreaded> {
            type Setting = PortableThreaded;

            const NODES: usize = $nodes;

            fn setup(size: Size) -> Self {
                $name(Calls::new(size, Self::NODES, |$pb| $prerequisite))
            }

            fn run(&mut self) {
                self.0.run_portable(|$b, $arg| $call);
            }

            fn runtime(&self) -> &Runtime<Threaded> {
                &self.0.graph
            }
        }

        #[cfg(test)]
        mod $test {
            use super::*;

            #[test]
            fn local() {
                tests::makes_its_nodes::<$name<Local>>();
            }

            #[test]
            fn threaded() {
                tests::makes_its_nodes::<$name<Threaded>>();
            }

            #[test]
            fn portable() {
                tests::makes_its_nodes::<$name<PortableThreaded>>();
            }

            #[test]
            fn tx_local() {
                tests::makes_its_nodes::<$name<Tx<Local>>>();
            }

            #[test]
            fn tx_threaded() {
                tests::makes_its_nodes::<$name<Tx<Threaded>>>();
            }

            #[test]
            fn tx_portable() {
                tests::makes_its_nodes::<$name<Tx<PortableThreaded>>>();
            }
        }
    };

    // A setting's entry at transaction time, its calls made by a construct
    // on the build context itself.
    (
        @tx $name:ident, $nodes:expr, $setting:ident, $p:ty, $m:ty,
        |$pb:ident| $prerequisite:expr,
        |$b:ident, $arg:pat_param| $call:expr
    ) => {
        impl Entry for $name<Tx<$setting>> {
            type Setting = Tx<$setting>;

            const NODES: usize = $nodes;

            fn setup(size: Size) -> Self {
                $name(TxCalls::new(
                    size,
                    Self::NODES,
                    |$pb| $prerequisite,
                    |b| {
                        let (events, input) = b.input::<Vec<$p>>();
                        let mut made: Vec<$m> = Vec::with_capacity(N);
                        let mut kept: Vec<$p> = Vec::new();
                        let made = events.construct(
                            b,
                            move |$b: &mut BuildContext<$setting>, mut prerequisites: Vec<$p>| {
                                for $arg in prerequisites.drain(..) {
                                    made.push($call);
                                }
                                std::mem::swap(&mut kept, &mut prerequisites);
                                std::mem::take(&mut made)
                            },
                        );
                        (input, made)
                    },
                ))
            }

            fn run(&mut self) {
                self.0.run();
            }

            fn runtime(&self) -> &Runtime<$setting> {
                &self.0.graph
            }
        }
    };

    // A setting whose calls are made on the build context itself.
    (
        @direct $name:ident, $nodes:expr, $setting:ident,
        |$pb:ident| $prerequisite:expr,
        |$b:ident, $arg:pat_param| $call:expr
    ) => {
        impl Entry for $name<$setting> {
            type Setting = $setting;

            const NODES: usize = $nodes;

            fn setup(size: Size) -> Self {
                $name(Calls::new(size, Self::NODES, |$pb| $prerequisite))
            }

            fn run(&mut self) {
                self.0.run(|$b, $arg| $call);
            }

            fn runtime(&self) -> &Runtime<$setting> {
                &self.0.graph
            }
        }
    };
}

/// A cell for a call to consume: a hold over a never.
macro_rules! cell {
    ($b:ident) => {
        $b.never::<u64>().hold($b, 0u64)
    };
}

/// A state for a call to consume: an in-place accumulator's, over a never.
macro_rules! state {
    ($b:ident) => {
        $b.never::<u64>()
            .accumulate_mut($b, 0u64, |x, s: &mut u64| *s ^= x)
    };
}

entry!(
    /// No entrypoint: N calls that make nothing, so that what the measured
    /// build or transaction costs before any call shows.
    Nothings, nothings, 0,
    () => |_b| (),
    () => |_b, ()| (),
);

entry!(
    /// `input`.
    Inputs, inputs, 1,
    () => |_b| (),
    (Stream<u64>, Input<u64>) => |b, ()| b.input::<u64>(),
);

entry!(
    /// `input_coalescing`.
    CoalescingInputs, coalescing_inputs, 1,
    () => |_b| (),
    (Stream<u64>, Input<u64>) => |b, ()| b.input_coalescing(|x: u64, y| x.wrapping_add(y)),
);

entry!(
    /// `input_cell`: the input and the hold over it.
    InputCells, input_cells, 2,
    () => |_b| (),
    (Cell<u64>, Input<u64>) => |b, ()| b.input_cell(0u64),
);

entry!(
    /// `input_cell_coalescing`: the input and the hold over it.
    CoalescingInputCells, coalescing_input_cells, 2,
    () => |_b| (),
    (Cell<u64>, Input<u64>) => |b, ()| b.input_cell_coalescing(0u64, |x: u64, y| x.wrapping_add(y)),
);

entry!(
    /// `constant`.
    Constants, constants, 1,
    () => |_b| (),
    Cell<u64> => |b, ()| b.constant(0u64),
);

entry!(
    /// `never`.
    Nevers, nevers, 1,
    () => |_b| (),
    Stream<u64> => |b, ()| b.never::<u64>(),
);

entry!(
    /// `cell_loop` and its `close`, on a constant: the forward is a node of
    /// its own besides its definition.
    CellLoops, cell_loops, 1,
    Cell<u64> => |b| b.constant(0u64),
    Cell<u64> => |b, definition| {
        let (forward, closer): (Cell<u64>, CellLoop<u64>) = b.cell_loop();
        closer.close(b, definition);
        forward
    },
);

entry!(
    /// `state_loop` and its `close`, on an in-place accumulator's state:
    /// the forward is a node of its own besides its definition.
    StateLoops, state_loops, 1,
    State<u64> => |b| b.never::<u64>().accumulate_mut(b, 0u64, |x, s: &mut u64| *s ^= x),
    State<u64> => |b, definition| {
        let (forward, closer): (State<u64>, StateLoop<u64>) = b.state_loop();
        closer.close(b, definition);
        forward
    },
);

entry!(
    /// `stream_loop` and its `close`, on an input's stream: the forward is
    /// the node the definition's chain is fused into.
    StreamLoops, stream_loops, 1,
    Stream<u64> => |b| b.input::<u64>().0,
    Stream<u64> => |b, definition| {
        let (forward, closer): (Stream<u64>, StreamLoop<u64>) = b.stream_loop();
        closer.close(b, definition);
        forward
    },
);

entry!(
    /// `share`, on a never: the chain node, with fan-out.
    Shares, shares, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Shared<u64> => |b, s| s.share(b),
);

entry!(
    /// `node`, on a never: the chain node.
    Nodes, nodes, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Stream<u64> => |b, s| s.node(b),
);

entry!(
    /// `hold`, on a never.
    Holds, holds, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Cell<u64> => |b, s| s.hold(b, 0u64),
);

entry!(
    /// `accumulate`, on a never.
    Accumulates, accumulates, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Cell<u64> => |b, s| s.accumulate(b, 0u64, |x, s: &u64| s ^ x),
);

entry!(
    /// `accumulate_mut`, on a never.
    AccumulateMuts, accumulate_muts, 1,
    Stream<u64> => |b| b.never::<u64>(),
    State<u64> => |b, s| s.accumulate_mut(b, 0u64, |x, s: &mut u64| *s ^= x),
);

entry!(
    /// `scan`, on a never.
    Scans, scans, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Stream<u64> => |b, s| s.scan(b, 0u64, |x, s: &u64| (x, s ^ x)),
);

entry!(
    /// `merge`, of two nevers.
    Merges, merges, 1,
    [Stream<u64>; 2] => |b| [b.never::<u64>(), b.never::<u64>()],
    Stream<u64> => |b, [left, right]| left.merge(b, right, |x: u64, y| x.wrapping_add(y)),
);

entry!(
    /// `or_else`, of two nevers.
    OrElses, or_elses, 1,
    [Stream<u64>; 2] => |b| [b.never::<u64>(), b.never::<u64>()],
    Stream<u64> => |b, [left, right]| left.or_else(b, right),
);

entry!(
    /// `unzip`, on a never of pairs: the node that keeps each pair, and one
    /// for each half.
    Unzips, unzips, 3,
    Stream<(u64, u64)> => |b| b.never::<(u64, u64)>(),
    (Stream<u64>, Stream<u64>) => |b, s| s.unzip(b),
);

entry!(
    /// `split`, on a never of vectors: the node that takes each vector, and
    /// the one that emits its elements.
    Splits, splits, 2,
    Stream<Vec<u64>> => |b| b.never::<Vec<u64>>(),
    Stream<u64> => |b, s| s.split(b),
);

entry!(
    /// `defer`, on a never: the node that takes each event, and the one
    /// that emits it.
    Defers, defers, 2,
    Stream<u64> => |b| b.never::<u64>(),
    Stream<u64> => |b, s| s.defer(b),
);

entry!(
    /// `construct`, on a never: the node, without its closure ever running.
    Constructs, constructs, 1,
    Stream<u64> => |b| b.never::<u64>(),
    Stream<u64> => |b, s| s.construct(b, |_, x: u64| x),
);

entry!(
    /// `map_cell` on a `Cell`.
    MapCells, map_cells, 1,
    Cell<u64> => |b| cell!(b),
    Cell<u64> => |b, c| c.map_cell(b, |x: &u64| x ^ 1),
);

entry!(
    /// `map_cell` on a `State`.
    MapStates, map_states, 1,
    State<u64> => |b| state!(b),
    State<u64> => |b, s| s.map_cell(b, |x: &u64| x ^ 1),
);

entry!(
    /// `lift` of two cells.
    Lift2s, lift2s, 1,
    [Cell<u64>; 2] => |b| [cell!(b), cell!(b)],
    Cell<u64> => |b, [c0, c1]| (c0, c1).lift(b, |x: &u64, y: &u64| x ^ y),
);

entry!(
    /// `lift` of six cells.
    Lift6s, lift6s, 1,
    [Cell<u64>; 6] => |b| [cell!(b), cell!(b), cell!(b), cell!(b), cell!(b), cell!(b)],
    Cell<u64> => |b, [c0, c1, c2, c3, c4, c5]| (c0, c1, c2, c3, c4, c5)
        .lift(b, |a: &u64, b: &u64, c: &u64, d: &u64, e: &u64, f: &u64| a ^ b ^ c ^ d ^ e ^ f),
);

entry!(
    /// `steps`.
    Steps, steps, 1,
    Cell<u64> => |b| cell!(b),
    Stream<u64> => |b, c| c.steps(b),
);

entry!(
    /// `steps_with_current`.
    StepsWithCurrents, steps_with_currents, 1,
    Cell<u64> => |b| cell!(b),
    Stream<u64> => |b, c| c.steps_with_current(b),
);

entry!(
    /// `calm`: its steps, and the hold of the ones that changed.
    Calms, calms, 2,
    Cell<u64> => |b| cell!(b),
    Cell<u64> => |b, c| c.calm(b),
);

entry!(
    /// `switch_cell` on a cell of cells; each outer allows one switch.
    SwitchCells, switch_cells, 1,
    Cell<Cell<u64>> => |b| {
        let inner = cell!(b);
        b.never::<Cell<u64>>().hold(b, inner)
    },
    Cell<u64> => |b, outer| outer.switch_cell(b),
);

entry!(
    /// `switch_cell` on a cell of states; each outer allows one switch.
    SwitchStates, switch_states, 1,
    Cell<State<u64>> => |b| {
        let inner = state!(b);
        b.never::<State<u64>>().hold(b, inner)
    },
    State<u64> => |b, outer| outer.switch_cell(b),
);

entry!(
    /// `switch_stream` on a cell of streams; each outer allows one switch.
    SwitchStreams, switch_streams, 1,
    Cell<Stream<u64>> => |b| {
        let inner = b.never::<u64>();
        b.never::<Stream<u64>>().hold(b, inner)
    },
    Stream<u64> => |b, outer| outer.switch_stream(b),
);

#[cfg(test)]
mod tests {
    use super::*;

    /// An entry's build makes the nodes it claims, at every size its
    /// setting has, and doesn't grow the arena: its setup reserved enough.
    pub(super) fn makes_its_nodes<E: Entry>() {
        for &size in <E::Setting as Setting>::SIZES {
            let mut entry = E::setup(size);
            let live = entry.runtime().live_nodes();
            let capacity = entry.runtime().arena_capacity();
            let created = entry.runtime().created_capacity();
            entry.run();
            assert_eq!(
                entry.runtime().live_nodes(),
                live + N * E::NODES,
                "{size:?}: the build made the wrong number of nodes"
            );
            assert_eq!(
                entry.runtime().arena_capacity(),
                capacity,
                "{size:?}: the build grew the arena"
            );
            assert_eq!(
                entry.runtime().created_capacity(),
                created,
                "{size:?}: the build grew the list of the nodes it created"
            );
        }
    }
}
