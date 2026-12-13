//! What building costs: a benchmark for each entrypoint that creates a
//! node, and for the fixed costs of a runtime and a build.
//!
//! Each entrypoint's benchmark is one build of `N` calls to it, into a
//! fresh runtime (`empty`) and into the frame shape's 10,002 nodes
//! (`frame`), so that a cost that grows with the graph shows. That is on
//! `Local` at build time; every other group measures a fresh runtime
//! only. The frame shape is `Local`, on `Local` no entry's count was more
//! than 1.5% from its fresh runtime's, and a frame-sized benchmark costs
//! twice the bench time, since its setup rebuilds the frame under
//! valgrind. Setup builds
//! what the calls consume, N of each since streams are affine, outside
//! what is counted, and the body hands the runtime back, so its drop isn't
//! counted either. Collection is manual, since a collection that falls due
//! after a build would land in the count or not depending on how much
//! everything else allocated.
//!
//! Every setup reserves the arena for the nodes its build makes. A build
//! that crosses one of the arena's doublings moves every node already
//! there, up to twice the instructions of the same build with room (RFD 3,
//! and the arena-growth probe in the research notes). That is far
//! past the gate's 5%, and whether a build crosses depends on every other
//! node in the graph, so without the reservation a change to any
//! entrypoint's node count could move every other entrypoint's benchmark.
//! Reserved, an entrypoint's count moves only when the entrypoint does.
//! We considered building on reused slots instead, freed by a collection
//! in setup, which needs no API; but a fresh graph doesn't build on reused
//! slots, so every entrypoint would be measured on a path the first build
//! never takes.
//!
//! `Runtime::reserve_nodes` also reserves the list of the nodes a
//! transaction created. Before it did, that list grew from nothing in the
//! measured build of every entry whose setup made no nodes, and on a
//! fresh runtime `input`, `constant` and `never` cost 5% more than on the
//! frame.
//!
//! What growth costs isn't measured here. Most of it is the kernel
//! remapping the arena's blocks and faulting in their pages, which
//! callgrind doesn't count, so an instruction count sees a fraction of it,
//! and a smaller fraction the larger the graph. It is a wall-clock
//! question, for the shapes benches run by hand.
//!
//! `portia_bench::build`'s tests check that each benchmark's build makes
//! the nodes it claims, at every size its setting is measured at, and
//! grows neither the arena nor the list of created nodes.
//!
//! # When a count moves
//!
//! A count here can move when nothing its benchmark runs has changed. The
//! bench profile's fat LTO and single codegen unit take away one cause,
//! how rustc splits a crate into units, but LLVM's inlining still depends
//! on the whole program. The main remaining cause is how many places call
//! a function: one with a single caller is usually inlined into it, and
//! one with several often isn't. Callers include every instantiation of a
//! generic, so a new benchmark that calls `never::<Vec<u64>>` gives
//! `Builder::make::<DefaultNode>` a second caller and moves `never`'s own
//! benchmark, by about 12% when that happened. No boundary in the
//! benchmark helps: the inlining that moves is inside portia.
//!
//! The same goes for a difference between settings. `Portable`'s calls
//! reach `Threaded`'s own primitives, so adding the `Portable` benchmarks
//! gave `BuildContext<Threaded>::make::<ConstantNode<u64>>` a second
//! caller, and `Threaded`'s `constant` went from 20 instructions under
//! `Local`'s to 10% over it, with neither mode's code changed.
//!
//! So a moved count, or a gap between settings, is something to explain
//! before it's a regression. Gungraun keeps each benchmark's callgrind
//! output under `target/gungraun`, with one file per saved baseline, and
//! `callgrind_annotate` on the old and new files lists the cost of each
//! function. A function that appears in one list and not the other is
//! usually the answer: it was inlined in one build and not in the other.
//!
//! # Coverage
//!
//! Every entrypoint that creates a node, and the benchmark that measures
//! it; `-` is none yet. A new entrypoint joins this list with its
//! benchmark, and joins `with_entries!` in `main.rs`, which measures it in
//! every setting under the same name: on `Local` in this module's `build`
//! group, on `Threaded` in `build_threaded`, through `Portable` over a
//! `Threaded` runtime in `build_portable`, and at transaction time in
//! `tx_build`, `tx_build_threaded` and `tx_build_portable`.
//!
//! Every setting measures every entrypoint, not one for each builder
//! primitive: an entrypoint is separate machine code for each builder, so
//! an optimization can change what it does before its primitive, or help
//! one setting and cost another.
//!
//! At transaction time, a construct's closure makes the N calls, in the
//! transaction an input's event fires it in, and returns what they made as
//! its event. The prerequisites arrive as that event, so the closure
//! captures no token. Inside a construct an entrypoint runs the same
//! machine code as at build time, but each new node joins a transaction
//! in progress, scheduled and run at its creation instant, and that work
//! depends on the kind of node; so this too is every entrypoint, not one
//! for each primitive. When last measured, every entry's calls cost
//! within 1.4% at transaction time of what they cost at build time, in
//! every setting, beyond the transaction's own fixed cost of about 950
//! instructions more than a build's. Every setting is measured anyway: a
//! later change can make the two paths diverge, and with every entrypoint
//! already called from more than one place, the counts are past the
//! change from one caller to two that has moved them most.
//!
//! - `input`: `input`
//! - `input_coalescing`: `input_coalescing`
//! - `input_cell`: `input_cell`
//! - `input_cell_coalescing`: `input_cell_coalescing`
//! - `constant`: `constant`
//! - `never`: `never`
//! - `cell_loop` and its `close`: `cell_loop`
//! - `state_loop` and its `close`: `state_loop`
//! - `stream_loop` and its `close`: `stream_loop`
//! - `share`: `share`
//! - `node`: `node`
//! - `hold`: `hold`
//! - `accumulate`: `accumulate`
//! - `accumulate_mut`: `accumulate_mut`
//! - `scan`: `scan`
//! - `merge`: `merge`
//! - `or_else`: `or_else`
//! - `unzip`: `unzip`
//! - `split`: `split`
//! - `defer`: `defer`
//! - `construct`: `construct`
//! - `map_cell`, on a `Cell` and on a `State`: `map_cell`, `map_cell_state`
//! - `lift`, from two to six cells: `lift2` and `lift6`, the two ends
//! - `steps`: `steps`
//! - `steps_with_current`: `steps_with_current`
//! - `calm`: `calm`
//! - `switch_cell`, on a `Cell` and on a `State`: `switch_cell`, `switch_cell_state`
//! - `switch_stream`: `switch_stream`
//!
//! The fixed costs: `Runtime::local`, `runtime_local`; an empty `build`,
//! `empty_build`; an empty `build_anchored`, `empty_build_anchored`; and
//! in every group, `nothing`, N calls that make nothing, which is what an
//! entry's count includes before its calls.

use gungraun::{library_benchmark, library_benchmark_group};
use std::hint::black_box;

use portia::{Anchored, Local, Runtime};
use portia_bench::build::*;

#[library_benchmark]
fn runtime_local() -> Runtime {
    Runtime::local()
}

#[library_benchmark]
#[bench::empty(args = (Size::Empty), setup = Size::runtime)]
#[bench::frame(args = (Size::Frame), setup = Size::runtime)]
fn empty_build(mut graph: Runtime) -> Runtime {
    graph.build(|_| ());
    graph
}

#[library_benchmark]
#[bench::empty(args = (Size::Empty), setup = Size::runtime)]
#[bench::frame(args = (Size::Frame), setup = Size::runtime)]
fn empty_build_anchored(mut graph: Runtime) -> (Runtime, Anchored<()>) {
    let anchored = graph.build_anchored(|_| ());
    (graph, anchored)
}

with_entries!(
    build,
    Local,
    both,
    [runtime_local, empty_build, empty_build_anchored]
);
