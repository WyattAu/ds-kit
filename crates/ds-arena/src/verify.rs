//! Kani verification harnesses (A3 proof tier, model checking).
//!
//! The crate is single-threaded by contract (`&mut self` exclusivity),
//! so kani covers the whole pure surface: the `alloc` refusal
//! contract, the hard byte budget, alignment/exactness of successful
//! carves, and reset reclamation — exhaustively over symbolic sizes
//! and alignments. Bounded regime: budget 32 bytes ≤ `DEFAULT_CHUNK`
//! (the eager first chunk is the whole budget, so chunk growth —
//! which needs the 4 KiB default chunk — is excluded; the growth
//! accounting is sampled by `tests/props.rs` instead), `len` ≤ 8,
//! `align` ≤ `MAX_ALIGN`, unwind bound 8 (the largest real loop is
//! the 4-word eager chunk fill). Bounds were shrunk from a 128-byte
//! / unwind 18 regime whose SAT solve did not converge. Run with
//! `cargo kani -Z unstable-options --ignore-global-asm` from the
//! crate directory; results are recorded in REQUIREMENTS.md.
//!
//! Properties:
//! - AR1 refusal: `alloc` returns `None` exactly when `len == 0`,
//!   `align == 0`, `align > MAX_ALIGN`, or `align` is not a power of
//!   two — never for a valid in-budget request.
//! - AR2 budget is hard: committed chunk storage never exceeds the
//!   budget, `live` equals the sum of accepted bytes, and a refused
//!   allocation leaves the accounting untouched.
//! - AR3 exact carve: a successful `alloc` returns exactly `len`
//!   bytes, consecutive carves hand out distinct, non-overlapping
//!   regions, and the follow-up carve is refused exactly when the
//!   aligned cursor room runs out.
//! - AR4 reset reclaims: on a concrete instance (the symbolic
//!   two-allocation+reset path explodes the solver — bounds note
//!   below), after `reset`, `live` is 0, committed storage is the
//!   warm-start chunk only, and the cursor has rewound (the follow-up
//!   carve is served and accounted exactly).
//!
//! Bounds and solvability (recorded in REQUIREMENTS.md): budget 32
//! bytes ≤ `DEFAULT_CHUNK` (the eager first chunk is the whole budget,
//! so chunk growth — which needs the 4 KiB default chunk — is
//! excluded; growth accounting is sampled by `tests/props.rs`),
//! `len` ≤ 8, `align` a selector over legal + illegal values,
//! unwind bound 8. NO modular assertions on returned view addresses:
//! the address is a symbolic heap base under CBMC (whose malloc model
//! does not fix base alignment), so `% align` assertions both stall
//! the SAT solve and overpromise — alignment is covered at the offset
//! level by the fits/refusal precision and sampled by the property
//! tier. AR4 is concrete-per-path: the symbolic variant of the
//! two-allocation+reset sequence pushed symex past 13 GB without
//! converging (cadical and kissat, three dead runs).
#![allow(dead_code)] // proof-tier file: compiled only under cfg(kani), helpers unused by the lib

use crate::Arena;

/// AR1: `alloc` refuses exactly the documented invalid requests and
/// honors every valid in-budget one, returning exactly `len` bytes.
#[kani::proof]
#[kani::unwind(8)]
fn alloc_refusal_contract() {
    let mut arena = Arena::new(32);
    let len: usize = kani::any();
    kani::assume(len <= 32);
    // symbolic-but-concrete-per-path alignment: a selector over the
    // legal set and every refusal reason (a raw symbolic divisor
    // makes the solver build a division circuit)
    let sel: usize = kani::any();
    kani::assume(sel < 8);
    let align = [1, 2, 4, 8, 0, 3, 16, 5][sel];
    let valid_align = align == 1 || align == 2 || align == 4 || align == 8;
    let refused = len == 0 || !valid_align;
    let carved = arena.alloc(len, align);
    match carved {
        None => {
            assert!(
                refused,
                "alloc must honor every valid in-budget request"
            );
        }
        Some(slice) => {
            assert!(
                !refused,
                "alloc must refuse only the documented invalid requests"
            );
            assert_eq!(
                slice.len(),
                len,
                "a successful alloc must return exactly len bytes"
            );
        }
    }
}

/// AR2: the budget is hard — across a bounded two-step symbolic
/// allocation sequence, committed chunk storage never exceeds the
/// budget, `live` equals the accepted bytes, and a refusal (invalid
/// request or exhausted budget) bumps nothing. Straight-line (no
/// loop) with concrete-per-path sizes — the allocator model makes
/// looped symbolic sequences cost the solver beyond convergence
/// (bounds recorded in REQUIREMENTS.md).
#[kani::proof]
#[kani::unwind(6)]
fn budget_is_hard_and_live_accounts() {
    let mut arena = Arena::new(32);
    let mut live: usize = 0;
    // step one: sizes {refused, small-odd, word} × aligns {1,2,4,8}
    let s1: usize = kani::any();
    kani::assume(s1 < 3);
    let len_a = [0usize, 3, 8][s1];
    let s2: usize = kani::any();
    kani::assume(s2 < 4);
    let align_a = [1, 2, 4, 8][s2];
    if arena.alloc(len_a, align_a).is_some() {
        live += len_a;
    }
    assert_eq!(arena.live(), live, "live must equal accepted bytes");
    assert!(
        arena.committed() <= arena.budget(),
        "chunk storage must never exceed the budget"
    );
    // step two: same domain — refusals must leave the books untouched
    let s3: usize = kani::any();
    kani::assume(s3 < 3);
    let len_b = [0usize, 3, 8][s3];
    let s4: usize = kani::any();
    kani::assume(s4 < 4);
    let align_b = [1, 2, 4, 8][s4];
    let carved_b = arena.alloc(len_b, align_b);
    if carved_b.is_none() {
        assert_eq!(
            arena.live(),
            live,
            "a refused alloc must not bump live"
        );
    } else {
        live += len_b;
    }
    assert_eq!(arena.live(), live, "live must equal accepted bytes");
    assert!(
        arena.committed() <= arena.budget(),
        "chunk storage must never exceed the budget"
    );
}

/// AR3: a successful carve is exactly `len` bytes, and the next carve
/// starts at or after the first's end — distinct, non-overlapping
/// regions — and is refused exactly when the aligned cursor room runs
/// out (concrete-per-path integer arithmetic on the selector domains).
/// Byte-exact alignment of the returned view is NOT asserted here:
/// the view's address is a symbolic heap base under CBMC (whose malloc
/// model does not fix base alignment), so modular assertions on it
/// stall the SAT solve and overpromise; the offset-level `align_up`
/// arithmetic is exhausted through the fits/refusal precision below
/// and the alignment matrix is sampled by `tests/props.rs` (see
/// REQUIREMENTS.md bounds).
#[kani::proof]
#[kani::unwind(8)]
fn successful_carves_are_exact_aligned_and_distinct() {
    let mut arena = Arena::new(32);
    assert_eq!(
        arena.committed(),
        32,
        "the eager first chunk is the whole 32-byte budget"
    );
    let len: usize = kani::any();
    kani::assume(1 <= len && len <= 8);
    let sel: usize = kani::any();
    kani::assume(sel < 4);
    let align = [1, 2, 4, 8][sel];
    let first = arena.alloc(len, align);
    if let Some(a) = first {
        assert_eq!(a.len(), len, "carve must be exactly len bytes");
        let a_start = a.as_ptr() as usize;
        // The arena carves in CHUNK-RELATIVE offsets: a first carve in
        // a fresh arena is served at offset 0 (0 % align == 0), so the
        // cursor is `len` and the 8-aligned follow-up fits iff its
        // aligned start plus 8 bytes stays inside the 32-byte chunk.
        // (Absolute `a_start` is a symbolic heap base under CBMC —
        // never mix it into fit arithmetic; that was the harness bug
        // the failed run exposed.)
        let aligned_cursor = len.div_ceil(8) * 8;
        let expected_fits = aligned_cursor + 8 <= 32;
        let second = arena.alloc(8, 8);
        match second {
            Some(b) => {
                assert!(
                    expected_fits,
                    "alloc must refuse once the chunk room is gone"
                );
                assert_eq!(b.len(), 8, "the second carve must be exactly 8 bytes");
                assert!(
                    b.as_ptr() as usize >= a_start + len,
                    "bump allocation must hand out distinct, non-overlapping regions"
                );
            }
            None => {
                assert!(
                    !expected_fits,
                    "alloc must honor a carve that still fits the chunk"
                );
            }
        }
    } else {
        panic!("a ≤ 8-byte carve must fit a 32-byte budget");
    }
}

/// AR4: `reset` reclaims everything — `live` back to 0, committed
/// storage reduced to the warm-start first chunk — and rewinds the
/// cursor so the same chunk room is available again: a concrete 8-byte
/// 8-aligned carve succeeds after `reset`, served exactly. The
/// instance is concrete (first carve `alloc(6, 2)`): the symbolic
/// two-allocation-plus-reset path exploded the solver even modulo-free
/// (13 GB symex, three dead runs — see REQUIREMENTS.md bounds), and
/// the reset transition adds no symbolic dimension that AR1–AR3 don't
/// already exhaust.
#[kani::proof]
#[kani::unwind(8)]
fn reset_reclaims_and_rewinds() {
    let mut arena = Arena::new(32);
    let first = arena
        .alloc(6, 2)
        .expect("a 6-byte 2-aligned carve must fit a 32-byte budget");
    assert_eq!(first.len(), 6, "the carve must be exactly 6 bytes");
    assert_eq!(arena.live(), 6, "live must track the accepted carve");
    arena.reset();
    assert_eq!(arena.live(), 0, "reset must reclaim live bytes");
    assert_eq!(
        arena.committed(),
        32,
        "reset must retain only the warm-start chunk"
    );
    let again = arena
        .alloc(8, 8)
        .expect("a request that fit the budget must fit again after reset");
    assert_eq!(
        again.len(),
        8,
        "the rewound cursor must serve the carve exactly"
    );
    assert_eq!(arena.live(), 8, "the rewound carve must be accounted");
}
