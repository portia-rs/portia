//! Wall-clock benchmarks, run by hand with `cargo bench -p portia-bench --bench shapes`.
//!
//! The bar is a factor of three against the baseline with a realistic
//! payload; the trivial-payload numbers are information.

use std::hint::black_box;

use criterion::{
    BatchSize, BenchmarkId, Criterion, SamplingMode, Throughput, criterion_group, criterion_main,
};
use portia_bench::aged::{self, Ager};
use portia_bench::growth::{self, BOUNDARIES, Case};
use portia_bench::{
    Beside, FanOut, FanOutBaseline, Frame, FrameBaseline, Shallow, ShallowBaseline, Ui, UiBaseline,
    payload,
};

fn the_payload(c: &mut Criterion) {
    c.bench_function("payload", |b| b.iter(|| payload(black_box(7))));
}

fn shallow(c: &mut Criterion) {
    let mut group = c.benchmark_group("shallow");
    for (name, share, heavy) in [
        ("plain", false, false),
        ("share", true, false),
        ("plain_payload", false, true),
        ("share_payload", true, true),
    ] {
        group.bench_function(BenchmarkId::new("portia", name), |b| {
            let mut shape = Shallow::new(share, heavy);
            let mut k = 0u64;
            b.iter(|| {
                k += 1;
                shape.send(black_box(k));
            });
            black_box(shape.value());
        });
    }
    for (name, heavy) in [("trivial", false), ("payload", true)] {
        group.bench_function(BenchmarkId::new("baseline", name), |b| {
            let mut base = ShallowBaseline { held: 0, heavy };
            let mut k = 0u64;
            b.iter(|| {
                k += 1;
                base.send(black_box(k));
                black_box(base.held)
            });
        });
    }
    group.finish();
}

fn frame(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame");
    group.bench_function("portia", |b| {
        let mut shape = Frame::new();
        let mut k = 0u64;
        b.iter(|| {
            k += 1;
            shape.frame(black_box(k));
        });
        black_box(shape.checksum());
    });
    // Information, not held to the bar: the baseline has no transactions.
    for (name, transaction) in [("unbatched_send", false), ("unbatched_transaction", true)] {
        group.bench_function(BenchmarkId::new("portia", name), |b| {
            let mut shape = Frame::new();
            let mut k = 0u64;
            b.iter(|| {
                k += 1;
                if transaction {
                    shape.unbatched_transaction(black_box(k));
                } else {
                    shape.unbatched_send(black_box(k));
                }
            });
            black_box(shape.checksum());
        });
    }
    group.bench_function("baseline", |b| {
        let mut base = FrameBaseline::new();
        let mut k = 0u64;
        b.iter(|| {
            k += 1;
            base.frame(black_box(k));
        });
        black_box(base.checksum());
    });
    group.finish();
}

/// Islands in the graph [`frame_batch`] sends into, and the batch sizes it
/// sends. The graph stays the same size so only the batch size changes.
const BATCH_GRAPH: usize = 10_000;
const BATCH_SIZES: [usize; 7] = [1, 10, 100, 300, 1000, 3000, 10_000];

/// Information, not held to the bar: the frame shape's cost per input
/// against how many inputs send in one transaction, next to the same sends
/// unbatched.
fn frame_batch(c: &mut Criterion) {
    let mut group = c.benchmark_group("frame_batch");
    let mut shape = Frame::with_inputs(BATCH_GRAPH);
    let mut k = 0u64;
    for n in BATCH_SIZES {
        group.throughput(Throughput::Elements(n as u64));
        group.bench_with_input(BenchmarkId::new("batched", n), &n, |b, &n| {
            b.iter(|| {
                k += 1;
                shape.batch(n, black_box(k));
            });
        });
        group.bench_with_input(BenchmarkId::new("unbatched", n), &n, |b, &n| {
            b.iter(|| {
                k += 1;
                shape.unbatched_batch(n, black_box(k));
            });
        });
    }
    black_box(shape.checksum());
    group.finish();
}

fn fan_out(c: &mut Criterion) {
    let mut group = c.benchmark_group("fan_out");
    group.bench_function("portia", |b| {
        let mut shape = FanOut::new();
        let mut k = 0u64;
        b.iter(|| {
            k += 1;
            shape.send(black_box(k));
        });
        black_box(shape.sum());
    });
    group.bench_function("baseline", |b| {
        let mut base = FanOutBaseline::new();
        let mut k = 0u64;
        b.iter(|| {
            k += 1;
            base.send(black_box(k));
        });
        black_box(base.sum());
    });
    group.finish();
}

/// Information, not held to the bar: the UI shape, one screen change and
/// one tick an iteration, under the automatic policy, so each collection's
/// cost, and the dead screens' ticks before it, are spread over the
/// iterations between collections. Beside the frame shape there are about
/// a hundred of those, so a sample needs many more iterations than that to
/// be steady.
fn ui(c: &mut Criterion) {
    let mut group = c.benchmark_group("ui");
    for (name, beside) in [("fresh", Beside::Nothing), ("beside_frame", Beside::Frame)] {
        group.bench_function(BenchmarkId::new("portia", name), |b| {
            let mut shape = Ui::new(beside);
            let mut k = 0u64;
            b.iter(|| {
                k += 1;
                shape.show(black_box(k));
                shape.tick(black_box(k));
            });
            black_box(shape.value());
        });
    }
    group.bench_function("baseline", |b| {
        let mut base = UiBaseline::new();
        let mut k = 0u64;
        b.iter(|| {
            k += 1;
            base.show(black_box(k));
            base.tick(black_box(k));
        });
        black_box(base.value());
    });
    group.finish();
}

/// Information, not held to the bar: a build of a hundred holds into an
/// arena a quarter below a capacity boundary (`baseline`), just below it so
/// the build crosses (`crossing`), and just below it with the hundred
/// reserved (`reserved`). Read `crossing` and `reserved` as ratios to
/// `baseline` at the same boundary. See [`portia_bench::growth`].
///
/// Most of a crossing's cost is kernel time, remapping and faulting in
/// pages, which a busy machine makes noisy: run it on an idle one, with
/// CPU boost off, the performance governor, and no updates, backups or
/// other programs running.
///
/// Each build runs on an arena made in `iter_batched`'s setup and hands it
/// back, so neither the setup nor the drop is timed.
fn arena_growth(c: &mut Criterion) {
    let mut group = c.benchmark_group("growth");
    group.sampling_mode(SamplingMode::Flat);
    for boundary in BOUNDARIES {
        for (name, case) in Case::ALL {
            group.bench_function(BenchmarkId::new(name, boundary), |b| {
                b.iter_batched(
                    || growth::prepare(case, boundary),
                    |mut p| {
                        black_box(growth::build(&mut p));
                        p
                    },
                    BatchSize::PerIteration,
                )
            });
        }
    }
    group.finish();
}

/// Information, not held to the bar: frames of the frame shape with
/// [`aged::INPUTS`] inputs, built into a fresh arena next to its ballast,
/// into the holes of an aged one, and at the end of an aged one whose holes
/// were filled first. Read `aged` and `filled` as ratios to `fresh`; see
/// [`portia_bench::aged`].
///
/// Each case is prepared once, at its first sample, which ages an arena of
/// about 430,000 slots, and kept for the samples after it. The gap is cache
/// misses, so like `growth` it wants an idle machine.
fn arena_aged(c: &mut Criterion) {
    let mut group = c.benchmark_group("aged");
    group.sample_size(30);
    for (name, case) in aged::Case::ALL {
        // Prepared at the first sample, so a filter that skips the case
        // skips aging its arena too.
        let mut prepared = None;
        let mut k = 0u64;
        group.bench_function(name, |b| {
            let p = prepared.get_or_insert_with(|| aged::prepare(case, &Ager::BENCH, aged::INPUTS));
            b.iter(|| {
                k += 1;
                p.frame.frame(black_box(k));
            })
        });
        if let Some(p) = prepared {
            black_box(p.frame.checksum());
        }
    }
    group.finish();
}

criterion_group!(
    benches,
    the_payload,
    shallow,
    frame,
    frame_batch,
    fan_out,
    ui,
    arena_growth,
    arena_aged
);
criterion_main!(benches);
