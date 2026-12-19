//! A bounded multi-producer/multi-consumer queue (Vyukov sequence
//! protocol).
//!
//! The fan-in/fan-out primitive for pipelines (ADR-0025/P-2): any
//! number of producers and any number of consumers may `try_push`/
//! `try_pop` concurrently. Where ds-ring's SPSC ring enforces the
//! single-producer/single-consumer contract by types, MPMC safety
//! comes from the per-slot sequence protocol:
//!
//! - each slot carries a sequence number;
//! - a producer claims a slot by CAS-ing the enqueue cursor, then
//!   publishes with `seq = pos + 1` (Release);
//! - a consumer claims by CAS-ing the dequeue cursor, takes the
//!   value, and marks the slot reusable with `seq = pos + CAP`
//!   (Release) — one full lap later.
//!
//! The `unsafe` here is the ds-kit **sanctioned exception** (same as
//! ds-ring): the slot payloads live behind `UnsafeCell`, and every
//! access is ordered by the sequence protocol, model-checked under
//! loom in `tests/loom_mpmc.rs`.
//!
//! Contract: `CAP` must be a power of two, at least 2 (compile-time
//! refusal; the CAP == 1 sequence collision ds-ring's SPSC found
//! applies here identically). `try_push` returns the value back when
//! the queue is full; `try_pop` returns `None` when empty. Both are
//! lock-free: nobody spins, nobody blocks.
//!
//! Hot path contract: no panics, no allocation after construction, no
//! syscalls.
//!
//! Besides the queue, the crate ships [`ShardedCounter`]: a padded
//! multi-writer counter whose shards are summed on read.

#![no_std]

extern crate alloc;

use core::cell::UnsafeCell;
use core::fmt;
#[cfg(not(loom))]
mod waker_swap {
    pub use core::sync::atomic::{AtomicUsize, Ordering};
    pub type SlotSeq = AtomicUsize;
}
#[cfg(loom)]
mod waker_swap {
    pub use loom::sync::atomic::{AtomicUsize, Ordering};
    pub type SlotSeq = AtomicUsize;
}
use waker_swap::{AtomicUsize, Ordering, SlotSeq};

// loom has no modeled Vec (and does not need one): the slot array is
// built once at construction and never resized, so the Vec is only an
// untracked container. The modeled state is the loom atomics inside
// each Slot, which loom tracks regardless of the container.
use alloc::vec::Vec;

/// A bounded MPMC queue: `CAP` slots, any number of producers and
/// consumers.
///
/// Construction allocates the slot array once; `try_push`/`try_pop`
/// never allocate, never block, never panic.
pub struct MpmcQueue<T, const CAP: usize> {
    mask: usize,
    /// Producer cursor (slots claimed for write).
    ///
    /// Deliberately unpadded (CL-9): every producer CASes this one cursor,
    /// so its cache line is already the contention point; separating it
    /// from `tail` would move the line, not remove the sharing.
    head: SlotSeq,
    /// Consumer cursor (slots claimed for read). Same CL-9 reasoning as
    /// `head`: all consumers contend on this cursor.
    tail: SlotSeq,
    slots: alloc::boxed::Box<[Slot<T>]>,
}

#[derive(Debug)]
struct Slot<T> {
    sequence: SlotSeq,
    value: UnsafeCell<Option<T>>,
}

// SAFETY: `T: Send` makes values safe to move between the threads
// using the queue; slot payloads are exclusively owned between the
// producer's Release store and the consumer's Acquire load of the slot
// sequence (the Vyukov protocol, loom-modeled in tests/loom_mpmc.rs).
#[allow(unsafe_code)] // sanctioned unsafe exception (crate docs)
unsafe impl<T: Send, const CAP: usize> Send for MpmcQueue<T, CAP> {}

// SAFETY: shared access is mediated entirely by the per-slot sequence
// atomics: a payload is written only while the slot is exclusively
// claimed by one producer, and read only while exclusively claimed by
// one consumer.
#[allow(unsafe_code)] // sanctioned unsafe exception (crate docs)
unsafe impl<T: Send, const CAP: usize> Sync for MpmcQueue<T, CAP> {}

impl<T, const CAP: usize> MpmcQueue<T, CAP> {
    /// New queue with `CAP` slots. Compile-time refusal of
    /// non-power-of-two and `CAP < 2` capacities (the sequence
    /// protocol's write and consume transitions collide at CAP == 1,
    /// the ds-ring SPSC lost-update finding). The only allocation.
    #[must_use]
    pub fn new() -> Self {
        const {
            assert!(
                CAP.is_power_of_two() && CAP >= 2,
                "MpmcQueue capacity must be a power of two >= 2"
            );
        }
        let slots: Vec<Slot<T>> = (0..CAP)
            .map(|i| Slot {
                sequence: SlotSeq::new(i),
                value: UnsafeCell::new(None),
            })
            .collect();
        Self {
            mask: CAP - 1,
            head: SlotSeq::new(0),
            tail: SlotSeq::new(0),
            slots: slots.into_boxed_slice(),
        }
    }

    /// Producer side: push one value, or hand it back when the queue
    /// is full. Lock-free; never blocks, allocates, or panics.
    // The wrapping usize->isize difference IS the Vyukov lap
    // comparison (negative = slot not yet reusable, 0 = claimable,
    // positive = past); the cast lints are that documented contract.
    #[allow(
        clippy::cast_possible_wrap,
        clippy::single_match_else,
        clippy::indexing_slicing
    )]
    pub fn try_push(&self, value: T) -> Option<T> {
        let pos = self.head.load(Ordering::Relaxed);
        // indexing_slicing: pos & mask < CAP by construction
        #[allow(clippy::indexing_slicing)]
        let slot = &self.slots[pos & self.mask];
        // Acquire pairs with the consumer's Release store of
        // pos + CAP: the slot is reusable exactly when its
        // sequence has advanced one full lap past our position.
        let seq = slot.sequence.load(Ordering::Acquire);
        let diff = seq.wrapping_sub(pos) as isize;
        match diff {
            // claimable this lap
            0 => {
                // CAS the cursor: this producer wins the slot, the
                // others retry at the new position.
                if self
                    .head
                    .compare_exchange_weak(
                        pos,
                        pos.wrapping_add(1),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    // SAFETY: the cursor CAS made this producer the
                    // exclusive owner of the slot for position `pos`
                    // (the sequence still reads `pos`, so no other
                    // thread can claim or read it).
                    #[allow(unsafe_code)]
                    unsafe {
                        *slot.value.get() = Some(value);
                    }
                    // Release publishes the payload to the consumer's
                    // Acquire sequence load.
                    slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                    return None;
                }
                // CAS lost to a peer producer: the contended retry is
                // outlined (cold-path outlining #6).
                self.try_push_contended(value)
            }
            // negative = the slot has not advanced to our lap: full
            d if d < 0 => Some(value),
            // another producer already claimed past us
            _ => self.try_push_contended(value),
        }
    }

    /// Contended/full retry loop for [`try_push`](Self::try_push), kept
    /// out of line: a queue that is not full and not fought over never
    /// executes a single instruction of it.
    #[cold]
    #[inline(never)]
    #[allow(
        clippy::cast_possible_wrap,
        clippy::single_match_else,
        clippy::indexing_slicing
    )]
    fn try_push_contended(&self, value: T) -> Option<T> {
        let mut pos = self.head.load(Ordering::Relaxed);
        loop {
            // indexing_slicing: pos & mask < CAP by construction
            let slot = &self.slots[pos & self.mask];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos) as isize;
            match diff {
                0 => {
                    if self
                        .head
                        .compare_exchange_weak(
                            pos,
                            pos.wrapping_add(1),
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        // SAFETY: the cursor CAS made this producer the
                        // exclusive owner of the slot for position `pos`.
                        #[allow(unsafe_code)]
                        unsafe {
                            *slot.value.get() = Some(value);
                        }
                        slot.sequence.store(pos.wrapping_add(1), Ordering::Release);
                        return None;
                    }
                    pos = self.head.load(Ordering::Relaxed);
                }
                d if d < 0 => return Some(value),
                _ => pos = self.head.load(Ordering::Relaxed),
            }
        }
    }

    /// Consumer side: pop the oldest value, or `None` when empty.
    /// Lock-free; never blocks, allocates, or panics.
    // Same documented Vyukov lap-comparison waivers as try_push.
    #[must_use]
    #[allow(
        clippy::cast_possible_wrap,
        clippy::single_match_else,
        clippy::indexing_slicing
    )]
    pub fn try_pop(&self) -> Option<T> {
        let pos = self.tail.load(Ordering::Relaxed);
        // indexing_slicing: pos & mask < CAP by construction
        #[allow(clippy::indexing_slicing)]
        let slot = &self.slots[pos & self.mask];
        // Acquire pairs with the producer's Release store of
        // pos + 1: the payload is fully visible when the sequence
        // reads pos + 1.
        let seq = slot.sequence.load(Ordering::Acquire);
        let diff = seq.wrapping_sub(pos.wrapping_add(1)) as isize;
        match diff {
            // published this lap: claimable
            0 => {
                if self
                    .tail
                    .compare_exchange_weak(
                        pos,
                        pos.wrapping_add(1),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    // SAFETY: the cursor CAS made this consumer the
                    // exclusive owner of the published payload at
                    // position `pos`.
                    #[allow(unsafe_code)]
                    let value = unsafe { (*slot.value.get()).take() };
                    // Release marks the slot reusable one lap later.
                    slot.sequence
                        .store(pos.wrapping_add(CAP), Ordering::Release);
                    return value;
                }
                // CAS lost to a peer consumer: contended retry is
                // outlined (cold-path outlining #6).
                self.try_pop_contended()
            }
            // negative = not published on this lap: empty
            d if d < 0 => None,
            // another consumer already claimed past us
            _ => self.try_pop_contended(),
        }
    }

    /// Contended/empty retry loop for [`try_pop`](Self::try_pop), kept
    /// out of line so the uncontended pop stays a straight line.
    #[cold]
    #[inline(never)]
    #[allow(
        clippy::cast_possible_wrap,
        clippy::single_match_else,
        clippy::indexing_slicing
    )]
    fn try_pop_contended(&self) -> Option<T> {
        let mut pos = self.tail.load(Ordering::Relaxed);
        loop {
            // indexing_slicing: pos & mask < CAP by construction
            let slot = &self.slots[pos & self.mask];
            let seq = slot.sequence.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos.wrapping_add(1)) as isize;
            match diff {
                0 => {
                    if self
                        .tail
                        .compare_exchange_weak(
                            pos,
                            pos.wrapping_add(1),
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        )
                        .is_ok()
                    {
                        // SAFETY: the cursor CAS made this consumer the
                        // exclusive owner of the published payload.
                        #[allow(unsafe_code)]
                        let value = unsafe { (*slot.value.get()).take() };
                        slot.sequence
                            .store(pos.wrapping_add(CAP), Ordering::Release);
                        return value;
                    }
                    pos = self.tail.load(Ordering::Relaxed);
                }
                d if d < 0 => return None,
                _ => pos = self.tail.load(Ordering::Relaxed),
            }
        }
    }

    /// Approximate live count (Relaxed snapshot; a hint).
    #[must_use]
    pub fn len(&self) -> usize {
        self.head
            .load(Ordering::Relaxed)
            .wrapping_sub(self.tail.load(Ordering::Relaxed))
    }

    /// True when the queue appears empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T, const CAP: usize> fmt::Debug for MpmcQueue<T, CAP> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // contents are never printed (racy); the shape only
        f.debug_struct("MpmcQueue")
            .field("cap", &CAP)
            .field("len", &self.len())
            .finish()
    }
}

impl<T, const CAP: usize> Default for MpmcQueue<T, CAP> {
    fn default() -> Self {
        Self::new()
    }
}

/// A padded multi-writer counter: one cache line per shard, summed on
/// read.
///
/// Writers pass a stable id (worker index, thread index) and land on
/// shard `id & (SHARDS - 1)`: writers on different shards never touch
/// the same cache line, where a single shared atomic would ping-pong
/// that line between cores. Reads aggregate the shards with `Relaxed`
/// loads, so `get` is approximate while writers run and exact once
/// they are quiesced.
///
/// `SHARDS` must be a power of two (compile-time refusal, mirroring the
/// queue capacity rule). Construction allocates nothing: the shards are
/// inline, each padded to its own cache line.
///
/// ```
/// use ds_mpmc::ShardedCounter;
///
/// let counter = ShardedCounter::<4>::new();
/// counter.add(0, 1); // writer 0
/// counter.add(1, 2); // writer 1
/// assert_eq!(counter.get(), 3);
/// ```
pub struct ShardedCounter<const SHARDS: usize> {
    shards: [PaddedCounter; SHARDS],
}

/// One counter shard, alone on its cache line.
#[repr(align(64))]
struct PaddedCounter(AtomicUsize);

impl PaddedCounter {
    fn new() -> Self {
        Self(AtomicUsize::new(0))
    }
}

impl<const SHARDS: usize> ShardedCounter<SHARDS> {
    /// New zeroed counter with `SHARDS` padded shards. Compile-time
    /// refusal of zero or non-power-of-two shard counts (the shard
    /// mask requires one).
    #[must_use]
    pub fn new() -> Self {
        const {
            assert!(
                SHARDS.is_power_of_two(),
                "ShardedCounter shard count must be a power of two"
            );
        }
        Self {
            shards: core::array::from_fn(|_| PaddedCounter::new()),
        }
    }

    /// Add `delta` to `shard`'s counter (`shard` is masked, so any id
    /// is valid). Never blocks, allocates, or panics.
    pub fn add(&self, shard: usize, delta: usize) {
        // mask keeps the index in range; get() is nonetheless checked
        if let Some(counter) = self.shards.get(shard & (SHARDS - 1)) {
            let _prev = counter.0.fetch_add(delta, Ordering::Relaxed);
        }
    }

    /// Sum of all shards (`Relaxed` snapshot: a hint while writers
    /// run, exact once quiesced).
    #[must_use]
    pub fn get(&self) -> usize {
        self.shards.iter().fold(0, |sum, shard| {
            sum.wrapping_add(shard.0.load(Ordering::Relaxed))
        })
    }
}

impl<const SHARDS: usize> Default for ShardedCounter<SHARDS> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(kani)]
mod verify;
