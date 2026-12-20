//! What an arena that has been through collections costs a graph built
//! into it (portia-rs/portia#26).
//!
//! A long-running program's arena isn't fresh. Collection frees slots
//! among live ones, and a new node takes the oldest freed slot before the
//! arena grows, so a graph built late lands in holes spread across the
//! whole arena rather than in consecutive slots. Each case here builds the
//! frame shape, with [`INPUTS`] inputs, next to the same live ballast, and
//! the `shapes` bench's `aged` group measures its frames:
//!
//! - [`Case::Fresh`]: the ballast built contiguously, then the frame after
//!   it. What every other benchmark measures.
//! - [`Case::Aged`]: the ballast is what survives the [`Ager`]'s rounds of
//!   groups with random lifetimes, and the frame lands in the holes left
//!   among it.
//! - [`Case::Filled`]: the control. The same aging, then filler in every
//!   hole, so the frame lands at the end in consecutive slots, and then
//!   the filler is collected. Its history and live set are `Aged`'s; only
//!   the frame's placement in the arena differs. If `Filled` runs like
//!   `Aged`, the gap is something else an aged runtime carries.
//!
//! Collection is manual throughout, so no collection lands in a measured
//! frame. The gap is cache misses, not work, so it's measured by wall
//! clock: an instruction count would call the three cases equal.
//!
//! **What it showed first.** On a 4-vCPU VM with a 260 MiB L3, over five
//! runs, `aged` took about 6 times as long as `fresh`, 26 to 32 ms a frame
//! against 4.2 to 5.7 ms, and held steady. `filled` didn't: 6 to 21 ms,
//! moving between runs of the same binary, whatever order the cases ran
//! in. So placement in the arena isn't the whole gap. The likeliest rest
//! is where the nodes' boxes are: each node's values and program are
//! separate allocations, an aged heap scatters them too, and filling the
//! arena's holes doesn't fill the allocator's. The probe that motivated
//! this put the frame in the same slots after aging with one build a group
//! instead of one a round, and measured 2.5 times, not 6, which points
//! the same way. Telling the two apart needs the boxes' addresses, which
//! this doesn't measure.

use portia::{Anchored, Builder, Cell, CollectionPolicy, Input, Runtime, Source};

use crate::Frame;

/// Inputs of the frame shape each case builds: 100,000 nodes, enough that
/// its scattered nodes don't fit in a core's cache.
pub const INPUTS: usize = 10_000;

/// How the arena is aged: rounds of new groups, each group a quiet input
/// and a hold on it, two nodes, that lives a random number of rounds;
/// a collection after each round's deaths; and then a random fraction of
/// the survivors dropped, so the holes are enough for the frame.
///
/// The gap depends on how many holes there are and how they're spread, so
/// these are a choice to write down, not to tune. In the probe that
/// motivated this, a frame with only a fifth of its nodes in holes ran
/// 1.35 times as long as fresh, and one with all of them, 2.5 times.
#[derive(Clone, Copy, Debug)]
pub struct Ager {
    pub rounds: u64,
    pub groups_per_round: usize,
    /// A group lives from one round to this many.
    pub max_life: u64,
    /// One survivor in this many is dropped at the end.
    pub drop_one_in: u64,
    pub seed: u64,
}

impl Ager {
    /// What the `aged` group measures with: 600,000 groups made, about
    /// 137,000 surviving, in an arena of about 430,000 slots, with about
    /// 157,000 of them free for the frame.
    pub const BENCH: Ager = Ager {
        rounds: 60,
        groups_per_round: 10_000,
        max_life: 40,
        drop_one_in: 3,
        seed: 42,
    };

    /// Ages `graph`, which must collect only when asked, and returns the
    /// surviving groups' anchors.
    pub fn age(&self, graph: &mut Runtime) -> Vec<Anchored<Cell<u64>>> {
        self.run(graph, groups, |graph| graph.collect_garbage())
    }

    /// How many groups survive aging, found without a runtime.
    pub fn survivors(&self) -> usize {
        self.run(&mut (), |_, n| vec![(); n], |_| {}).len()
    }

    /// The aging itself, over any way of making a round's groups and of
    /// collecting, so that [`survivors`](Ager::survivors) draws the same
    /// lifetimes as [`age`](Ager::age).
    fn run<R, G>(
        &self,
        r: &mut R,
        make: impl Fn(&mut R, usize) -> Vec<G>,
        collect: impl Fn(&mut R),
    ) -> Vec<G> {
        let mut rng = Lcg(self.seed);
        let mut alive: Vec<(u64, G)> = Vec::new();
        for round in 0..self.rounds {
            for group in make(r, self.groups_per_round) {
                alive.push((round + 1 + rng.next() % self.max_life, group));
            }
            alive.retain(|(death, _)| *death > round);
            collect(r);
        }
        alive.retain(|_| !rng.next().is_multiple_of(self.drop_one_in));
        collect(r);
        alive.into_iter().map(|(_, group)| group).collect()
    }
}

/// `n` groups, a quiet input and a hold on it each, made in one build but
/// anchored one by one, so each can be dropped on its own.
fn groups(graph: &mut Runtime, n: usize) -> Vec<Anchored<Cell<u64>>> {
    let (groups, anchor) = graph
        .build_anchored(|b| {
            (0..n)
                .map(|_| b.input::<u64>().0.hold(b, 0u64))
                .collect::<Vec<Cell<u64>>>()
        })
        .into_parts();
    let each = groups.into_iter().map(|g| graph.anchor(g)).collect();
    anchor.unanchor();
    each
}

/// A linear congruential generator, so the aging is the same on every run
/// and platform.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Case {
    Fresh,
    Aged,
    Filled,
}

impl Case {
    /// Every case, with the name its benchmark goes by.
    pub const ALL: [(&'static str, Case); 3] = [
        ("fresh", Case::Fresh),
        ("aged", Case::Aged),
        ("filled", Case::Filled),
    ];
}

/// The frame shape built for a case, and the ballast it sits beside.
pub struct Prepared {
    pub frame: Frame,
    /// The live ballast's anchors, kept so it stays live.
    pub ballast: Vec<Anchored<Cell<u64>>>,
    /// The arena's length just before the frame was built.
    pub arena_before: usize,
}

/// The frame shape with `inputs` inputs, built for `case` beside the
/// ballast `ager` leaves.
pub fn prepare(case: Case, ager: &Ager, inputs: usize) -> Prepared {
    let mut graph = Runtime::local();
    graph.set_collection_policy(CollectionPolicy::Manual);
    let ballast = match case {
        Case::Fresh => groups(&mut graph, ager.survivors()),
        Case::Aged | Case::Filled => ager.age(&mut graph),
    };
    let filler: Option<Anchored<Vec<Input<u64>>>> = match case {
        Case::Filled => {
            let holes = graph.free_slots();
            Some(graph.build_anchored(|b| (0..holes).map(|_| b.input::<u64>().1).collect()))
        }
        Case::Fresh | Case::Aged => None,
    };
    let arena_before = graph.arena_len();
    let mut frame = Frame::build_into(graph, inputs);
    if filler.is_some() {
        drop(filler);
        frame.graph.collect_garbage();
    }
    Prepared {
        frame,
        ballast,
        arena_before,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A smaller ager and frame, so the tests run in a debug build: the
    /// same shape of aging, a tenth of the groups.
    const TEST: Ager = Ager {
        groups_per_round: 1_000,
        ..Ager::BENCH
    };
    const TEST_INPUTS: usize = 1_000;

    /// The slots the frame's cells are in.
    fn slots(p: &Prepared) -> Vec<usize> {
        p.frame
            .outs
            .iter()
            .map(|c| p.frame.graph.slot_of(c))
            .collect()
    }

    /// The frame's nodes are consecutive: its cells span no more slots
    /// than the frame has nodes, and none is in the arena as it was.
    fn consecutive(p: &Prepared) -> bool {
        let slots = slots(p);
        let (lo, hi) = (slots.iter().min().unwrap(), slots.iter().max().unwrap());
        *lo >= p.arena_before && hi - lo < 10 * TEST_INPUTS + 2
    }

    #[test]
    fn the_aged_frame_lands_in_holes() {
        let p = prepare(Case::Aged, &TEST, TEST_INPUTS);
        let slots = slots(&p);
        let in_holes = slots.iter().filter(|&&s| s < p.arena_before).count();
        assert!(
            in_holes * 10 >= slots.len() * 9,
            "{in_holes} of {} cells in freed slots",
            slots.len()
        );
        let (lo, hi) = (slots.iter().min().unwrap(), slots.iter().max().unwrap());
        assert!(
            hi - lo > 2 * 10 * TEST_INPUTS,
            "the frame's cells span {} slots, so they aren't spread out",
            hi - lo
        );
    }

    #[test]
    fn the_fresh_and_filled_frames_are_consecutive() {
        for case in [Case::Fresh, Case::Filled] {
            let p = prepare(case, &TEST, TEST_INPUTS);
            assert!(consecutive(&p), "{case:?}");
        }
    }

    #[test]
    fn every_case_has_the_same_live_count() {
        let live: Vec<usize> = Case::ALL
            .iter()
            .map(|&(_, case)| prepare(case, &TEST, TEST_INPUTS).frame.graph.live_nodes())
            .collect();
        assert_eq!(live[0], live[1], "fresh and aged");
        assert_eq!(live[1], live[2], "aged and filled");
        assert_eq!(live[0], 2 * TEST.survivors() + 2 + 10 * TEST_INPUTS);
    }
}
