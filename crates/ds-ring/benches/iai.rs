//! Deterministic counter benchmarks (ADR-0022 posture, ds-kit AGENTS.md):
//! iai gates regressions; wall-clock verdicts wait for bench-hub.
#![allow(missing_docs)] // the group macro generates undocumented pub items; bench target only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // benches assert start-state invariants

use std::hint::black_box;

use ds_ring::oracle::{OracleSampleRing, OracleSpsc};
use ds_ring::{SampleRing, SpscRing};
use iai_callgrind::{library_benchmark, library_benchmark_group, main};

/// Bench capacity: large enough that setup dominates once, small enough to
/// stay cache-friendly. Deterministic, no RNG.
const CAP: usize = 1024;

/// `SampleRing` pre-filled to capacity: every `push` evicts.
fn full_sample_ring() -> SampleRing<u64, CAP> {
    let mut ring = SampleRing::<u64, CAP>::new();
    for i in 0..CAP as u64 {
        ring.push(i);
    }
    ring
}

/// `SpscRing` pre-filled to capacity (`CAP` is a power of two).
fn full_spsc_ring() -> SpscRing<u64, CAP> {
    let ring = SpscRing::<u64, CAP>::new();
    for i in 0..CAP as u64 {
        assert_eq!(ring.try_push(i), None, "fill loop cannot exceed capacity");
    }
    ring
}

/// Oracle `SampleRing` pre-filled to capacity.
fn full_oracle_sample_ring() -> OracleSampleRing<u64, CAP> {
    let mut ring = OracleSampleRing::<u64, CAP>::new();
    for i in 0..CAP as u64 {
        ring.push(i);
    }
    ring
}

/// Oracle `SpscRing` queue pre-filled to capacity.
fn full_oracle_spsc_ring() -> OracleSpsc<u64> {
    let mut ring = OracleSpsc::<u64>::new(CAP).expect("CAP > 0");
    for i in 0..CAP as u64 {
        ring.push(i).expect("fill loop cannot exceed capacity");
    }
    ring
}

#[library_benchmark]
#[benches::full(full_sample_ring())]
fn bench_sample_ring_push_evict(mut ring: SampleRing<u64, CAP>) -> u64 {
    // Ring starts full and stays full: every call evicts the oldest.
    ring.push(black_box(1)).expect("full ring always evicts")
}

#[library_benchmark]
#[benches::full(full_spsc_ring())]
fn bench_spsc_push_pop(ring: SpscRing<u64, CAP>) -> u64 {
    // A full ring hands the value straight back (the refusal path,
    // lib.rs try_push contract): `Some(value)` is returned, not stored.
    assert_eq!(
        ring.try_push(black_box(1)),
        Some(1),
        "full ring refuses the push"
    );
    ring.try_pop().expect("the oldest value is present")
}

#[library_benchmark]
#[benches::full(full_oracle_sample_ring())]
fn bench_oracle_sample_ring_push_evict(mut ring: OracleSampleRing<u64, CAP>) -> u64 {
    ring.push(black_box(1))
        .expect("full oracle ring always evicts")
}

#[library_benchmark]
#[benches::full(full_oracle_spsc_ring())]
fn bench_oracle_spsc_push_pop(mut ring: OracleSpsc<u64>) -> u64 {
    // Mirror of bench_spsc_push_pop: the oracle refuses with Err(value)
    // when full, exactly as the real ring refuses with Some(value).
    assert_eq!(
        ring.push(black_box(1)),
        Err(1),
        "full oracle queue refuses the push"
    );
    ring.pop().expect("the oldest value is present")
}

library_benchmark_group!(
    name = bench_rings;
    benchmarks = bench_sample_ring_push_evict, bench_spsc_push_pop, bench_oracle_sample_ring_push_evict, bench_oracle_spsc_push_pop
);
main!(library_benchmark_groups = bench_rings);
