//! The benchmark shapes driven through transactions, each with its build
//! included.

use gungraun::{
    Callgrind, EventKind, LibraryBenchmarkConfig, library_benchmark, library_benchmark_group,
};
use std::hint::black_box;

use portia::CollectionPolicy;
use portia_bench::{Beside, FanOut, Frame, Shallow, Ui};

// A thousand transactions of the shallow shape, build included.
#[library_benchmark]
#[bench::plain(false)]
#[bench::share(true)]
fn shallow(share: bool) -> u64 {
    let mut shape = Shallow::new(share, false);
    for k in 0..1000 {
        shape.send(black_box(k));
    }
    black_box(shape.value())
}

// Ten frames of the frame shape, build included.
#[library_benchmark]
fn frame() -> u64 {
    let mut shape = Frame::new();
    for k in 0..10 {
        shape.frame(black_box(k));
    }
    black_box(shape.checksum())
}

// Ten frames' worth of sends to the frame shape, one transaction per send,
// build included: through `send`, or through `transaction` with one send.
#[library_benchmark]
#[bench::send(false)]
#[bench::transaction(true)]
fn frame_unbatched(transaction: bool) -> u64 {
    let mut shape = Frame::new();
    for k in 0..10 {
        if transaction {
            shape.unbatched_transaction(black_box(k));
        } else {
            shape.unbatched_send(black_box(k));
        }
    }
    black_box(shape.checksum())
}

// A thousand transactions of the fan-out shape, build included.
#[library_benchmark]
fn fan_out() -> u64 {
    let mut shape = FanOut::new();
    for k in 0..1000 {
        shape.send(black_box(k));
    }
    black_box(shape.sum())
}

/// Screen changes in one measured run of the UI shape.
const UI_SCREENS: u64 = 150;

/// The UI shape beside `beside`, driven until a collection has just run,
/// so the measured run starts at the same point in the automatic policy's
/// cycle whatever its length. A collection after a screen change frees at
/// least two screens, the one before and the blank or an older screen, so
/// the live count falls; one that only adds a screen never does.
fn ui_setup(beside: Beside, ticks: u64) -> (Ui, u64) {
    ui_setup_with(beside, ticks, CollectionPolicy::Automatic)
}

/// Prototype: [`ui_setup`] under the generational policy.
fn ui_setup_generational(beside: Beside, ticks: u64) -> (Ui, u64) {
    ui_setup_with(beside, ticks, CollectionPolicy::Generational)
}

fn ui_setup_with(beside: Beside, ticks: u64, policy: CollectionPolicy) -> (Ui, u64) {
    let mut shape = Ui::new(beside);
    shape.graph.set_collection_policy(policy);
    let mut x = 0;
    loop {
        let before = shape.graph.live_nodes();
        shape.show(x);
        x += 1;
        if shape.graph.live_nodes() < before {
            return (shape, ticks);
        }
    }
}

// 150 screen changes of the UI shape, each followed by `ticks` ticks,
// build excluded, starting just after a collection. On a fresh runtime a
// collection comes every other screen; beside the frame shape, about
// every hundred, so one lands near the middle of the run and the dead
// screens before it run on every tick. Beside a ticking frame, each tick is
// also one of the frame shape's frames, about 3.1M instructions of it. The
// shape is returned so that freeing it isn't measured.
#[library_benchmark]
#[bench::fresh(args = (Beside::Nothing, 1), setup = ui_setup)]
#[bench::fresh_ten_ticks(args = (Beside::Nothing, 10), setup = ui_setup)]
#[bench::beside_frame(args = (Beside::Frame, 1), setup = ui_setup)]
#[bench::fresh_generational(args = (Beside::Nothing, 1), setup = ui_setup_generational)]
#[bench::fresh_ten_ticks_generational(args = (Beside::Nothing, 10), setup = ui_setup_generational)]
#[bench::beside_frame_generational(args = (Beside::Frame, 1), setup = ui_setup_generational)]
#[bench::beside_ticking_frame(args = (Beside::TickingFrame, 1), setup = ui_setup)]
#[bench::beside_ticking_frame_generational(
    args = (Beside::TickingFrame, 1),
    setup = ui_setup_generational
)]
fn ui(input: (Ui, u64)) -> Ui {
    let (mut shape, ticks) = input;
    let mut t = 0;
    for x in 0..UI_SCREENS {
        shape.show(black_box(x));
        for _ in 0..ticks {
            t += 1;
            shape.tick(black_box(t));
        }
    }
    black_box(shape)
}

// The gate's limit is on this group and the collection group. The shapes
// are whole workloads, where an inlining change moves a count by under
// 0.2%; the build benchmarks' counts move by up to 12% when a function
// gains a second caller, so they are reported without a limit (see
// `build_benches`).
library_benchmark_group!(
    name = shapes;
    config = LibraryBenchmarkConfig::default()
        .tool(Callgrind::default().soft_limits([(EventKind::Ir, 5.0)]));
    benchmarks = shallow, frame, frame_unbatched, fan_out, ui
);
