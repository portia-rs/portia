//! What a collection costs after the arena's high-water mark has passed
//! (portia-rs/portia#26).
//!
//! The arena never shrinks, and each of a collection's passes walks every
//! slot, live or not, so a collection costs what the arena once held, not
//! what it holds. Each benchmark is one collection of a hundred released
//! nodes beside a hundred live ones, in an arena that once held `peak`
//! more. Walking slots is work, so unlike the aged arena's gap,
//! instruction counts see this.
//!
//! The peaks stop at 100,000 because setup runs under valgrind too, and a
//! peak of a million would add minutes to every run; three points show the
//! slope.

use gungraun::{
    Callgrind, EventKind, LibraryBenchmarkConfig, library_benchmark, library_benchmark_group,
};
use std::hint::black_box;

use portia::{Builder, CollectionPolicy, Input, Runtime};

/// Live nodes beside the measured collection, and released nodes it frees.
const NODES: usize = 100;

/// `n` inputs, one node each, the cheapest node to fill an arena with.
fn inputs(graph: &mut Runtime, n: usize) -> portia::Anchored<Vec<Input<u64>>> {
    graph.build_anchored(|b| (0..n).map(|_| b.input::<u64>().1).collect())
}

/// A runtime whose arena once held `peak` nodes more than it does, built,
/// released and collected, with [`NODES`] live and [`NODES`] released
/// for the measured collection to free.
fn high_water_setup(peak: usize) -> (Runtime, portia::Anchored<Vec<Input<u64>>>) {
    let mut graph = Runtime::local();
    graph.set_collection_policy(CollectionPolicy::Manual);
    drop(inputs(&mut graph, peak));
    graph.collect_garbage();
    let live = inputs(&mut graph, NODES);
    drop(inputs(&mut graph, NODES));
    (graph, live)
}

// One collection after a peak of `peak` nodes. The runtime is returned so
// that freeing it isn't measured.
#[library_benchmark]
#[bench::fresh(args = (0), setup = high_water_setup)]
#[bench::peak_10k(args = (10_000), setup = high_water_setup)]
#[bench::peak_100k(args = (100_000), setup = high_water_setup)]
fn high_water(
    input: (Runtime, portia::Anchored<Vec<Input<u64>>>),
) -> (Runtime, portia::Anchored<Vec<Input<u64>>>) {
    let (mut graph, live) = input;
    graph.collect_garbage();
    black_box((graph, live))
}

// Under the same limit as the shapes: a collection's count moves when
// collection does, and a change to what it costs is reviewed like a
// shape's.
library_benchmark_group!(
    name = collection;
    config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().soft_limits([(EventKind::Ir, 5.0)]));
    benchmarks = high_water
);
