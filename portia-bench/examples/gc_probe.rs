//! Scratch GC probe: how much time collection takes, how long each pause
//! is, and how scattered the arena gets. Not for merging.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::hint::black_box;
use std::rc::Rc;
use std::time::{Duration, Instant};

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use portia::gc_probe::{self, Collection};
use portia::{Anchored, Builder, Cell, Runtime, Source};
use portia_bench::{FanOut, Frame, Shallow};

/// Counts allocations; with `LEAK` set, never frees, so a run's time
/// without `free` bounds what a region allocator could save on that side.
struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static FREES: AtomicU64 = AtomicU64::new(0);
static LEAK: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        FREES.fetch_add(1, Relaxed);
        if !LEAK.load(Relaxed) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

fn report(name: &str, log: &[Collection], total: Duration) {
    let gc: u64 = log.iter().map(|c| c.total_ns()).sum();
    let mut pauses: Vec<u64> = log.iter().map(|c| c.total_ns()).collect();
    pauses.sort_unstable();
    let n = log.len().max(1) as f64;
    let mean = |f: &dyn Fn(&Collection) -> f64| log.iter().map(f).sum::<f64>() / n;
    let phase = |f: &dyn Fn(&Collection) -> u64| {
        100.0 * log.iter().map(f).sum::<u64>() as f64 / gc.max(1) as f64
    };
    println!(
        "{name:<34} total {:>8.1} ms | {:>5} GCs, {:>7.2} ms = {:>5.2}% | pause p50 {:>6.1} us p99 {:>7.1} us max {:>7.1} us",
        total.as_secs_f64() * 1e3,
        log.len(),
        gc as f64 / 1e6,
        100.0 * gc as f64 / total.as_nanos().max(1) as f64,
        pct(&pauses, 0.5) as f64 / 1e3,
        pct(&pauses, 0.99) as f64 / 1e3,
        pauses.last().copied().unwrap_or(0) as f64 / 1e3,
    );
    if !log.is_empty() {
        println!(
            "{:<34} slots {:>8.0} live {:>8.0} freed {:>7.0} (occupancy after {:>5.1}%) | clear {:>4.1}% mark {:>4.1}% sweep {:>4.1}% prune {:>4.1}% | ns/slot {:>5.2}",
            "",
            mean(&|c| c.slots as f64),
            mean(&|c| c.live_before as f64),
            mean(&|c| c.freed as f64),
            100.0 * mean(&|c| (c.live_before - c.freed) as f64 / c.slots as f64),
            phase(&|c| c.clear_ns),
            phase(&|c| c.mark_ns),
            phase(&|c| c.sweep_ns),
            phase(&|c| c.prune_ns),
            gc as f64 / log.iter().map(|c| c.slots as f64).sum::<f64>(),
        );
    }
}

fn timed<R>(f: impl FnOnce() -> R) -> (R, Duration, Vec<Collection>) {
    gc_probe::take();
    let t = Instant::now();
    let r = f();
    let d = t.elapsed();
    (r, d, gc_probe::take())
}

/// W0: the existing shapes, under the default automatic policy, after build.
fn existing_shapes() {
    println!("\n== W0: existing bench shapes, steady state, automatic policy ==");
    let mut s = Shallow::new(true, false);
    let (_, d, log) = timed(|| {
        for k in 0..1_000_000 {
            s.send(k)
        }
    });
    report("shallow/share 1M sends", &log, d);
    let mut f = Frame::new();
    let (_, d, log) = timed(|| {
        for k in 0..2_000 {
            f.frame(k)
        }
    });
    report("frame 2k frames", &log, d);
    let mut fo = FanOut::new();
    let (_, d, log) = timed(|| {
        for k in 0..1_000_000 {
            fo.send(k)
        }
    });
    report("fan_out 1M sends", &log, d);
}

/// Ballast: `n` live holds over one quiet input, built in one build and
/// kept. Live heap that marking walks but no transaction touches.
fn ballast(g: &mut Runtime, n: usize) {
    g.build(|b| {
        let (s, _i) = b.input::<u64>();
        let s = s.share(b);
        (0..n / 2)
            .map(|_| s.map(|x| x + 1).node(b).hold(b, 0u64))
            .collect::<Vec<Cell<u64>>>()
    });
}

/// The index scatter of each screen: distinct 64-byte lines of `Hot` its
/// nodes touch, over the ideal, and the mean jump between consecutive nodes.
type Scatter = Rc<RefCell<Vec<Vec<u32>>>>;

fn scatter_summary(s: &Scatter) -> String {
    let screens = s.borrow();
    let skip = screens.len() / 2; // steady state only
    let tail = &screens[skip..];
    if tail.is_empty() {
        return String::new();
    }
    let mut lines_ratio = 0.0;
    let mut jump = 0.0;
    let mut backwards = 0.0;
    for idx in tail {
        let mut l: Vec<u32> = idx.iter().map(|i| i / 2).collect();
        l.sort_unstable();
        l.dedup();
        lines_ratio += l.len() as f64 / (idx.len() as f64 / 2.0).ceil();
        let jumps: Vec<i64> = idx.windows(2).map(|w| w[1] as i64 - w[0] as i64).collect();
        jump +=
            jumps.iter().map(|j| j.unsigned_abs() as f64).sum::<f64>() / jumps.len().max(1) as f64;
        backwards += jumps.iter().filter(|j| **j < 0).count() as f64 / jumps.len().max(1) as f64;
    }
    let n = tail.len() as f64;
    format!(
        "screen scatter: {:.1}x ideal Hot lines, mean |jump| {:.0} slots, {:.0}% backwards",
        lines_ratio / n,
        jump / n,
        100.0 * backwards / n
    )
}

/// W1–W3: a UI-like churn. Each `show` event constructs a fresh screen of
/// `k` holds driven by `ticks`; a hold of the current screen, switched,
/// keeps only the latest alive. `ticks_per_screen` ticks between screens.
fn screens(
    name: &str,
    k: usize,
    ballast_nodes: usize,
    peak: usize,
    rounds: u64,
    ticks_per_screen: u64,
) {
    screens_with(
        name,
        k,
        ballast_nodes,
        peak,
        rounds,
        ticks_per_screen,
        false,
    )
}

fn screens_with(
    name: &str,
    k: usize,
    ballast_nodes: usize,
    peak: usize,
    rounds: u64,
    ticks_per_screen: u64,
    stress: bool,
) {
    let mut g = Runtime::local();
    if peak > 0 {
        let a: Anchored<Vec<Cell<u64>>> = g.build_anchored(|b| {
            let (s, _i) = b.input::<u64>();
            let s = s.share(b);
            (0..peak / 2)
                .map(|_| s.map(|x| x + 1).node(b).hold(b, 0u64))
                .collect()
        });
        drop(a);
        g.collect_garbage();
    }
    ballast(&mut g, ballast_nodes);
    let scatter: Scatter = Rc::new(RefCell::new(Vec::new()));
    let sc = scatter.clone();
    let (ticks_in, show_in, out) = g.build(move |b| {
        let (ticks, ticks_in) = b.input::<u64>();
        let ticks = ticks.share(b);
        let (show, show_in) = b.input::<u64>();
        let made = show.construct(b, move |b, x: u64| {
            let mut idx = Vec::with_capacity(k);
            let mut c: Cell<u64> = ticks.map(move |t| t.wrapping_add(x)).hold(b, x);
            idx.push(gc_probe::index_of(&c));
            for _ in 1..k {
                c = ticks.snapshot(c, |t, v| t ^ *v).hold(b, 0u64);
                idx.push(gc_probe::index_of(&c));
            }
            sc.borrow_mut().push(idx);
            c
        });
        b.depends(&made, &[&ticks]);
        let first = b.constant(0u64);
        let current = made.hold(b, first).switch_cell(b);
        (ticks_in, show_in, current)
    });
    g.set_collect_after_every_unit(stress);
    let before = g.statistics();
    let (allocs0, frees0) = (ALLOCS.load(Relaxed), FREES.load(Relaxed));
    let (_, d, log) = timed(|| {
        let mut t = 0;
        for r in 0..rounds {
            g.send(show_in, r);
            for _ in 0..ticks_per_screen {
                t += 1;
                g.send(ticks_in, t);
            }
        }
    });
    black_box(g.sample(out));
    let after = g.statistics();
    let built = rounds as f64 * k as f64;
    println!(
        "{:<34} per screen node: {:.2} allocations, {:.2} frees (whole run, ticks included)",
        "",
        (ALLOCS.load(Relaxed) - allocs0) as f64 / built,
        (FREES.load(Relaxed) - frees0) as f64 / built
    );
    report(name, &log, d);
    let ticks = rounds * ticks_per_screen;
    println!(
        "{:<34} evaluations+commits per tick {:.0} (one live screen is {k}); {:.1} us per tick",
        "",
        ((after.evaluations - before.evaluations) + (after.commits - before.commits)) as f64
            / ticks as f64,
        d.as_secs_f64() * 1e6 / ticks as f64
    );
    println!(
        "{:<34} {} | final slots {} live {}",
        "",
        scatter_summary(&scatter),
        g.probe_slots(),
        g.live_nodes()
    );
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// The frame shape's build, on a runtime of our own.
fn build_frame(g: &mut Runtime, n: usize) -> (Vec<portia::Input<u64>>, Vec<Cell<u64>>) {
    g.build(|b| {
        let (open, _open_in) = b.input_cell(true);
        let mut inputs = Vec::with_capacity(n);
        let mut outs = Vec::with_capacity(n * 4);
        for _ in 0..n {
            let (x, x_in) = b.input::<u64>();
            let x = x.share(b);
            let left = x.map(|v| v + 1).share(b);
            let both = left.merge(b, x.map(|v| v * 2), |l, r| l ^ r).share(b);
            let held = both.hold(b, 0u64);
            let scaled = both.snapshot(held, |v, h| v.wrapping_add(*h)).hold(b, 0u64);
            let odd = both.filter(|v| v % 2 == 1).node(b);
            let odd = odd.hold(b, 0u64);
            let gated = x.gate(open).hold(b, 0u64);
            inputs.push(x_in);
            outs.extend([held, scaled, odd, gated]);
        }
        (inputs, outs)
    })
}

/// W4: does the free list's placement slow a long-lived graph down? The
/// frame shape (`inputs` × 10 nodes), built into a fresh arena next to
/// contiguous ballast, against the same build into an arena that churned
/// groups with random lifetimes first, holding the same live ballast.
fn locality(inputs: usize, churn_groups: usize, frames: u64) {
    println!(
        "\n== W4: frame shape ({} nodes) in a fresh vs churned arena ==",
        inputs * 10
    );
    // Churned: groups of 2 nodes with random lifetimes over many rounds.
    let mut g = Runtime::local();
    g.set_collection_policy(portia::CollectionPolicy::Manual);
    let mut rng = Lcg(42);
    let mut alive: VecDeque<(u64, Anchored<Cell<u64>>)> = VecDeque::new();
    let rounds = 60u64;
    for r in 0..rounds {
        for _ in 0..churn_groups / rounds as usize {
            let a = g.build_anchored(|b| {
                let (s, _i) = b.input::<u64>();
                s.map(|x| x + 1).hold(b, 0u64)
            });
            let life = 1 + rng.next() % 40;
            alive.push_back((r + life, a));
        }
        alive.retain(|(death, _)| *death > r);
        g.collect_garbage();
    }
    // Free a random third, so the frame lands in holes rather than at the end.
    alive.retain(|_| rng.next() % 3 != 0);
    g.collect_garbage();
    let ballast_live = g.live_nodes();
    let slots = g.probe_slots();
    let free = g.probe_free();
    let (ins, outs) = build_frame(&mut g, inputs);
    let mut idx: Vec<u32> = outs.iter().map(gc_probe::index_of).collect();
    let spread = {
        let jumps: Vec<i64> = idx.windows(2).map(|w| w[1] as i64 - w[0] as i64).collect();
        let back = jumps.iter().filter(|j| **j < 0).count() as f64 / jumps.len() as f64;
        idx.sort_unstable();
        format!(
            "frame outs span {} slots, {:.0}% backwards jumps",
            idx.last().unwrap() - idx[0],
            back * 100.0
        )
    };
    println!(
        "churned: ballast live {ballast_live}, arena {slots} slots, free {free} before frame build, {} after; {spread}",
        g.probe_slots()
    );

    // Fresh: same live ballast, built contiguously, then the frame.
    let mut f = Runtime::local();
    f.set_collection_policy(portia::CollectionPolicy::Manual);
    let _keep: Vec<Anchored<Cell<u64>>> = (0..ballast_live / 2)
        .map(|_| {
            f.build_anchored(|b| {
                let (s, _i) = b.input::<u64>();
                s.map(|x| x + 1).hold(b, 0u64)
            })
        })
        .collect();
    let (fins, fouts) = build_frame(&mut f, inputs);
    let fidx: Vec<u32> = fouts.iter().map(gc_probe::index_of).collect();
    println!(
        "fresh:   ballast live {}, arena {} slots; frame outs span {} slots",
        f.live_nodes() - inputs * 10 - 2,
        f.probe_slots(),
        fidx.iter().max().unwrap() - fidx.iter().min().unwrap()
    );

    for trial in 0..5 {
        for (name, rt, ins) in [("churned", &mut g, &ins), ("fresh", &mut f, &fins)] {
            let t = Instant::now();
            for k in 0..frames {
                rt.transaction(|tx| {
                    for (i, input) in ins.iter().enumerate() {
                        tx.send(*input, k + i as u64);
                    }
                });
            }
            let d = t.elapsed();
            println!(
                "  trial {trial} {name:<8} {:>8.1} ns/node-input",
                d.as_nanos() as f64 / (frames as f64 * inputs as f64)
            );
        }
    }
    black_box((&outs, &fouts));
}

fn main() {
    let which: Vec<String> = std::env::args().skip(1).collect();
    let on = |w: &str| which.is_empty() || which.iter().any(|a| a == w);
    if on("w0") {
        existing_shapes();
    }
    if on("w1") {
        println!("\n== W1: screen churn, small live set ==");
        screens("k=10, 1 tick/screen", 10, 0, 0, 200_000, 1);
        screens("k=100, 1 tick/screen", 100, 0, 0, 20_000, 1);
        screens("k=100, 10 ticks/screen", 100, 0, 0, 20_000, 10);
    }
    if on("w2") {
        println!("\n== W2: screen churn next to a large static live set ==");
        for b in [0, 10_000, 100_000] {
            let rounds = if b >= 100_000 { 3_000 } else { 10_000 };
            screens_with(
                &format!("k=100, ballast {b}, automatic"),
                100,
                b,
                0,
                rounds,
                1,
                false,
            );
            screens_with(
                &format!("k=100, ballast {b}, every unit"),
                100,
                b,
                0,
                rounds,
                1,
                true,
            );
        }
    }
    if on("w3") {
        println!("\n== W3: screen churn after a transient peak (arena never shrinks) ==");
        for p in [0, 100_000, 1_000_000] {
            screens(&format!("k=100, peak {p} then freed"), 100, 0, p, 5_000, 1);
        }
    }
    if on("w5") {
        println!(
            "\n== W5: what freeing costs: screen churn, small live set, with and without free =="
        );
        for leak in [false, true, false, true] {
            LEAK.store(leak, Relaxed);
            screens(
                if leak {
                    "k=100, free is a no-op"
                } else {
                    "k=100, system free"
                },
                100,
                0,
                0,
                10_000,
                1,
            );
        }
        LEAK.store(false, Relaxed);
    }
    if on("w4") {
        locality(10_000, 600_000, 200);
    }
}
