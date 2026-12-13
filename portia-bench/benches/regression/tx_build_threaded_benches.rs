//! What building costs at transaction time, on `Threaded`: every entry
//! `build_benches` measures, with its N calls made by a construct's closure
//! in the transaction that fires it, on a fresh runtime. The reasons, and
//! the coverage list, are in `build_benches`.

use gungraun::{library_benchmark, library_benchmark_group};
use std::hint::black_box;

use portia::Threaded;
use portia_bench::build::*;

type TxThreaded = Tx<Threaded>;

with_entries!(tx_build_threaded, TxThreaded, empty, []);
