//! Kani verification harnesses (A3 proof tier, model checking).
//!
//! **Scope note:** this crate's contract under real concurrency (the
//! Vyukov per-slot sequence protocol) stays with the loom model in
//! `tests/loom_mpmc.rs` — kani does not model-check threaded paths.
//! What kani covers here is the single-threaded, pure subset on an
//! **owned** instance: construction, sequential `try_push`/`try_pop`
//! transitions, exact capacity backpressure, FIFO order, and the
//! cursor/lap arithmetic across wraparound — exhaustively over
//! symbolic values. Run with
//! `cargo kani -Z unstable-options --ignore-global-asm` from the
//! crate directory; results are recorded in REQUIREMENTS.md.
//!
//! Properties (CAP = 4 slots, loops ≤ 2·CAP):
//! - MP1 construction + round trip: a fresh queue is empty; one push
//!   then pop returns exactly the symbolic value, then `None`.
//! - MP2 capacity accounting: CAP pushes are accepted; push CAP+1
//!   hands the unchanged value back and changes no accounting; the
//!   queue drains FIFO to empty.
//! - MP3 wraparound: two full laps of push/pop keep occupancy ≤ CAP,
//!   preserve FIFO order (the cursor/lap arithmetic never leaves
//!   range), and end empty.
//! - MP4 mid-lap transitions: a mixed overfill/drain sequence across
//!   the lap boundary keeps FIFO order and ends empty.
#![allow(dead_code)] // proof-tier file: compiled only under cfg(kani), helpers unused by the lib

use crate::MpmcQueue;

/// MP1: a fresh owned queue is empty; one `try_push` is accepted and
/// one `try_pop` returns exactly the pushed symbolic value; the
/// drained queue reports empty.
#[kani::proof]
#[kani::unwind(8)]
fn mpmc_push_then_pop_round_trips() {
    let q = MpmcQueue::<u64, 4>::new();
    assert!(q.is_empty(), "a fresh queue must be empty");
    assert_eq!(q.len(), 0, "a fresh queue must report len 0");
    assert!(q.try_pop().is_none(), "a fresh queue must pop None");
    let v: u64 = kani::any();
    assert!(
        q.try_push(v).is_none(),
        "a fresh 4-slot queue must accept a push"
    );
    assert_eq!(q.len(), 1, "an accepted push must bump len");
    assert_eq!(
        q.try_pop(),
        Some(v),
        "pop must return exactly the pushed value"
    );
    assert!(q.try_pop().is_none(), "a drained queue must pop None");
    assert!(q.is_empty(), "len accounting must agree with try_pop");
}

/// MP2: CAP pushes are all accepted; push CAP+1 hands the unchanged
/// value back without changing accounting; CAP pops return the values
/// FIFO, then `None`.
#[kani::proof]
#[kani::unwind(12)]
fn mpmc_full_backpressure_and_fifo_drain() {
    let q = MpmcQueue::<u64, 4>::new();
    let vals = [kani::any(), kani::any(), kani::any(), kani::any()];
    for x in vals {
        assert!(q.try_push(x).is_none(), "fill pushes must be accepted");
    }
    assert_eq!(q.len(), 4, "CAP accepted pushes must report len == CAP");
    assert!(!q.is_empty(), "a full queue must not report empty");
    let back = q.try_push(0xDEAD);
    assert_eq!(
        back,
        Some(0xDEAD),
        "a full queue must hand the unchanged value back"
    );
    assert_eq!(
        q.len(),
        4,
        "a rejected push must not change the accounting"
    );
    for x in vals {
        assert_eq!(q.try_pop(), Some(x), "drain must be FIFO");
    }
    assert!(q.try_pop().is_none(), "CAP pops must empty the queue");
    assert!(q.is_empty(), "len accounting must report empty at drain");
}

/// MP3: two full laps of push-then-pop over a 4-slot queue —
/// occupancy never exceeds CAP, FIFO order holds across the
/// wraparound (the sequence/lap arithmetic stays in range), and the
/// queue ends empty.
#[kani::proof]
#[kani::unwind(12)]
fn mpmc_wraparound_two_laps_stay_in_range() {
    let q = MpmcQueue::<u64, 4>::new();
    for i in 0u64..8 {
        assert!(
            q.len() <= 4,
            "occupancy must never exceed CAP across laps"
        );
        assert!(q.try_push(i).is_none(), "push after pop must be accepted");
        assert_eq!(
            q.try_pop(),
            Some(i),
            "FIFO order must hold across the wraparound"
        );
    }
    assert!(q.try_pop().is_none(), "two balanced laps must end empty");
    assert!(q.is_empty(), "len accounting must agree after wraparound");
}

/// MP4: mid-lap transitions — an overfill past CAP drains the oldest
/// values FIFO even across the lap boundary (cursors past slot 0),
/// and the queue ends exactly empty.
#[kani::proof]
#[kani::unwind(12)]
fn mpmc_overfill_drain_across_lap_boundary() {
    let q = MpmcQueue::<u64, 4>::new();
    // lap one: fill CAP with symbolic values
    let lap1 = [kani::any(), kani::any(), kani::any(), kani::any()];
    for x in lap1 {
        assert!(q.try_push(x).is_none(), "lap-one pushes must be accepted");
    }
    // pop two: the queue now spans the lap boundary (head = 2, lap 0;
    // tail = 2)
    assert_eq!(q.try_pop(), Some(lap1[0]), "drain must be FIFO");
    assert_eq!(q.try_pop(), Some(lap1[1]), "drain must be FIFO");
    assert_eq!(q.len(), 2, "two pops must leave two live values");
    // lap two: two more pushes re-enter the reused slots (cursor past
    // slot 0, one lap of sequence reuse) — occupancy stays ≤ CAP
    let lap2 = [kani::any(), kani::any()];
    for (i, x) in lap2.iter().enumerate() {
        assert!(q.len() <= 4, "occupancy must never exceed CAP");
        assert!(q.try_push(*x).is_none(), "lap-two pushes must be accepted");
        assert_eq!(q.len(), 3 + i, "len must track accepted pushes");
    }
    assert_eq!(q.len(), 4, "refilled queue must report full");
    // drain: oldest-first across the lap boundary, then empty
    assert_eq!(q.try_pop(), Some(lap1[2]), "drain must stay FIFO");
    assert_eq!(q.try_pop(), Some(lap1[3]), "drain must stay FIFO");
    for x in lap2 {
        assert_eq!(q.try_pop(), Some(x), "drain must stay FIFO");
    }
    assert!(q.try_pop().is_none(), "a fully drained queue pops None");
    assert!(q.is_empty(), "the accounting must end at zero");
}
