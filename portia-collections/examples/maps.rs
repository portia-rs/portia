//! `imbl::OrdMap` against `RankMap` at what a keyed collection does to its
//! map each transaction: look a key up, update a value, remove a key and
//! put it back, and diff the version before against the version after five
//! updates. Each edit keeps the old version alive, as the graph keeps it,
//! so nothing is in place; each structure and operation runs in a loop of
//! its own. Times are per operation, and per entry for the build.
//! Run with `cargo run --release --example maps`.

use std::hint::black_box;
use std::time::Instant;

use imbl::OrdMap;
use portia_collections::rank_map::RankMap;

const REPS: usize = 20_000;

/// What a benchmark needs of a map.
trait Bench: Clone {
    const NAME: &'static str;
    fn build(n: u32) -> Self;
    fn get(&self, k: u32) -> Option<&u32>;
    fn insert(&mut self, k: u32, v: u32);
    fn remove(&mut self, k: u32);
    fn diff_len(&self, other: &Self) -> usize;
}

impl Bench for OrdMap<u32, u32> {
    const NAME: &'static str = "OrdMap";
    fn build(n: u32) -> Self {
        (0..n).map(|k| (k, k)).collect()
    }
    fn get(&self, k: u32) -> Option<&u32> {
        OrdMap::get(self, &k)
    }
    fn insert(&mut self, k: u32, v: u32) {
        OrdMap::insert(self, k, v);
    }
    fn remove(&mut self, k: u32) {
        OrdMap::remove(self, &k);
    }
    fn diff_len(&self, other: &Self) -> usize {
        self.diff(other).count()
    }
}

impl Bench for RankMap<u32, u32> {
    const NAME: &'static str = "RankMap";
    fn build(n: u32) -> Self {
        (0..n).map(|k| (k, k)).collect()
    }
    fn get(&self, k: u32) -> Option<&u32> {
        RankMap::get(self, &k)
    }
    fn insert(&mut self, k: u32, v: u32) {
        RankMap::insert(self, k, v);
    }
    fn remove(&mut self, k: u32) {
        RankMap::remove(self, &k);
    }
    fn diff_len(&self, other: &Self) -> usize {
        self.diff(other).count()
    }
}

/// The same keys for every structure, spread over `0..n`.
fn keys(n: u32) -> Vec<u32> {
    let mut rng = 12345u64;
    (0..REPS)
        .map(|_| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng % u64::from(n)) as u32
        })
        .collect()
}

fn micros(nanos: u128, count: usize) -> String {
    format!("{:.2}µs", nanos as f64 / count as f64 / 1_000.0)
}

fn run<M: Bench>(n: u32, keys: &[u32]) {
    let s = Instant::now();
    let mut map = M::build(n);
    let build = s.elapsed().as_nanos();

    let s = Instant::now();
    for &k in keys {
        black_box(map.get(k));
    }
    let get = s.elapsed().as_nanos();

    let mut update = 0;
    for (i, &k) in keys.iter().enumerate() {
        let before = map.clone();
        let s = Instant::now();
        map.insert(k, i as u32);
        update += s.elapsed().as_nanos();
        black_box(before);
    }

    let mut out_and_in = 0;
    for &k in keys {
        let before = map.clone();
        let s = Instant::now();
        map.remove(k);
        map.insert(k, k);
        out_and_in += s.elapsed().as_nanos();
        black_box(before);
    }

    let mut diff = 0;
    for (t, batch) in keys.chunks(5).enumerate() {
        let before = map.clone();
        for &k in batch {
            map.insert(k, t as u32 + n);
        }
        let s = Instant::now();
        black_box(before.diff_len(&map));
        diff += s.elapsed().as_nanos();
    }

    println!(
        "{n:>9} {:>8} {:>11} {:>9} {:>9} {:>14} {:>12}",
        M::NAME,
        micros(build, n as usize),
        micros(get, REPS),
        micros(update, REPS),
        micros(out_and_in, REPS),
        micros(diff, REPS / 5),
    );
}

fn main() {
    println!(
        "{:>9} {:>8} {:>11} {:>9} {:>9} {:>14} {:>12}",
        "n", "", "build/entry", "get", "update", "remove+insert", "diff of 5"
    );
    for n in [1_000u32, 10_000, 100_000, 1_000_000] {
        let keys = keys(n);
        run::<OrdMap<u32, u32>>(n, &keys);
        run::<RankMap<u32, u32>>(n, &keys);
    }
}
