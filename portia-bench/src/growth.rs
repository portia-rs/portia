//! What the arena's growth costs a build, and whether
//! `Runtime::reserve_nodes` takes it out (RFD 3, "Nodes Live in an Arena").
//!
//! The arena is seven vectors that grow together by doubling, and the push
//! that finds them full moves every slot already in them. So a build of a
//! few nodes costs what its nodes cost, unless the arena happens to be just
//! short of a power of two, when it also pays for the whole graph. Each
//! case builds [`HOLDS`] holds, each on an input stream of its own made in
//! setup, into an arena whose length after setup it chooses exactly:
//!
//! - [`Case::Baseline`]: a quarter below a boundary, so the build grows
//!   nothing.
//! - [`Case::Crossing`]: half of [`HOLDS`] below it, so the build crosses.
//! - [`Case::Reserved`]: the crossing arena, with `reserve_nodes(HOLDS)`
//!   called in setup.
//!
//! Setup only pushes to the arena, so its capacity is a power of two, and
//! collection is manual, so no slot is freed and reused.
//!
//! An instruction count sees only a fraction of a crossing's cost: most of
//! it is the kernel remapping the arena's blocks and faulting in their
//! pages. So these are measured by wall clock, in the `shapes` bench's
//! `growth` group. They come from the `rfd-0003-arena-growth` probe in the
//! experiments repository, which stays pinned to the commit its research
//! note measured; these measure Portia as it is.

use portia::{Builder, Cell, CollectionPolicy, Input, Runtime, Source, Stream};

/// Holds the measured build makes.
pub const HOLDS: usize = 100;

/// The arena capacities the cases sit below.
pub const BOUNDARIES: [usize; 2] = [8_192, 16_384];

#[derive(Clone, Copy, Debug)]
pub enum Case {
    Baseline,
    Crossing,
    Reserved,
}

impl Case {
    /// Every case, with the name its benchmark goes by.
    pub const ALL: [(&'static str, Case); 3] = [
        ("baseline", Case::Baseline),
        ("crossing", Case::Crossing),
        ("reserved", Case::Reserved),
    ];

    /// The arena's length after setup, node 0 included, below `boundary`.
    pub fn arena_len(self, boundary: usize) -> usize {
        match self {
            Case::Baseline => boundary - boundary / 4,
            Case::Crossing | Case::Reserved => boundary - HOLDS / 2,
        }
    }
}

/// A runtime ready for the measured build, and the streams it consumes.
pub struct Prepared {
    pub graph: Runtime,
    pub streams: Vec<Stream<u64>>,
    /// Kept so that the measured build's inputs stay as they were made.
    pub inputs: Vec<Input<u64>>,
}

/// The runtime for `case` below `boundary`: filler inputs up to the arena
/// length the case asks for, the last [`HOLDS`] of them the measured
/// build's streams.
pub fn prepare(case: Case, boundary: usize) -> Prepared {
    let mut graph = Runtime::local();
    graph.set_collection_policy(CollectionPolicy::Manual);
    let len = case.arena_len(boundary);
    // Node 0 is the arena's own, so the graph makes one fewer.
    let filler = len - 1 - HOLDS;
    let _filler: Vec<Input<u64>> =
        graph.build(|b| (0..filler).map(|_| b.input::<u64>().1).collect());
    let (streams, inputs) = graph.build(|b| (0..HOLDS).map(|_| b.input::<u64>()).unzip());
    assert_eq!(
        graph.live_nodes(),
        len - 1,
        "the arena is {len} long after setup"
    );
    if let Case::Reserved = case {
        graph.reserve_nodes(HOLDS);
    }
    Prepared {
        graph,
        streams,
        inputs,
    }
}

/// The measured build: a hold on each stream.
pub fn build(p: &mut Prepared) -> Vec<Cell<u64>> {
    let streams = std::mem::take(&mut p.streams);
    p.graph
        .build(|b| streams.into_iter().map(|s| s.hold(b, 0)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `case`'s build at `boundary` grows the arena.
    fn grows(case: Case, boundary: usize) -> bool {
        let mut p = prepare(case, boundary);
        let before = p.graph.arena_capacity();
        build(&mut p);
        p.graph.arena_capacity() != before
    }

    #[test]
    fn only_the_crossing_build_grows_the_arena() {
        for boundary in BOUNDARIES {
            assert!(!grows(Case::Baseline, boundary), "baseline at {boundary}");
            assert!(grows(Case::Crossing, boundary), "crossing at {boundary}");
            assert!(!grows(Case::Reserved, boundary), "reserved at {boundary}");
        }
    }

    #[test]
    fn the_arena_sits_just_below_each_boundary() {
        for boundary in BOUNDARIES {
            let p = prepare(Case::Crossing, boundary);
            assert_eq!(p.graph.arena_capacity(), boundary, "at {boundary}");
        }
    }
}
