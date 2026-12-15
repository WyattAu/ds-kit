//! A region (bump) arena with a hard byte budget.
//!
//! The payload-lifetime primitive for pipelines (ADR-0025/P-3):
//! messages that borrow come from a region whose total footprint is
//! declared up front. `alloc` bumps a cursor through chunk storage
//! and never frees per object — `reset` reclaims everything at once
//! (the pipeline's frame boundary).
//!
//! Contract:
//! - **The budget is hard.** Total chunk storage never exceeds
//!   `budget` bytes; an allocation that does not fit returns `None`.
//!   The no-growth guarantee is the memory story: a pipeline stage
//!   cannot balloon past its declared footprint.
//! - **Alignment is honored.** `alloc` takes an alignment (≤ 128) and
//!   returns a slice aligned to it.
//! - **Single-threaded.** `&mut self` exclusivity is the
//!   synchronization; for cross-thread payload sharing, wrap in the
//!   stage's own coordination (the arena is not the lock).
//!
//! Hot path contract: no panics, no syscalls, `no_std`; allocation
//! happens only through `alloc`'s chunk growth, always within budget.
//! The oracle is a plain `Vec`-based model of the same region
//! semantics.
//!
//! # Hugepage policy (HUGEPAGES-STANDARD)
//!
//! Chunks come from the global allocator (`Vec<u64>`), so the arena owns
//! no mapping to advise: THP advice is not applicable (HP-9), and the
//! default 4 KiB chunk is below the 2 MiB THP size anyway. The crate is
//! `no_std` and the workspace denies `unsafe_code`, so it also has no
//! syscall surface for `madvise`. The host is never assumed to run THP
//! `always` (HP-3). The HP-8 measurement recipe (host state, `VmFlags`,
//! minor-fault delta) runs in `tests/thp.rs`; results are recorded in
//! `REQUIREMENTS.md`.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// The largest alignment `alloc` accepts: 8, because chunk storage is
/// `Vec<u64>` (the allocator guarantees `u64`-width alignment) and the
/// byte view is a safe `bytemuck` cast. Anything larger is refused
/// (`None`) rather than silently misaligned.
pub const MAX_ALIGN: usize = 8;

/// A bump arena with a hard total-byte budget.
///
/// Chunks of [`DEFAULT_CHUNK`] bytes (or one oversized chunk for a
/// single larger allocation) are added on demand while the total
/// stays within `budget`; `alloc` returns `None` past it. `reset`
/// drops all chunks except the first (retaining the warm start) and
/// rewinds the cursor.
///
/// `T: Send` safety note: the arena owns its memory exclusively
/// (`&mut self` methods only), so no interior sharing exists and no
/// unsafe is needed.
#[derive(Debug)]
pub struct Arena {
    chunks: Vec<(usize, Vec<u64>)>,
    /// (chunk index, byte offset of the cursor within the chunk)
    cursor_chunk: usize,
    cursor_offset: usize,
    budget: usize,
    live: usize,
}

/// Default per-chunk size when an allocation fits: 4 KiB.
pub const DEFAULT_CHUNK: usize = 4096;

impl Arena {
    /// New arena with a hard `budget` of total chunk bytes.
    ///
    /// The first chunk is allocated eagerly (up to
    /// `min(budget, DEFAULT_CHUNK)`), so `reset` retains a warm start.
    #[must_use]
    pub fn new(budget: usize) -> Self {
        // chunk storage in u64 words: the allocator guarantees the
        // 8-byte alignment `MAX_ALIGN` promises. The budget is floored
        // to whole words: committed bytes never exceed the budget.
        let first_u64s = budget.min(DEFAULT_CHUNK) / 8;
        let chunk = alloc::vec![0u64; first_u64s];
        Self {
            chunks: alloc::vec![(first_u64s, chunk)],
            cursor_chunk: 0,
            cursor_offset: 0,
            budget,
            live: 0,
        }
    }

    /// The hard budget (total chunk bytes).
    #[must_use]
    pub const fn budget(&self) -> usize {
        self.budget
    }

    /// Total bytes currently committed to chunk storage (`u64` words
    /// times 8).
    #[must_use]
    pub fn committed(&self) -> usize {
        self.chunks.iter().map(|(len, _)| len * 8).sum()
    }

    /// Live (bumped-but-not-reset) bytes.
    #[must_use]
    pub const fn live(&self) -> usize {
        self.live
    }

    /// Allocate `len` bytes aligned to `align` (up to 8: the `u64`
    /// chunk storage's guaranteed alignment). Returns `None` when the
    /// request cannot be honored within the budget (including
    /// `align > MAX_ALIGN`, `len == 0`, or an oversized single chunk
    /// past the budget).
    pub fn alloc(&mut self, len: usize, align: usize) -> Option<&mut [u8]> {
        // resolve WHERE to carve with pure arithmetic (no borrow of
        // self survives this step): the returned slice is carved once,
        // with the function-level borrow, from a known location
        let location = self.resolve(len, align)?;
        // both variants resolve to (chunk index, byte start); growth
        // committed its chunk inside `resolve`
        let (idx, start) = match location {
            Location::Existing { idx, start } | Location::Grown { idx, start } => (idx, start),
        };
        let (chunk_len_u64s, chunk) = {
            let (len, vec) = self.chunks.get_mut(idx)?;
            (*len, &mut **vec)
        };
        let end = start + len;
        debug_assert!(end <= chunk_len_u64s * 8, "resolve bounds");
        self.cursor_offset = end;
        self.live += len;
        // safe byte view of the u64 chunk (bytemuck checks alignment);
        // carve at the resolved start
        let bytes = bytemuck::cast_slice_mut(chunk);
        #[allow(clippy::indexing_slicing)] // start + len <= bytes.len() by resolve
        Some(&mut bytes[start..end])
    }
}

/// Where an allocation will be carved from (the borrow-free resolve
/// result).
enum Location {
    /// Fits in the existing chunk `idx` at byte `start`.
    Existing { idx: usize, start: usize },
    /// A new chunk `idx` was committed; carve at `start` (currently 0).
    Grown { idx: usize, start: usize },
}

impl Arena {
    /// Borrow-free resolve: compute the carve location from copied
    /// scalars, mutating nothing. Growth commits the new chunk here
    /// (the only mutation), because the chunk must exist before the
    /// slice is taken.
    fn resolve(&mut self, len: usize, align: usize) -> Option<Location> {
        if len == 0 || align == 0 || align > MAX_ALIGN || !align.is_power_of_two() {
            return None;
        }
        // does it fit in the current chunk? (read-only arithmetic;
        // chunk_len is in u64 words, the cursor in bytes)
        if let Some((chunk_len_u64s, _chunk)) = self.chunks.get(self.cursor_chunk) {
            let misaligned = self.cursor_offset % align;
            let pad = if misaligned == 0 {
                0
            } else {
                align - misaligned
            };
            let start = self.cursor_offset.checked_add(pad)?;
            let end = start.checked_add(len)?;
            if end <= chunk_len_u64s * 8 {
                return Some(Location::Existing {
                    idx: self.cursor_chunk,
                    start,
                });
            }
        }
        // grow: a fresh chunk sized for this allocation (plus the
        // default chunk granularity), within the hard budget
        let needed = len.max(1);
        let room = self.budget.saturating_sub(self.committed());
        // whole words only. Normal growth sizes the chunk at the
        // default granularity; an oversized single allocation gets
        // exactly its own size — both capped by the words of room.
        // If the needed words exceed the room, the budget is exhausted.
        let words_for_needed = needed.div_ceil(8);
        let words_of_room = room / 8;
        let default_words = DEFAULT_CHUNK.div_ceil(8);
        let words = words_for_needed
            .max(default_words.min(words_of_room))
            .min(words_of_room);
        if words < words_for_needed {
            return None; // budget exhausted
        }
        let idx = self.chunks.len();
        self.chunks.push((words, alloc::vec![0u64; words]));
        self.cursor_chunk = idx;
        self.cursor_offset = 0;
        Some(Location::Grown { idx, start: 0 })
    }

    /// Reclaim everything: chunks drop except the first (warm start),
    /// the cursor rewinds, `live` returns to zero. Memory is NOT
    /// zeroed (documented: `alloc` returns uninitialized-ish bytes;
    /// callers write before reading).
    pub fn reset(&mut self) {
        let keep = self
            .chunks
            .first()
            .map(|(len, chunk)| (*len, chunk.clone()));
        if let Some(first) = keep {
            self.chunks.clear();
            self.chunks.push(first);
        } else {
            self.chunks.clear();
        }
        self.cursor_chunk = 0;
        self.cursor_offset = 0;
        self.live = 0;
    }
}

#[cfg(kani)]
mod verify;
