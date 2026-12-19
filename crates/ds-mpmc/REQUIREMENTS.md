# REQUIREMENTS.md — ds-mpmc

Proof tiers for the bounded Vyukov MPMC queue. The contract — the
per-slot sequence protocol is correct under real concurrency, and the
sequential push/pop surface is exact (FIFO, backpressure, capacity
accounting, no panics/allocation) — is claimed at three tiers; this
file lists the evidence per tier (A3 acceptance).

**Scope boundary:** kani covers the **single-threaded, pure subset**
(construction, sequential push/pop on an *owned* instance, capacity
and wraparound accounting) exhaustively. The concurrency claim — the
Vyukov CAS/sequence protocol under arbitrary producer/consumer
interleavings — is deliberately NOT model-checked by kani (threaded
paths are out of scope); it stays with loom.

## Property tier (property tests, `tests/props.rs`)

Sampled over random sequences in CI (`rust-kit` quality job): FIFO
fill/full/drain parity against a `VecDeque` oracle and wraparound
past many laps on CAP ∈ {2, 4, 8} queues.

## Loom tier (concurrency model, `tests/loom_mpmc.rs`)

The Vyukov protocol (per-slot sequences, the sanctioned unsafe
exception) is model-checked under loom: two producers / one consumer
with no loss and no duplication, the CAS-lost races, and the
sequential FIFO/full behavior.

## Model-checking tier (kani, `src/verify.rs`)

Exhaustive over symbolic values on an owned CAP = 4 queue — the
properties property tests can only sample. Scope: single-threaded,
owned instances only; loops ≤ 2·CAP; unwind bounds 8–12 per harness.
The kani toolchain (nightly 1.93) requires `generator` ≤ 0.8.11 in
the dev-dep tree (iai-callgrind) and `--ignore-global-asm`; neither
touches the verified code. Verified with cargo-kani 0.67.0 on
2026-12-03; rerun via
`cargo kani -Z unstable-options --ignore-global-asm` from the crate
directory.

| ID | Property | Harness | Result |
|---|---|---|---|
| MP1 | Construction + round trip: a fresh owned queue is empty (`len` 0, `try_pop` None); one push is accepted and one pop returns exactly the symbolic value, then `None`; `len`/`is_empty` agree | `mpmc_push_then_pop_round_trips` | VERIFIED (symbolic value) |
| MP2 | Capacity accounting: CAP pushes accepted; push CAP+1 hands the unchanged value back and changes no accounting; drain is FIFO to empty | `mpmc_full_backpressure_and_fifo_drain` | VERIFIED (CAP = 4, symbolic values) |
| MP3 | Wraparound: two full laps of push/pop keep occupancy ≤ CAP, preserve FIFO order across the wraparound (cursor/lap arithmetic never leaves range), and end empty | `mpmc_wraparound_two_laps_stay_in_range` | VERIFIED (loop ≤ 2·CAP) |
| MP4 | Mid-lap transitions: partial drain, refill into reused slots across the lap boundary, FIFO drain — oldest-first across the boundary, ends exactly empty | `mpmc_overfill_drain_across_lap_boundary` | VERIFIED (CAP = 4) |

## Lean tier

Not claimed. The verified subset is finite-state bookkeeping (two
cursors, per-slot sequences, value moves) that kani exhausts at
CAP = 4; the property that actually matters — protocol correctness
under concurrent interleavings — is a linearizability claim that
neither kani (single-threaded by scope) nor Lean would verify more
convincingly than the loom model at CAP = 2. Claim a Lean tier only
if a cross-crate theorem about queue composition (e.g. pipeline
stage capacity products) needs it.

## Sharded counter (`ShardedCounter`)

The padded multi-writer counter is a relaxed-atomic structure:
`add` is `fetch_add(Relaxed)` on a per-shard word (one cache line
each), `get` sums the shards with `Relaxed` loads. Correctness under
interleavings is loom-checked in `tests/loom_mpmc.rs` (every add
accounted exactly once, shared and private shards); the threaded sum
test is `tests/counter.rs`. The sharding win is measured, not
asserted: `examples/shard_counter_probe.rs` feeds the K2 section of
`docs/contention-evidence.md` (one `AtomicU64` vs padded shards under
2-4 threads, HITM plus cycles).

## Measurement tier

| Crate | Tier | Why | MS items N/A |
|---|---|---|---|
| ds-mpmc | T3 | Lock-free MPMC queue on the estate's hot paths | MS-7 (not distributed as a binary), MS-12 (no telemetry or sampling estimators) |

All items not listed N/A apply at the T3 column of the measurement
standard (MS-1 is this declaration; gating where the column marks G,
advisory where it marks A).
