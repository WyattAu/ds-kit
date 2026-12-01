//! Sequential differential: the MPMC queue under a single thread is
//! exactly the bounded FIFO oracle.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ds_mpmc::MpmcQueue;

/// Fill to capacity: the CAP+1-th push comes back unchanged; drain in
/// FIFO order.
#[test]
fn fifo_full_and_drain() {
    let q = MpmcQueue::<u64, 4>::new();
    for v in 0..4u64 {
        assert_eq!(q.try_push(v), None, "push {v} into an empty-ish queue");
    }
    assert_eq!(q.try_push(4), Some(4), "full queue hands the value back");
    assert_eq!(q.len(), 4);
    for v in 0..4u64 {
        assert_eq!(q.try_pop(), Some(v), "FIFO at {v}");
    }
    assert_eq!(q.try_pop(), None);
    assert!(q.is_empty());
}

/// Wraparound: monotonic cursor arithmetic survives many laps.
#[test]
fn wraparound_past_many_laps() {
    let q = MpmcQueue::<usize, 2>::new();
    for i in 0..10_000usize {
        assert_eq!(q.try_push(i), None, "push {i}");
        assert_eq!(q.try_pop(), Some(i), "FIFO at {i}");
    }
    assert!(q.is_empty());
}
