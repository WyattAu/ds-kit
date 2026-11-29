//! Loom model for [`SpscRing`] (ds-kit roadmap Part 3.2): a concurrent
//! producer/consumer pair must never lose, duplicate, or reorder elements.
//!
//! Run on stable with:
//! `RUSTFLAGS="--cfg loom" cargo test --test loom_spsc --release`
//!
//! The model is deliberately tiny (capacity 1-2) and contains **no spin
//! loops**: loom's default branch budget (1,000) is far below what
//! retry-spinning explores, and spin iterations are not preemptions, so
//! `preemption_bound` cannot bound them either. Both threads run bounded
//! op counts; unhandoffed values fall through to a sequential drain after
//! `join`, and the assertions are unconditional.
#![forbid(unsafe_code)]
// Tests may panic on failure; the lib target keeps every deny.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(not(loom))]
#[test]
fn sequential_smoke() {
    // Without loom, at least check the single-threaded FIFO path.
    use ds_ring::SpscRing;
    let ring = SpscRing::<u64, 2>::new();
    assert_eq!(ring.try_push(1), None);
    assert_eq!(ring.try_push(2), None);
    assert_eq!(ring.try_push(3), Some(3), "full ring hands the value back");
    assert_eq!(ring.try_pop(), Some(1));
    assert_eq!(ring.try_pop(), Some(2));
    assert_eq!(ring.try_pop(), None);
    assert!(ring.is_empty());
}

#[cfg(loom)]
mod model {
    use ds_ring::SpscRing;
    use loom::model::Builder;
    use loom::sync::Arc;
    use loom::thread;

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

    /// FIFO handoff: in every interleaving where values exist, the consumer
    /// observes them in producer order (the acquire/release handoff edge).
    #[test]
    fn spsc_handoff_order() {
        check_with(3, || {
            let ring: Arc<SpscRing<u8, 2>> = Arc::new(SpscRing::new());
            let producer = Arc::clone(&ring);
            let consumer = Arc::clone(&ring);

            let p = thread::spawn(move || {
                producer.try_push(1);
                producer.try_push(2);
            });
            let c = thread::spawn(move || {
                let first = consumer.try_pop();
                let second = consumer.try_pop();
                (first, second)
            });
            p.join().expect("producer");
            let (first, second) = c.join().expect("consumer");
            // Whatever the consumer received must be a PREFIX of the
            // produced order [1, 2] — pops may precede pushes entirely
            // (None, None), land between them ([1]), or follow both
            // ([1, 2]). Anything else (a lone 2, a duplicate 1) is a
            // protocol violation.
            let got: Vec<u8> = [first, second].into_iter().flatten().collect();
            assert!(
                got == [1] || got == [1, 2] || got.is_empty(),
                "received {got:?}: not a prefix of [1, 2]"
            );
        });
    }

    /// Backpressure: a full ring hands the value back unchanged, and the
    /// consumer still receives the oldest accepted value. CAP 2 (CAP == 1
    /// is refused at compile time: its sequence protocol collides — see
    /// [`SpscRing::new`]).
    #[test]
    fn spsc_full_backpressure() {
        check_with(2, || {
            let ring: Arc<SpscRing<u32, 2>> = Arc::new(SpscRing::new());
            let producer = Arc::clone(&ring);
            let consumer = Arc::clone(&ring);

            let p = thread::spawn(move || {
                assert_eq!(producer.try_push(7), None, "empty ring accepts");
                // The second push may or may not fit depending on the
                // consumer's progress; if full, the value comes back.
                let _ = producer.try_push(8);
            });
            let c = thread::spawn(move || consumer.try_pop());
            p.join().expect("producer");
            let popped = c.join().expect("consumer");
            // The pop may precede both pushes (None) or follow any prefix
            // of them — and a single pop always takes the OLDEST slot, so
            // it observes 7 whenever anything was accepted. 8 would mean 7
            // was overwritten before being read: a lost update.
            assert!(
                popped.is_none() || popped == Some(7),
                "unexpected value {popped:?} (8 would be a lost update of 7)"
            );
        });
    }

    /// No loss, no duplication: capacity 2 with three items forces slot
    /// reuse (the producer overwrites a slot the consumer already read —
    /// the sequence-lap handoff the SAFETY comments cite). Bounded retry:
    /// values that come back are re-offered up to 8 times, then carried
    /// through `join` into a single-threaded finisher.
    #[test]
    fn spsc_capacity_two_no_loss_no_dup() {
        check_with(3, || {
            let ring = Arc::new(SpscRing::<u64, 2>::new());
            let producer_ring = Arc::clone(&ring);
            let consumer_ring = Arc::clone(&ring);

            let producer = thread::spawn(move || {
                assert_eq!(producer_ring.try_push(0), None, "empty ring accepts");
                let mut pending = vec![1_u64, 2_u64];
                for _ in 0..8 {
                    let Some(value) = pending.first().copied() else {
                        break;
                    };
                    match producer_ring.try_push(value) {
                        None => {
                            pending.remove(0);
                        }
                        Some(back) => {
                            pending[0] = back;
                        }
                    }
                }
                pending
            });
            let consumer = thread::spawn(move || {
                let mut received = Vec::new();
                for _ in 0..8 {
                    if let Some(value) = consumer_ring.try_pop() {
                        received.push(value);
                    }
                }
                received
            });

            let pending = producer.join().expect("producer thread panicked");
            let mut received = consumer.join().expect("consumer thread panicked");
            // Single-threaded finishing loop: `try_push` only fails while
            // the ring is full, and then `try_pop` succeeds, so each pass
            // makes progress and FIFO order is preserved.
            for value in pending {
                while ring.try_push(value).is_some() {
                    if let Some(older) = ring.try_pop() {
                        received.push(older);
                    }
                }
            }
            while let Some(value) = ring.try_pop() {
                received.push(value);
            }
            assert_eq!(
                received,
                vec![0, 1, 2],
                "SPSC handoff lost, duplicated, or reordered values"
            );
        });
    }
}
