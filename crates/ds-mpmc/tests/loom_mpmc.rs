//! Loom model for the MPMC queue (P-2): concurrent producers and
//! consumers must never lose, duplicate, or reorder elements.
//!
//! Run on stable with:
//! `RUSTFLAGS="--cfg loom" cargo test -p ds-mpmc --features loom --test loom_mpmc`
//!
//! Exploration is deliberately bounded (the ds-ring lesson): the queue's
//! CAS retry loops are branches to loom, and unbounded retry counts blow
//! the state space up until the model never finishes, which is a vacuous
//! gate. Threads run short op counts, and `preemption_bound` keeps the
//! interleavings that can expose a protocol bug (a lost Release/Acquire
//! edge needs one or two preemptions) while `max_branches` fails loud
//! instead of running forever. `Arc` is loom's modeled arc under the cfg
//! swap in the crate.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(loom)]
mod model {
    use ds_mpmc::{MpmcQueue, ShardedCounter};
    use loom::model::Builder;
    use loom::sync::Arc;
    use loom::thread;

    /// Bounded harness: explore every interleaving with at most
    /// `preemptions` preemptions and a hard branch budget. The budget
    /// turning over is a loud failure, never a silent pass.
    fn check_with(preemptions: usize, f: impl Fn() + Sync + Send + 'static) {
        let mut builder = Builder::new();
        builder.preemption_bound = Some(preemptions);
        builder.max_branches = 1_000_000;
        builder.check(f);
    }

    /// Two producers each push one distinct value; the single consumer
    /// drains what got published. Every interleaving must account for
    /// exactly {10, 20} once each (no loss, no duplication).
    #[test]
    fn two_producers_one_consumer_no_loss_no_dup() {
        check_with(3, || {
            let queue = Arc::new(MpmcQueue::<u64, 2>::new());
            let p1 = Arc::clone(&queue);
            let p2 = Arc::clone(&queue);
            let c = Arc::clone(&queue);

            let t1 = thread::spawn(move || p1.try_push(10));
            let t2 = thread::spawn(move || p2.try_push(20));
            let consumer = thread::spawn(move || {
                let mut got = Vec::new();
                for _ in 0..2 {
                    if let Some(v) = c.try_pop() {
                        got.push(v);
                    }
                }
                got
            });

            let back1 = t1.join().expect("producer 1");
            let back2 = t2.join().expect("producer 2");
            let mut received = consumer.join().expect("consumer");
            // single-threaded finisher: CAP == 2 and only two values
            // exist, so after the joins every handed-back value is
            // accepted (a full queue is impossible: at most one value is
            // still queued when the other is re-offered)
            for value in [back1, back2].into_iter().flatten() {
                assert_eq!(queue.try_push(value), None, "post-join push");
            }
            while let Some(v) = queue.try_pop() {
                received.push(v);
            }
            received.sort_unstable();
            assert_eq!(received, [10, 20], "no loss, no duplication");
            assert!(queue.is_empty(), "queue fully drained");
        });
    }

    /// A pop that races a push must observe the protocol's guarantee:
    /// either it takes the pushed value, or it ran first and the value
    /// is still queued afterwards (the joins order both outcomes).
    #[test]
    fn consumer_wakes_on_push() {
        check_with(3, || {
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
                    // the pop lost the race to the push: the value is
                    // still in the queue, never dropped
                    assert_eq!(queue.try_pop(), Some(7), "value still queued");
                }
                Some(v) => assert_eq!(v, 7, "the pushed value"),
            }
            assert!(queue.is_empty(), "queue fully drained");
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

    /// The sharded counter under arbitrary interleavings: every add is
    /// accounted for exactly once, whether writers share a shard or not.
    #[test]
    fn sharded_counter_never_loses_an_add() {
        check_with(2, || {
            let counter = Arc::new(ShardedCounter::<4>::new());
            let a = Arc::clone(&counter);
            let b = Arc::clone(&counter);
            let t1 = thread::spawn(move || {
                a.add(0, 1); // shared shard
                a.add(1, 2); // own shard
            });
            let t2 = thread::spawn(move || {
                b.add(0, 1); // shared shard
                b.add(3, 4); // own shard
            });
            t1.join().expect("writer 1");
            t2.join().expect("writer 2");
            assert_eq!(counter.get(), 8, "1 + 2 + 1 + 4");
        });
    }
}
