//! Time per transaction, with five edits a transaction, as the collection
//! grows: through source, filter and map with a `listen_collection`
//! listener (keyed); the same and a sorted view with a list view's
//! listener (sorted); and that whole pipeline done from scratch in one
//! read-through cell. Run with `cargo run --release --example scaling`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use imbl::OrdMap;
use portia::Leaf;
use portia::prelude::*;
use portia_collections::keyed::{Map, filter, listen_collection, map_values};
use portia_collections::positional::{Heard, listen_list, sorted_by};

type Edits = Vec<(u32, u32)>;

const EDITS: u32 = 5;

/// The source: `n` entries, fed batches of puts.
fn source(b: &mut BuildContext, n: u32) -> (Input<Edits>, Cell<Map<u32, u32>>) {
    let (edits, edits_in) = b.input::<Edits>();
    let initial: OrdMap<u32, u32> = (0..n).map(|i| (i, i)).collect();
    let map = edits.accumulate(b, Leaf(initial), |edits, m: &Map<u32, u32>| {
        let mut m = m.0.clone();
        for (k, v) in edits {
            m.insert(k, v);
        }
        Leaf(m)
    });
    (edits_in, map)
}

/// Transaction `t`'s edits: five keys spread over the range.
fn batch(t: u32, n: u32) -> Edits {
    (0..EDITS)
        .map(|j| ((t.wrapping_mul(7_919) + j * 104_729) % n, t + j))
        .collect()
}

fn per_transaction(rt: &mut Runtime, edits_in: Input<Edits>, n: u32, reps: u32) -> Duration {
    let start = Instant::now();
    for t in 0..reps {
        rt.send(edits_in, batch(t, n));
    }
    start.elapsed() / reps
}

/// Source, filter and map.
fn labels(b: &mut BuildContext, n: u32) -> (Input<Edits>, Cell<Map<u32, u64>>) {
    let (edits_in, source) = source(b, n);
    let kept = filter(b, source, |_, v| v % 3 != 0);
    let labels = map_values(b, kept, |k, v| u64::from(*v) * 1_000 + u64::from(k % 1_000));
    (edits_in, labels)
}

fn keyed(n: u32, reps: u32) -> Duration {
    let mut rt = Runtime::local();
    let (edits_in, labels) = rt.build(|b| labels(b, n));
    listen_collection(&mut rt, labels, |heard| {
        black_box(matches!(
            heard,
            portia_collections::keyed::Heard::Changes(_)
        ));
    })
    .keep();
    per_transaction(&mut rt, edits_in, n, reps)
}

fn sorted(n: u32, reps: u32) -> Duration {
    let mut rt = Runtime::local();
    let (edits_in, list) = rt.build(|b| {
        let (edits_in, labels) = labels(b, n);
        (edits_in, sorted_by(b, labels, |_, label| *label))
    });
    listen_list(&mut rt, list, |heard| match heard {
        Heard::Snapshot(s) => {
            black_box(s.len());
        }
        Heard::Edits(e) => {
            black_box(e.len());
        }
    })
    .keep();
    per_transaction(&mut rt, edits_in, n, reps)
}

fn from_scratch(n: u32, reps: u32) -> Duration {
    let mut rt = Runtime::local();
    let (edits_in, rows) = rt.build(|b| {
        let (edits_in, source) = source(b, n);
        let rows = source.map_cell(b, |m: &Map<u32, u32>| {
            let mut rows: Vec<(u64, u32)> = m
                .iter()
                .filter(|(_, v)| *v % 3 != 0)
                .map(|(k, v)| (u64::from(*v) * 1_000 + u64::from(k % 1_000), *k))
                .collect();
            rows.sort_unstable();
            Leaf(rows)
        });
        (edits_in, rows)
    });
    rt.listen_cell(rows, |r: &Leaf<Vec<(u64, u32)>>| {
        black_box(r.len());
    })
    .keep();
    per_transaction(&mut rt, edits_in, n, reps)
}

fn main() {
    println!(
        "{:>9} {:>12} {:>12} {:>14}",
        "n", "keyed", "sorted", "from scratch"
    );
    for n in [1_000u32, 10_000, 100_000, 1_000_000] {
        let fresh_reps = (2_000_000 / n).clamp(3, 500);
        println!(
            "{n:>9} {:>12?} {:>12?} {:>14?}",
            keyed(n, 2_000),
            sorted(n, 2_000),
            from_scratch(n, fresh_reps),
        );
    }
}
