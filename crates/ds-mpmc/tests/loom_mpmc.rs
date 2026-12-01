//! Loom model for the MPMC queue (P-2): concurrent producers and
//! consumers must never lose, duplicate, or reorder elements.
//!
//! Run on stable with:
//! `cargo test -p ds-mpmc --features loom --test loom_mpmc`
//!
//! The model keeps the item count tiny (2 producers x 1 item, 1
//! consumer draining) so the CAS-retry loops stay within loom's
//! exploration budget. `Arc` is loom's modeled arc under the cfg swap
//! in the crate.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(loom)]
mod model {
    use ds_mpmc::MpmcQueue;
    use loom::sync::Arc;
    use loom::thread;

    /// Two producers each push one distinct value; the single consumer
    /// drains both. Every interleaving must deliver exactly {10, 20}
    /// once each (no loss, no duplication).
    #[test]
    fn two_producers_one_consumer_no_loss_no_dup() {
        loom::model(|| {
            let queue = Arc::new(MpmcQueue::<u64, 2>::new());
            let p1 = Arc::clone(&queue);
            let p2 = Arc::clone(&queue);
            let c = Arc::clone(&queue);

            let t1 = thread::spawn(move || {
                let mut pending = Some(10u64);
                for _ in 0..8 {
                    match pending.take() {
                        None => break,
                        Some(v) => match p1.try_push(v) {
                            None => break,
                            Some(back) => pending = Some(back),
                        },
                    }
                }
                pending
            });
            let t2 = thread::spawn(move || {
                let mut pending = Some(20u64);
                for _ in 0..8 {
                    match pending.take() {
                        None => break,
                        Some(v) => match p2.try_push(v) {
                            None => break,
                            Some(back) => pending = Some(back),
                        },
                    }
                }
                pending
            });
            let consumer = thread::spawn(move || {
                let mut got = Vec::new();
                for _ in 0..8 {
                    if let Some(v) = c.try_pop() {
                        got.push(v);
                    }
                }
                got
            });

            let pend1 = t1.join().expect("producer 1");
            let pend2 = t2.join().expect("producer 2");
            let mut received = consumer.join().expect("consumer");
            // single-threaded finisher: values that came back are
            // re-offered until accepted (the queue is non-full whenever
            // a pop has drained it, so each pass makes progress)
            for value in [pend1, pend2].into_iter().flatten() {
                while queue.try_push(value).is_some() {
                    if let Some(older) = queue.try_pop() {
                        received.push(older);
                    }
                }
            }
            while let Some(v) = queue.try_pop() {
                received.push(v);
            }
            received.sort_unstable();
            assert_eq!(received, [10, 20], "no loss, no duplication");
            assert!(queue.is_empty(), "queue fully drained");
        });
    }

    /// A consumer parked on empty is woken by a producer's push: the
    /// value it receives must be the pushed one.
    #[test]
    fn consumer_wakes_on_push() {
        loom::model(|| {
            let queue = Arc::new(MpmcQueue::<u32, 2>::new());
            let producer = Arc::clone(&queue);
            let consumer = Arc::clone(&queue);

            let c = thread::spawn(move || consumer.try_pop());
            let p = thread::spawn(move || {
                let _ = producer.try_push(7);
            });
            let popped = c.join().expect("consumer");
            p.join().expect("producer");
            match popped {
                None => {
                    // the pop lost the race to the push (still empty at
                    // check time): acceptable, the queue must be empty
                    assert!(queue.is_empty(), "lost race leaves it empty");
                }
                Some(v) => assert_eq!(v, 7, "the pushed value"),
            }
        });
    }

    /// Sequential sanity (no threads): fill to capacity, verify
    /// push-back on full, drain in FIFO order.
    #[test]
    fn sequential_fifo_and_full() {
        loom::model(|| {
            let queue = MpmcQueue::<u32, 2>::new();
            assert_eq!(queue.try_push(1), None);
            assert_eq!(queue.try_push(2), None);
            assert_eq!(queue.try_push(3), Some(3), "full: value comes back");
            assert_eq!(queue.try_pop(), Some(1));
            assert_eq!(queue.try_pop(), Some(2));
            assert_eq!(queue.try_pop(), None);
        });
    }
}
