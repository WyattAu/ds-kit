//! Runtime contention probe for the K2 sharding experiment (#21): one
//! shared `AtomicU64` vs per-shard padded counters aggregated on read.
//!
//! `threads` workers each perform `iters` increments against the same
//! counter object, released together by a barrier:
//!
//! - `single`: every worker hammering one `AtomicU64` (the line ping-pongs).
//! - `sharded`: worker `w` adds to shard `w % shards`, each shard padded to
//!   its own cache line; `get` sums the shards once, after the workers join.
//!
//! Usage: `shard_counter_probe [single|sharded] [threads] [iters] [shards]`
//!
//! `scripts/shard-counter.sh` pins the process with `taskset` and collects
//! the hardware counters (HITM loads, cycles, instructions).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Barrier;
use std::time::Instant;

/// Default workers when the CLI says nothing.
const DEFAULT_THREADS: usize = 2;
/// Default increments per worker.
const DEFAULT_ITERS: u64 = 5_000_000;
/// Default shard count.
const DEFAULT_SHARDS: usize = 4;

/// One counter shard, alone on its cache line.
#[repr(align(64))]
struct Padded(AtomicU64);

impl Padded {
    fn new() -> Self {
        Self(AtomicU64::new(0))
    }
}

/// The two counter shapes compared: same trait shape, same work.
trait Counter: Sync {
    /// Add `iters` to the worker's shard (worker index selects the shard).
    fn add_many(&self, worker: usize, iters: u64);
    /// Aggregate the current value.
    fn get(&self) -> u64;
}

/// One shared word: every worker's `fetch_add` invalidates the same line.
struct Single(AtomicU64);

impl Counter for Single {
    fn add_many(&self, _worker: usize, iters: u64) {
        for _ in 0..iters {
            let _prev = self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn get(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// One padded word per shard.
struct Sharded(Box<[Padded]>);

impl Sharded {
    /// `shards` padded counters (at least one, so the modulo never sees 0).
    fn with_shards(shards: usize) -> Self {
        Self((0..shards.max(1)).map(|_| Padded::new()).collect())
    }
}

impl Counter for Sharded {
    fn add_many(&self, worker: usize, iters: u64) {
        // Shard selection is hoisted out of the loop: the experiment
        // compares the counter traffic, not the index arithmetic.
        if let Some(shard) = self.0.get(worker % self.0.len()) {
            for _ in 0..iters {
                let _prev = shard.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn get(&self) -> u64 {
        self.0.iter().fold(0_u64, |sum, shard| {
            sum.wrapping_add(shard.0.load(Ordering::Relaxed))
        })
    }
}

/// Drive `threads` workers for `iters` increments each, then aggregate.
fn run<C: Counter>(counter: &C, threads: usize, iters: u64) -> u64 {
    let start = Barrier::new(threads);
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for worker in 0..threads {
            let start = &start;
            handles.push(scope.spawn(move || {
                start.wait();
                counter.add_many(worker, iters);
            }));
        }
        for handle in handles {
            if handle.join().is_err() {
                std::process::exit(70);
            }
        }
    });
    counter.get()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| String::from("sharded"));
    let threads: usize = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_THREADS);
    let iters: u64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_ITERS);
    let shards: usize = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_SHARDS);

    let start = Instant::now();
    let checksum = match mode.as_str() {
        "single" => run(&Single(AtomicU64::new(0)), threads, iters),
        "sharded" => run(&Sharded::with_shards(shards), threads, iters),
        other => {
            eprintln!("unknown mode {other:?}: use single or sharded");
            std::process::exit(64);
        }
    };
    let elapsed = start.elapsed();
    println!(
        "mode={mode} threads={threads} iters={iters} shards={shards} \
         checksum={checksum} expected={} elapsed_ms={}",
        (threads as u64).saturating_mul(iters),
        elapsed.as_millis()
    );
}
