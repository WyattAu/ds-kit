//! Multi-writer account test for `ShardedCounter`: the shard split must
//! never lose an add, whichever shards the writers land on.

#![forbid(unsafe_code)]

use ds_mpmc::ShardedCounter;

/// Four writers, one shard each, ten thousand adds per writer: the
/// aggregate is exactly the total (the probe in
/// `examples/shard_counter_probe.rs` measures the contention side).
#[test]
fn shards_sum_under_threads() {
    const WRITERS: usize = 4;
    const ADDS: usize = 10_000;
    let counter = ShardedCounter::<4>::new();
    std::thread::scope(|scope| {
        for worker in 0..WRITERS {
            let counter = &counter;
            scope.spawn(move || {
                for _ in 0..ADDS {
                    counter.add(worker, 1);
                }
            });
        }
    });
    assert_eq!(counter.get(), WRITERS * ADDS);
}

/// Shard indices are masked, not rejected: an id past the shard count
/// lands on its low bits and is still counted.
#[test]
fn shard_ids_wrap() {
    let counter = ShardedCounter::<4>::new();
    counter.add(5, 3); // 5 & 3 == 1
    counter.add(1, 4); // same shard
    assert_eq!(counter.get(), 7);
}
