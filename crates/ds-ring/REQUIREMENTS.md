# REQUIREMENTS.md — ds-ring

Proof tiers for the fixed-capacity rings. The hot-path contract — no
panics, no allocation after construction, FIFO order, exact
capacity/eviction accounting — is claimed at four tiers; this file
lists the evidence per tier (A3 acceptance). Kani covers the
**single-threaded, pure subset** (construction, sequential push/pop on
owned values, capacity/wraparound accounting) exhaustively; the
concurrency claims stay with loom.

## Property tier (property tests, `tests/props.rs` + `tests/traits.rs`)

Sampled over random sequences in CI (`rust-kit` quality job):
differential parity against the forever-oracle (`src/oracle.rs`) for
`SampleRing` (N ∈ {2, 3, 7}) and `SpscRing` (CAP 1..=4), eviction
return, iteration order, `len`/`is_empty`/`last` agreement, zero-
capacity bounce, wraparound past many laps.

## Loom tier (concurrency model, `tests/loom_spsc.rs`)

The SPSC acquire/release handoff protocol (per-slot sequences, the
sanctioned unsafe exception) is model-checked under loom: payload
integrity and no lost/duplicated values across producer/consumer
interleavings.

## Model-checking tier (kani, `src/verify.rs`)

Exhaustive over symbolic values on 4-slot rings — the properties
property tests can only sample. Scope: single-threaded, owned
instances only; loops ≤ 2·CAP; unwind bounds 8–12 per harness. The
kani toolchain (nightly 1.93) requires `generator` ≤ 0.8.11 in the
dev-dep tree (iai-callgrind) and `--ignore-global-asm`; neither
touches the verified code. Verified with cargo-kani 0.67.0 on
2026-12-03; rerun via
`cargo kani -Z unstable-options --ignore-global-asm` from the crate
directory.

| ID | Property | Harness | Result |
|---|---|---|---|
| P1 | Round trip: one `try_push` then `try_pop` on an owned `SpscRing` returns exactly the symbolic value, then `None`; `len`/`is_empty` agree | `spsc_push_then_pop_round_trips` | VERIFIED (0 of 595 checks failed) |
| P2 | Capacity accounting: `SampleRing` accepts CAP pushes and evicts the oldest on push CAP+1; `SpscRing` hands the unchanged value back at full and drains FIFO to empty; a rejected push changes no accounting | `sample_ring_full_at_cap_and_evicts_oldest`, `spsc_full_backpressure_and_fifo_drain` | VERIFIED (CAP = 4, symbolic values) |
| P3 | Wraparound: two full laps of push/pop keep occupancy ≤ CAP, preserve FIFO order across the wraparound (index/lap math never leaves range), and end empty | `spsc_wraparound_two_laps_stay_in_range` | VERIFIED (loop ≤ 2·CAP) |
| P4 | FIFO order: `SampleRing` iteration is oldest-first == push order for up to CAP symbolic values; `last` is the newest; `iter().count() == len` | `sample_ring_iter_is_fifo_oldest_first` | VERIFIED (CAP = 4) |

## Lean tier

Not claimed. The verified properties are finite-state bookkeeping
(indices, lengths, value moves) that kani exhausts at CAP = 4; a Lean
statement would restate the `Option` slot arithmetic. Claim it only if
a cross-crate theorem about ring composition (e.g. two rings spliced)
needs it.

## Measurement tier

| Crate | Tier | Why | MS items N/A |
|---|---|---|---|
| ds-ring | T3 | Lock-free SPSC ring on the estate's hot paths | MS-7 (not distributed as a binary), MS-12 (no telemetry or sampling estimators) |

All items not listed N/A apply at the T3 column of the measurement
standard (MS-1 is this declaration; gating where the column marks G,
advisory where it marks A).
