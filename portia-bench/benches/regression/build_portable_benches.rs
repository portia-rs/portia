//! What building costs through `Portable`, over a `Threaded` runtime: every
//! entry `build_benches` measures on `Local`, on a fresh runtime, with its
//! calls made through one `portable()` a build. The reasons, and the
//! coverage list, are in `build_benches`.

use gungraun::{library_benchmark, library_benchmark_group};
use std::hint::black_box;

use portia_bench::build::*;

with_entries!(build_portable, PortableThreaded, empty, []);
