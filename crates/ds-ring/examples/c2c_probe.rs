//! Runtime false-sharing probe for the SPSC ring cursors.
//!
//! Two threads exchange `u64`s through a capacity-2 ring as fast as they can
//! (a tight ping-pong: the producer can never be more than two items ahead).
//!
//! - `treatment`: the real [`ds_ring::SpscRing`], whose `head` and `tail`
//!   cursors each own a 64-byte line (`PaddedCursor`, `#[repr(align(64))]`).
//! - `control`: a local mirror of the same Vyukov sequence protocol whose two
//!   cursors sit adjacent in one cache line on purpose. Slot layout, atomic
//!   orderings, and the loop shape mirror the real ring, so the measured
//!   difference is the cursor line, not the algorithm.
//!
//! Usage: `c2c_probe [control|treatment] [iterations]`
//!
//! The `DS_C2C_PAD` environment variable is the tunable form
//! (`DS_C2C_PAD=control|treatment`); a CLI argument wins when both are set.
//! `scripts/c2c.sh` pins the process with `taskset` and collects the hardware
//! counters.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use ds_ring::SpscRing;

/// Ring capacity: two slots keep the two threads maximally coupled, which is
/// the ping-pong shape the probe wants (constant cursor traffic per item).
const CAP: usize = 2;

/// Default exchange count when neither the CLI nor the script says otherwise.
const DEFAULT_ITERS: u64 = 5_000_000;

/// The two operations the probe drives, implemented by both rings.
trait Endpoint: Sync {
    /// Enqueue one value; `Some(back)` means the ring was full.
    fn push(&self, value: u64) -> Option<u64>;
    /// Dequeue one value; `None` means the ring was empty.
    fn pop(&self) -> Option<u64>;
}

impl Endpoint for SpscRing<u64, CAP> {
    fn push(&self, value: u64) -> Option<u64> {
        self.try_push(value)
    }

    fn pop(&self) -> Option<u64> {
        self.try_pop()
    }
}

/// One mirror slot: a sequence guard plus the payload as a plain atomic
/// (the real ring uses `UnsafeCell<Option<u64>>`; an `AtomicU64` keeps the
/// mirror free of unsafe while touching the same cache lines).
struct MirrorSlot {
    sequence: AtomicUsize,
    value: AtomicU64,
}

/// Unpadded mirror of [`SpscRing`]: `mask`, `head`, and `tail` share one
/// cache line, so producer and consumer stores invalidate each other.
struct MirrorRing {
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    slots: Box<[MirrorSlot]>,
}

impl MirrorRing {
    fn new() -> Self {
        let slots = (0..CAP)
            .map(|i| MirrorSlot {
                sequence: AtomicUsize::new(i),
                value: AtomicU64::new(0),
            })
            .collect::<Vec<_>>();
        Self {
            mask: CAP - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            slots: slots.into_boxed_slice(),
        }
    }
}

impl Default for MirrorRing {
    fn default() -> Self {
        Self::new()
    }
}

impl Endpoint for MirrorRing {
    fn push(&self, value: u64) -> Option<u64> {
        let pos = self.head.load(Ordering::Relaxed);
        let slot = self.slots.get(pos & self.mask)?;
        // Acquire pairs with the consumer's Release store of `pos + CAP`.
        if slot.sequence.load(Ordering::Acquire) != pos {
            return Some(value); // full
        }
        slot.value.store(value, Ordering::Relaxed);
        // Release publishes the payload to the consumer's Acquire load.
        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
        self.head.store(pos.wrapping_add(1), Ordering::Relaxed);
        None
    }

    fn pop(&self) -> Option<u64> {
        let pos = self.tail.load(Ordering::Relaxed);
        let slot = self.slots.get(pos & self.mask)?;
        // Acquire pairs with the producer's Release store of `pos + 1`.
        if slot.sequence.load(Ordering::Acquire) != pos.wrapping_add(1) {
            return None; // empty
        }
        let value = slot.value.load(Ordering::Relaxed);
        // Release marks the slot reusable one lap later.
        slot.sequence
            .store(pos.wrapping_add(CAP), Ordering::Release);
        self.tail.store(pos.wrapping_add(1), Ordering::Relaxed);
        Some(value)
    }
}

/// Drive `iters` exchanges across two threads and return the consumer's
/// checksum (keeps the popped values observable).
fn run<R: Endpoint>(ring: &R, iters: u64) -> u64 {
    std::thread::scope(|scope| {
        let producer = scope.spawn(move || {
            for i in 0..iters {
                let mut value = i;
                loop {
                    match ring.push(value) {
                        None => break,
                        Some(back) => {
                            value = back;
                            std::hint::spin_loop();
                        }
                    }
                }
            }
        });
        let consumer = scope.spawn(move || {
            let mut got = 0_u64;
            let mut sum = 0_u64;
            while got < iters {
                match ring.pop() {
                    Some(value) => {
                        got += 1;
                        sum = sum.wrapping_add(value);
                    }
                    None => std::hint::spin_loop(),
                }
            }
            sum
        });
        // A panicked worker invalidates the measurement: fail loudly.
        if producer.join().is_err() {
            std::process::exit(70);
        }
        match consumer.join() {
            Ok(sum) => sum,
            Err(_) => std::process::exit(70),
        }
    })
}

fn main() {
    // Positionals are order-independent: a mode name and an iteration count.
    let mut mode_arg: Option<String> = None;
    let mut iters_arg: Option<u64> = None;
    for arg in std::env::args().skip(1) {
        match arg.parse::<u64>() {
            Ok(count) => iters_arg = Some(count),
            Err(_) => mode_arg = Some(arg),
        }
    }
    let mode = mode_arg
        .or_else(|| std::env::var("DS_C2C_PAD").ok())
        .unwrap_or_else(|| String::from("treatment"));
    let iters = iters_arg.unwrap_or(DEFAULT_ITERS);

    let start = Instant::now();
    let checksum = match mode.as_str() {
        "control" => run(&MirrorRing::new(), iters),
        "treatment" => run(&SpscRing::<u64, CAP>::new(), iters),
        other => {
            eprintln!("unknown padding mode {other:?}: use control or treatment");
            std::process::exit(64);
        }
    };
    let elapsed = start.elapsed();
    println!(
        "mode={mode} iters={iters} checksum={checksum} elapsed_ms={}",
        elapsed.as_millis()
    );
}
