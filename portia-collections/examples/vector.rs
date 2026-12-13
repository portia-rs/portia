//! Where a sorted `imbl::Vector` spends its time: the binary search, or
//! the remove and insert in the middle that a move is. The old version is
//! kept alive each time, as the graph keeps it, so nothing is in place.
//! Run with `cargo run --release --example vector`.

use std::hint::black_box;
use std::time::Instant;

fn main() {
    println!(
        "{:>9} {:>10} {:>10} {:>10} {:>22}",
        "n", "search", "remove", "insert", "Vec remove+insert"
    );
    for n in [1_000u64, 10_000, 100_000, 1_000_000] {
        let mut v: imbl::Vector<u64> = (0..n).collect();
        let mut plain: Vec<u64> = (0..n).collect();
        let reps = 20_000u64;
        let mut rng = 12345u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let (mut t_search, mut t_remove, mut t_insert, mut t_plain) = (0u128, 0u128, 0u128, 0u128);
        for _ in 0..reps {
            let before = v.clone(); // the graph keeps the old version alive
            let at = (next() % n) as usize;
            let want = v[at];
            let s = Instant::now();
            let found = v.binary_search_by(|x| x.cmp(&want)).ok();
            t_search += s.elapsed().as_nanos();
            black_box(found);
            let s = Instant::now();
            let x = v.remove(at);
            t_remove += s.elapsed().as_nanos();
            let to = (next() % (n - 1)) as usize;
            let s = Instant::now();
            v.insert(to, x);
            t_insert += s.elapsed().as_nanos();
            black_box(before);
            let s = Instant::now();
            let y = plain.remove(at);
            plain.insert(to, y);
            t_plain += s.elapsed().as_nanos();
        }
        let per = |t: u128| format!("{:.2}µs", t as f64 / reps as f64 / 1_000.0);
        println!(
            "{n:>9} {:>10} {:>10} {:>10} {:>22}",
            per(t_search),
            per(t_remove),
            per(t_insert),
            per(t_plain)
        );
    }
}
