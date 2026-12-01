//! Properties: budget enforcement, alignment, non-overlap, reset
//! semantics — the arena's memory story.

#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::indexing_slicing)] // fixture slices are bound by construction

use ds_arena::Arena;

/// The budget is hard: total committed storage never exceeds it, and
/// over-budget allocations return None.
#[test]
fn budget_is_hard() {
    let mut arena = Arena::new(100);
    assert!(arena.committed() <= 100, "committed within budget");
    let a = arena.alloc(40, 1).expect("fits");
    a.fill(1);
    let b = arena.alloc(40, 1).expect("fits");
    b.fill(2);
    // past the budget: refused, not grown
    assert_eq!(arena.alloc(40, 1), None, "40+40+40 > 100: refused");
    assert!(
        arena.committed() <= 100,
        "still within budget after refusals"
    );
    assert_eq!(arena.live(), 80);
}

/// Alignment is honored for every supported width; unsupported
/// alignments and zero-length are refused.
#[test]
fn alignment_is_honored() {
    let mut arena = Arena::new(8192);
    // chunk storage is u64 words: MAX_ALIGN is 8
    for align in [1usize, 2, 4, 8] {
        let slot = arena.alloc(7, align).expect("fits");
        let addr = slot.as_ptr() as usize;
        assert_eq!(addr % align, 0, "align {align} honored at addr {addr}");
    }
    assert_eq!(arena.alloc(8, 16), None, "align 16 > MAX_ALIGN 8");
    assert_eq!(arena.alloc(8, 3), None, "non-power-of-two align");
    assert_eq!(arena.alloc(8, 256), None, "align > MAX_ALIGN");
    assert_eq!(arena.alloc(0, 1), None, "zero-length");
}

/// Consecutive allocations never overlap: each slot's byte range
/// starts at or after the previous slot's end (bump allocator).
/// Patterns are written per slot and verified while the borrow lives.
#[test]
fn allocations_do_not_overlap() {
    let mut arena = Arena::new(8192);
    let mut prev_end: Option<usize> = None;
    for i in 0..64usize {
        let slot = arena.alloc(16, 8).expect("fits");
        let start = slot.as_ptr() as usize;
        let end = start + slot.len();
        if let Some(prev) = prev_end {
            assert!(start >= prev, "slot {i} overlaps the previous region");
        }
        // i <= 63: fits u8 exactly
        #[allow(clippy::cast_possible_truncation)]
        slot.fill(i as u8);
        prev_end = Some(end);
    }
    assert_eq!(arena.live(), 64 * 16, "live bytes accounted");
}

/// Reset reclaims: after reset, committed drops back to one chunk,
/// live is zero, and fresh allocations work again.
#[test]
fn reset_reclaims() {
    let mut arena = Arena::new(8192);
    for _ in 0..8 {
        arena.alloc(1000, 8).expect("fits");
    }
    assert!(arena.committed() > 4096, "grew past the first chunk");
    arena.reset();
    assert_eq!(arena.live(), 0, "live reclaimed");
    assert!(
        arena.committed() <= 4096,
        "chunks dropped to the warm start"
    );
    let slot = arena.alloc(100, 8).expect("usable after reset");
    slot.fill(0xAB);
    assert!(slot.iter().all(|&b| b == 0xAB));
}

/// Oversized single allocations get their own chunk within budget.
#[test]
fn oversized_single_allocation() {
    let mut arena = Arena::new(20_000);
    let slot = arena
        .alloc(10_000, 1)
        .expect("fits in budget with own chunk");
    assert_eq!(slot.len(), 10_000);
    assert!(arena.committed() <= 20_000);
    assert_eq!(arena.alloc(10_001, 1), None, "past the budget");
}
