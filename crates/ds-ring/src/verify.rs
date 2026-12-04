//! Kani verification harnesses (A3 proof tier, model checking).
//!
//! Single-threaded, pure invariants only: construction, sequential
//! push/pop transitions on owned values, and capacity/wraparound
//! accounting, checked exhaustively over symbolic values. The crate's
//! concurrency claims (the SPSC acquire/release protocol) stay with
//! the loom model in `tests/loom_spsc.rs` — kani does not model
//! interleaved execution here. Run with `cargo kani` from the crate
//! directory; results are recorded in REQUIREMENTS.md.
//!
//! Properties (4-slot rings, loops ≤ 2·CAP):
//! - P1 round trip: one `try_push` then `try_pop` on an owned
//!   [`SpscRing`] returns the same symbolic value, then `None`.
//! - P2 capacity accounting: [`SampleRing`] accepts CAP pushes and
//!   evicts the oldest on push CAP+1; [`SpscRing`] hands the value
//!   back at full and drains FIFO to empty.
//! - P3 wraparound: two full laps of push/pop keep occupancy ≤ CAP,
//!   preserve FIFO order, and end empty (the index/lap math never
//!   leaves range).
//! - P4 FIFO order: [`SampleRing`] iteration and `last` agree with
//!   push order for up to CAP symbolic values.
#![allow(dead_code)] // proof-tier file: compiled only under cfg(kani), helpers unused by the lib

use crate::{SampleRing, SpscRing};

/// P1: one push then one pop round-trips the symbolic value exactly,
/// and the drained ring reports empty (owned `SpscRing`, no threads).
#[kani::proof]
#[kani::unwind(8)]
fn spsc_push_then_pop_round_trips() {
    let ring = SpscRing::<u64, 4>::new();
    let v: u64 = kani::any();
    assert!(
        ring.try_push(v).is_none(),
        "a fresh 4-slot ring must accept a push"
    );
    assert_eq!(
        ring.try_pop(),
        Some(v),
        "pop must return exactly the pushed value"
    );
    assert!(ring.try_pop().is_none(), "a drained ring must be empty");
    assert!(ring.is_empty(), "len accounting must agree with try_pop");
}

/// P2 (SampleRing): four pushes are all accepted (no eviction) and
/// report full; the fifth push evicts the oldest value and keeps len
/// at CAP with `last` on the newest.
#[kani::proof]
#[kani::unwind(8)]
fn sample_ring_full_at_cap_and_evicts_oldest() {
    let mut ring = SampleRing::<u64, 4>::new();
    let (a, b, c, d) = (kani::any(), kani::any(), kani::any(), kani::any());
    assert_eq!(ring.push(a), None, "push 1 must be accepted");
    assert_eq!(ring.push(b), None, "push 2 must be accepted");
    assert_eq!(ring.push(c), None, "push 3 must be accepted");
    assert_eq!(ring.push(d), None, "push 4 must be accepted");
    assert_eq!(ring.len(), 4, "four accepted pushes must report full");
    assert!(!ring.is_empty(), "full ring must not report empty");
    let e: u64 = kani::any();
    assert_eq!(
        ring.push(e),
        Some(a),
        "push on a full ring must evict the oldest value"
    );
    assert_eq!(ring.len(), 4, "an evicting push must keep len at CAP");
    assert_eq!(ring.last(), Some(&e), "newest value must be observable");
}

/// P2 (SpscRing): CAP pushes are all accepted; push CAP+1 hands the
/// unchanged value back without changing accounting; CAP pops return
/// the values FIFO, then `None`.
#[kani::proof]
#[kani::unwind(12)]
fn spsc_full_backpressure_and_fifo_drain() {
    let ring = SpscRing::<u64, 4>::new();
    let vals = [kani::any(), kani::any(), kani::any(), kani::any()];
    for x in vals {
        assert!(ring.try_push(x).is_none(), "fill pushes must be accepted");
    }
    assert_eq!(ring.len(), 4, "CAP accepted pushes must report len == CAP");
    let back = ring.try_push(0xDEAD);
    assert_eq!(
        back,
        Some(0xDEAD),
        "a full ring must hand the unchanged value back"
    );
    assert_eq!(
        ring.len(),
        4,
        "a rejected push must not change the accounting"
    );
    for x in vals {
        assert_eq!(ring.try_pop(), Some(x), "drain must be FIFO");
    }
    assert!(ring.try_pop().is_none(), "CAP pops must empty the ring");
    assert!(ring.is_empty(), "len accounting must report empty at drain");
}

/// P3: two full laps of push-then-pop over a 4-slot ring — occupancy
/// never exceeds CAP, FIFO order holds across the wraparound (the
/// sequence/lap math stays in range), and the ring ends empty.
#[kani::proof]
#[kani::unwind(12)]
fn spsc_wraparound_two_laps_stay_in_range() {
    let ring = SpscRing::<u64, 4>::new();
    for i in 0u64..8 {
        assert!(
            ring.len() <= 4,
            "occupancy must never exceed CAP across laps"
        );
        assert!(
            ring.try_push(i).is_none(),
            "push after pop must be accepted"
        );
        assert_eq!(
            ring.try_pop(),
            Some(i),
            "FIFO order must hold across the wraparound"
        );
    }
    assert!(ring.try_pop().is_none(), "two balanced laps must end empty");
    assert!(
        ring.is_empty(),
        "len accounting must agree after wraparound"
    );
}

/// P4: up to CAP symbolic pushes — `iter` walks exactly the live
/// values oldest-first (== push order), `len` matches the pushed
/// count, and `last` is the newest.
#[kani::proof]
#[kani::unwind(12)]
fn sample_ring_iter_is_fifo_oldest_first() {
    let mut ring = SampleRing::<u64, 4>::new();
    let (v0, v1, v2, v3) = (kani::any(), kani::any(), kani::any(), kani::any());
    let vals = [v0, v1, v2, v3];
    for (i, x) in vals.iter().enumerate() {
        assert_eq!(ring.push(*x), None, "fill push must be accepted");
        assert_eq!(ring.len(), i + 1, "len must track accepted pushes");
    }
    assert_eq!(ring.last(), Some(&v3), "last must be the newest value");
    for (i, x) in ring.iter().enumerate() {
        assert_eq!(
            x, &vals[i],
            "iteration must be oldest-first, i.e. push order"
        );
    }
    assert_eq!(
        ring.iter().count(),
        4,
        "the iterator must yield exactly len values"
    );
}
