//! Loom model for [`SpscRing`] (ds-kit roadmap Part 3.2): a concurrent
//! producer/consumer pair must never lose, duplicate, or reorder elements.
//!
//! Run on stable with:
//! `RUSTFLAGS="--cfg loom" cargo test --test loom_spsc --release`
//!
//! The model is deliberately tiny (capacity 2-3, three items) and contains
//! **no spin loops**: loom's default branch budget (1,000) is far below
//! what retry-spinning explores, and spin iterations are not preemptions,
//! so `preemption_bound` cannot bound them either. Instead both threads run
//! bounded op counts — unhandoffed values fall through to a sequential
//! drain after `join`, and the assertion is unconditional: across
//! consumer + drain the ring must deliver exactly `0, 1, 2` in order.
//! Capacity 2 with three items forces slot reuse (the producer overwrites
//! a slot the consumer already read — the acquire/release handoff the
//! crate's SAFETY comments cite); capacity 3 exercises the
//! non-power-of-two modulo path.
#![forbid(unsafe_code)]
// Tests may panic on failure; the lib target keeps every deny.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(not(loom))]
#[test]
fn sequential_smoke() {
    // Without loom, at least check the single-threaded FIFO path.
    use ds_ring::SpscRing;
    let ring = SpscRing::<u64>::new(2).unwrap();
    assert!(ring.push(1).is_ok());
    assert!(ring.push(2).is_ok());
    assert_eq!(ring.push(3), Err(3));
    assert_eq!(ring.pop(), Some(1));
    assert_eq!(ring.pop(), Some(2));
    assert_eq!(ring.pop(), None);
    assert!(ring.is_empty());
}

#[cfg(loom)]
mod model {
    use ds_ring::SpscRing;
    use loom::model::Builder;
    use loom::sync::Arc;
    use loom::thread;

    /// The producer pushes exactly these many values, in order, each once;
    /// consumer + post-join drain must deliver exactly `0..ITEMS` in order.
    const ITEMS: u64 = 3;

    /// Bounded-model-check harness: explores every interleaving with up to
    /// `preemptions` preemptions. A protocol bug in this ring needs at most
    /// one or two preemptions to manifest (slot write racing a concurrent
    /// slot read), so the bound keeps verification decisive and fast.
    fn check_with(preemptions: usize, f: impl Fn() + Sync + Send + 'static) {
        let mut builder = Builder::new();
        builder.preemption_bound = Some(preemptions);
        builder.max_branches = 1_000_000;
        builder.check(f);
    }

    /// Collect up to `attempts` pops (bounded: no spinning).
    fn pop_some(ring: &SpscRing<u64>, attempts: usize) -> Vec<u64> {
        let mut received = Vec::new();
        for _ in 0..attempts {
            if let Some(value) = ring.pop() {
                received.push(value);
            }
        }
        received
    }

    /// Drain everything remaining, single-threaded after `join`.
    fn drain(ring: &SpscRing<u64>) -> Vec<u64> {
        let mut rest = Vec::new();
        while let Some(value) = ring.pop() {
            rest.push(value);
        }
        rest
    }

    /// Capacity 2: the third push must reuse slot 0 after the consumer's
    /// head store released it (slot-reuse ordering, non-pow2 wraparound).
    /// The producer's first two pushes cannot block (empty start, cap 2);
    /// the third value is retried a bounded number of times, any carry
    /// returns through `join`, and the post-join finisher makes progress
    /// unconditionally (the ring is non-empty whenever the push fails, so
    /// one pop frees a slot) — no unbounded spinning anywhere.
    #[test]
    fn spsc_capacity_two_no_loss_no_dup() {
        const CAP: usize = 2;
        check_with(3, || {
            let ring = Arc::new(SpscRing::<u64>::new(CAP).expect("cap 2 > 0"));
            let producer_ring = Arc::clone(&ring);
            let consumer_ring = Arc::clone(&ring);

            let producer = thread::spawn(move || {
                assert!(producer_ring.push(0).is_ok(), "empty ring accepts");
                assert!(producer_ring.push(1).is_ok(), "half-full ring accepts");
                let mut pending = Some(2_u64);
                for _ in 0..8 {
                    match pending.take() {
                        None => break,
                        Some(value) => {
                            if let Err(back) = producer_ring.push(value) {
                                pending = Some(back);
                            }
                        }
                    }
                }
                pending
            });
            let consumer = thread::spawn(move || pop_some(&consumer_ring, 8));

            let pending = producer.join().expect("producer thread panicked");
            let mut received = consumer.join().expect("consumer thread panicked");
            if let Some(value) = pending {
                // Single-threaded finishing loop: `push` only fails while
                // the ring is full, and then `pop` succeeds, so each pass
                // makes progress; the popped oldest stays ahead of `value`
                // in `received`, preserving global FIFO order.
                while ring.push(value).is_err() {
                    if let Some(older) = ring.pop() {
                        received.push(older);
                    }
                }
            }
            received.extend(drain(&ring));
            assert_eq!(
                received,
                vec![0, 1, 2],
                "SPSC handoff lost, duplicated, or reordered values"
            );
        });
    }

    /// Capacity 3: fills exactly without slot reuse and proves the modern
    /// u64-modulo indexing needs no power-of-two capacity. The producer
    /// never blocks (cap 3, three items); the consumer makes bounded
    /// attempts; the drain catches whatever was left.
    #[test]
    fn spsc_capacity_three_non_pow2() {
        const CAP: usize = 3;
        check_with(2, || {
            let ring = Arc::new(SpscRing::<u64>::new(CAP).expect("cap 3 > 0"));
            let producer_ring = Arc::clone(&ring);
            let consumer_ring = Arc::clone(&ring);

            let producer = thread::spawn(move || {
                for i in 0..ITEMS {
                    assert!(producer_ring.push(i).is_ok(), "cap 3 never fills");
                }
            });
            let consumer = thread::spawn(move || pop_some(&consumer_ring, 6));

            producer.join().expect("producer thread panicked");
            let mut received = consumer.join().expect("consumer thread panicked");
            received.extend(drain(&ring));
            assert_eq!(
                received,
                vec![0, 1, 2],
                "SPSC handoff lost, duplicated, or reordered values"
            );
        });
    }
}
