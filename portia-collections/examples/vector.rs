//! Where a sorted `imbl::Vector` spends its time: the binary search, or
//! the remove and insert in the middle that a move is; and a move in a
//! `RankVec`, which replaced it, and in a plain `Vec`. The persistent ones
//! keep the old version alive each time, as the graph keeps it, so nothing
//! is in place. Each runs in a loop of its own, over the same positions:
//! interleaved with the `Vec`, whose moves shift megabytes, the trees run
//! with their nodes out of cache, which makes a `RankVec` move four times
//! slower at a million.
//! Run with `cargo run --release --example vector`.

use std::hint::black_box;
use std::time::Instant;

use portia_collections::rank_vec::RankVec;

const REPS: u64 = 20_000;

/// The same `REPS` moves for every structure: from a position in `0..n`
/// to one in the `n - 1` left.
fn moves(n: u64) -> Vec<(usize, usize)> {
    let mut rng = 12345u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    (0..REPS)
        .map(|_| ((next() % n) as usize, (next() % (n - 1)) as usize))
        .collect()
}

fn per(t: u128) -> String {
    format!("{:.2}µs", t as f64 / REPS as f64 / 1_000.0)
}

fn main() {
    println!(
        "{:>9} {:>10} {:>10} {:>10} {:>14} {:>10}",
        "n", "search", "remove", "insert", "RankVec move", "Vec move"
    );
    for n in [1_000u64, 10_000, 100_000, 1_000_000] {
        let moves = moves(n);

        let mut v: imbl::Vector<u64> = (0..n).collect();
        let (mut t_search, mut t_remove, mut t_insert) = (0u128, 0u128, 0u128);
        for &(at, to) in &moves {
            let before = v.clone();
            let want = v[at];
            let s = Instant::now();
            let found = v.binary_search_by(|x| x.cmp(&want)).ok();
            t_search += s.elapsed().as_nanos();
            black_box(found);
            let s = Instant::now();
            let x = v.remove(at);
            t_remove += s.elapsed().as_nanos();
            let s = Instant::now();
            v.insert(to, x);
            t_insert += s.elapsed().as_nanos();
            black_box(before);
        }

        let mut ranked: RankVec<u64> = (0..n).collect();
        let mut t_ranked = 0u128;
        for &(at, to) in &moves {
            let before = ranked.clone();
            let s = Instant::now();
            let x = ranked.remove(at);
            ranked.insert(to, x);
            t_ranked += s.elapsed().as_nanos();
            black_box(before);
        }

        let mut plain: Vec<u64> = (0..n).collect();
        let mut t_plain = 0u128;
        for &(at, to) in &moves {
            let s = Instant::now();
            let x = plain.remove(at);
            plain.insert(to, x);
            t_plain += s.elapsed().as_nanos();
        }

        assert!(ranked.iter().eq(plain.iter()) && v.iter().eq(plain.iter()));
        println!(
            "{n:>9} {:>10} {:>10} {:>10} {:>14} {:>10}",
            per(t_search),
            per(t_remove),
            per(t_insert),
            per(t_ranked),
            per(t_plain)
        );
    }
}
