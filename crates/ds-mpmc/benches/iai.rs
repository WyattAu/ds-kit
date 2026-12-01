//! Deterministic counter benchmarks (ADR-0022).
#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use ds_mpmc::MpmcQueue;
use iai_callgrind::{black_box, library_benchmark, library_benchmark_group, main};

#[library_benchmark]
fn bench_push_pop_roundtrip() -> Option<u64> {
    let q = MpmcQueue::<u64, 8>::new();
    let refused = q.try_push(black_box(42));
    assert_eq!(refused, None, "accepted on empty");
    q.try_pop()
}

library_benchmark_group!(
    name = bench_mpmc;
    benchmarks = bench_push_pop_roundtrip
);
main!(library_benchmark_groups = bench_mpmc);
