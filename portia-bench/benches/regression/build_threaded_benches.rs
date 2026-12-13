//! What building costs on `Threaded`: every entry `build_benches` measures
//! on `Local`, on a fresh runtime. The reasons, and the coverage list, are
//! in `build_benches`.

use gungraun::{library_benchmark, library_benchmark_group};
use std::hint::black_box;

use portia::Threaded;
use portia_bench::build::*;

with_entries!(build_threaded, Threaded, empty, []);
