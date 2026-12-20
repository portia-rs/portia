//! Instruction-count benchmarks, run in CI as the regression gate.
//!
//! CI runs this twice in one job, first on the base commit and then on the
//! head commit, so the second run is compared against the first. Only the
//! shapes and the collection group have a limit: a benchmark in either that
//! regresses beyond it fails the run, and the pull request, after every
//! benchmark has been compared. The build groups are reported without one,
//! since their counts move with inlining choices elsewhere in the program;
//! `build_benches` says how to read them.

/// A benchmark of one entry in one setting, named for its entrypoint: at
/// `both` sizes, or on a fresh runtime only (`empty`).
///
/// The setup is named through `self::`: from gungraun 0.20, `#[bench]` can't
/// resolve a setup that arrives as a bare `macro_rules!` argument, and a path
/// through `self::` resolves. Each attribute is written out, too: made by a
/// `$(...)*` repetition, gungraun's setup isn't found either.
macro_rules! entry_bench {
    ($name:ident, $entry:ident, $setting:ident, both) => {
        #[library_benchmark]
        #[bench::empty(args = (Size::Empty), setup = self::$entry::<$setting>::setup)]
        #[bench::frame(args = (Size::Frame), setup = self::$entry::<$setting>::setup)]
        fn $name(mut entry: $entry<$setting>) -> $entry<$setting> {
            entry.run();
            black_box(entry)
        }
    };
    ($name:ident, $entry:ident, $setting:ident, empty) => {
        #[library_benchmark]
        #[bench::empty(args = (Size::Empty), setup = self::$entry::<$setting>::setup)]
        fn $name(mut entry: $entry<$setting>) -> $entry<$setting> {
            entry.run();
            black_box(entry)
        }
    };
}

/// One setting's group: a benchmark for every entry at the sizes given,
/// `both` or `empty`, after the group's own benchmarks in brackets.
macro_rules! setting_group {
    (
        $group:ident, $setting:ident, $sizes:tt, [$($own:ident),* $(,)?];
        $(($name:ident, $entry:ident)),* $(,)?
    ) => {
        $(entry_bench!($name, $entry, $setting, $sizes);)*

        library_benchmark_group!(
            name = $group;
            benchmarks = $($own,)* $($name),*
        );
    };
}

/// Every entry, as its benchmark's name and its type, handed to
/// `setting_group!`. A new entry joins this list, and with it every
/// setting's group.
macro_rules! with_entries {
    ($group:ident, $setting:ident, $sizes:tt, [$($own:ident),* $(,)?]) => {
        setting_group!(
            $group, $setting, $sizes, [$($own),*];
            (nothing, Nothings),
            (input, Inputs),
            (input_coalescing, CoalescingInputs),
            (input_cell, InputCells),
            (input_cell_coalescing, CoalescingInputCells),
            (constant, Constants),
            (never, Nevers),
            (cell_loop, CellLoops),
            (state_loop, StateLoops),
            (stream_loop, StreamLoops),
            (share, Shares),
            (node, Nodes),
            (hold, Holds),
            (accumulate, Accumulates),
            (accumulate_mut, AccumulateMuts),
            (scan, Scans),
            (merge, Merges),
            (or_else, OrElses),
            (unzip, Unzips),
            (split, Splits),
            (defer, Defers),
            (construct, Constructs),
            (map_cell, MapCells),
            (map_cell_state, MapStates),
            (lift2, Lift2s),
            (lift6, Lift6s),
            (steps, Steps),
            (steps_with_current, StepsWithCurrents),
            (calm, Calms),
            (switch_cell, SwitchCells),
            (switch_cell_state, SwitchStates),
            (switch_stream, SwitchStreams),
        );
    };
}

mod build_benches;
mod build_portable_benches;
mod build_threaded_benches;
mod collection_benches;
mod shapes_benches;
mod tx_build_benches;
mod tx_build_portable_benches;
mod tx_build_threaded_benches;

use gungraun::main;

use build_benches::build;
use build_portable_benches::build_portable;
use build_threaded_benches::build_threaded;
use collection_benches::collection;
use shapes_benches::shapes;
use tx_build_benches::tx_build;
use tx_build_portable_benches::tx_build_portable;
use tx_build_threaded_benches::tx_build_threaded;

main!(
    library_benchmark_groups = shapes,
    collection,
    build,
    build_threaded,
    build_portable,
    tx_build,
    tx_build_threaded,
    tx_build_portable
);
