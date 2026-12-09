//! Deterministic counter benchmarks (ADR-0022).
#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::hint::black_box;

use ds_arena::Arena;
use iai_callgrind::{library_benchmark, library_benchmark_group, main};

#[library_benchmark]
fn bench_alloc_64b_reset_cycle() -> usize {
    let mut arena = Arena::new(8192);
    let mut total = 0usize;
    for _ in 0..32 {
        let slot = arena.alloc(black_box(64), 8).expect("fits");
        total += slot.len();
        arena.reset();
        total += arena.live();
    }
    total
}

library_benchmark_group!(
    name = bench_arena;
    benchmarks = bench_alloc_64b_reset_cycle
);
main!(library_benchmark_groups = bench_arena);
