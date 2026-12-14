//! Allocation budget for the SPSC hot path (measurement standard MS-4,
//! audit 2026-12-09 wave 2): ring construction plus a full push/pop lap
//! inside the measured window; the committed `alloc_budget.budget` is the
//! ceiling.
//!
//! The counting allocator is probe-only: the library's unsafe exception
//! stays confined to the sequence protocol.

// wasmtime is run without a preopened dir and the budget file is read from
// disk (io-lanes 2026-12-13): native-only.
#![cfg(not(target_family = "wasm"))]
#![allow(unsafe_code)] // probe-only counting allocator; the library stays unsafe-free
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use ds_ring::SpscRing;

#[global_allocator]
static TRACKING: alloc_kit::Tracking = alloc_kit::Tracking;

#[test]
fn alloc_budget() {
    alloc_kit::reset();

    // measured window: the ring's only allocation + a full push/pop lap
    let ring = SpscRing::<u64, 256>::new();
    for i in 0..256u64 {
        assert!(ring.try_push(i).is_none(), "ring starts empty");
    }
    for i in 0..256u64 {
        assert_eq!(ring.try_pop(), Some(i), "FIFO order");
    }
    std::hint::black_box(&ring);

    let snap = alloc_kit::snapshot();
    let path = std::path::Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/alloc_budget.budget"
    ));
    let budgets = alloc_kit::load_budget_file(path).expect("budget file loads");
    let (name, budget) = budgets
        .iter()
        .find(|(n, _)| n == "ds-ring-spsc-lap")
        .expect("ds-ring-spsc-lap entry");
    budget
        .check(name, snap)
        .unwrap_or_else(|v| panic!("{v}; snapshot {snap:?}"));
}
