# REQUIREMENTS.md — ds-arena

Proof tiers for the region (bump) arena with a hard byte budget. The
contract — the budget is hard, allocation refuses instead of
overrunning, carves are exact and disjoint, `reset` reclaims — is
claimed at three tiers; this file lists the evidence per tier (A3
acceptance). The crate is single-threaded by contract (`&mut self`
exclusivity), so kani covers the whole pure surface; there is no
concurrency claim to defer to loom.

## Property tier (property tests, `tests/props.rs`)

Sampled over random sequences in CI (`rust-kit` quality job):
differential parity against the `Vec`-based oracle, including chunk
growth up to the budget, the alignment matrix, reset reclamation, and
dhat-checked allocation budgets.

## Model-checking tier (kani, `src/verify.rs`)

Exhaustive over symbolic sizes and alignments — the properties
property tests can only sample. Scope and bounds: budget 32 bytes in
the no-growth regime (budget ≤ `DEFAULT_CHUNK`, so the eager first
chunk is the whole budget and chunk growth — which requires the 4 KiB
default chunk — is excluded; growth accounting is sampled by
`tests/props.rs`), `len` ≤ 8, `align` a selector over {1, 2, 4, 8,
0, 3, 5, 16} (concrete per path; a raw symbolic divisor builds a
division circuit), two-step allocation sequences, unwind bound 8 (the
largest real loop is the 4-word eager chunk fill).

Solvability notes (recorded after three stalled runs of the original
128-byte / unwind 18 regime): the regime above is what converges.
Two constraints proved load-bearing: (1) NO modular assertions on
returned view addresses — the address is a symbolic heap base under
CBMC, whose malloc model does not fix base alignment, so `% align`
checks both stall the SAT solve (cadical past 12 GB, kissat past its
window) and overpromise; alignment is claimed at the offset level via
the arena's own `align_up`/pad arithmetic, exhausted through the
fits/refusal precision of AR1/AR3 and sampled by the property tier.
(2) AR4's two-allocation-plus-reset sequence runs on a concrete
instance — the symbolic variant exploded symex past 13 GB without
converging; the reset transition adds no symbolic dimension that
AR1–AR3 don't already exhaust. One failed check during bring-up was a
harness bug (fit arithmetic mixed the symbolic absolute base into
chunk-relative cursor math), fixed and re-verified — not an arena
violation. The kani toolchain (nightly 1.93) requires `generator` ≤
0.8.11 in the dev-dep tree (iai-callgrind) and `--ignore-global-asm`;
neither touches the verified code. Verified with cargo-kani 0.67.0 on
2026-12-03; rerun via
`cargo kani -Z unstable-options --ignore-global-asm` from the crate
directory.

| ID | Property | Harness | Result |
|---|---|---|---|
| AR1 | Refusal contract: `alloc` returns `None` exactly when `len == 0`, `align == 0`, `align > MAX_ALIGN`, or `align` is not a power of two; every valid in-budget request is honored with exactly `len` bytes | `alloc_refusal_contract` | VERIFIED (symbolic len/align; 621 checks) |
| AR2 | Budget is hard: committed chunk storage never exceeds the budget; `live` equals the sum of accepted bytes; a refusal bumps nothing | `budget_is_hard_and_live_accounts` | VERIFIED (two-step symbolic sequence) |
| AR3 | Exact carve: successful `alloc` returns exactly `len` bytes; consecutive carves are distinct, non-overlapping regions; a follow-up carve is refused exactly when the aligned cursor room runs out (chunk-relative fit arithmetic) | `successful_carves_are_exact_aligned_and_distinct` | VERIFIED (symbolic first carve, concrete follow-up) |
| AR4 | Reset reclaims: after `reset`, `live` is 0, committed storage is the warm-start chunk only, and the cursor has rewound — the follow-up carve is served and accounted exactly | `reset_reclaims_and_rewinds` | VERIFIED (concrete instance, see bounds note) |

2768 checks total, 0 failed (11 unreachable). 

## Lean tier

Not claimed. The verified properties are linear integer accounting
(cursor arithmetic, word/byte conversions) that kani exhausts on the
bounded domain; a Lean statement would restate
`div_ceil`/`saturating_sub`. Claim it only if a cross-crate theorem
(e.g. per-stage footprint composition against a pipeline budget)
needs it.

## Measurement tier

| Crate | Tier | Why | MS items N/A |
|---|---|---|---|
| ds-arena | T2 | Bump arena (payload lifetime) for pipelines; no lock-free protocol of its own | MS-6 (no service or deployment to attach percentile budgets to), MS-7 (not distributed as a binary), MS-12 (no telemetry or sampling estimators) |

All items not listed N/A apply at the T2 column of the measurement
standard (MS-1 is this declaration; gating where the column marks G,
advisory where it marks A).

## Hugepage policy (HUGEPAGES-STANDARD, 2026-12-15)

Workload class (HP-1): long-lived arena backing for pipeline payloads.

THP advice is **not applicable** (HP-9), written down with its reasons:

- Chunks are `Vec<u64>` allocations from the global allocator: the arena
  owns no mapping to advise, and an arena over the global allocator
  cannot advise a chunk it does not own.
- The default chunk is 4 KiB (`DEFAULT_CHUNK`), below the 2 MiB THP size.
- The crate is `no_std` and the workspace denies `unsafe_code`: there is
  no syscall surface for `madvise` (hot path contract: no syscalls).

HP-3 holds trivially: nothing depends on the host running THP `always`.

Measurement instead (HP-8, `tests/thp.rs`, Linux only, skipped under
Miri): host state, `VmFlags`/`AnonHugePages` from smaps, and the
minor-fault delta between a `MADV_HUGEPAGE` arm and a `MADV_NOHUGEPAGE`
control on a 64 MiB arena chunk in the same process run.
`DS_ARENA_THP_CONTROL=none` drops the control advice (host default);
`DS_ARENA_THP_ARM=control|treatment` runs one arm for per-arm TLB
counters under `perf stat`.

Host (2026-12-15, i5-9400F, kernel 7.3.8-1-cachyos):
`enabled=[always] madvise never`; `defrag=always defer [defer+madvise]
madvise never`; `hpage_pmd_size=2097152`; khugepaged enabled (default).

| Reading | Control (`MADV_NOHUGEPAGE`) | Treatment (`MADV_HUGEPAGE`) |
|---|---|---|
| `VmFlags` | `... sd nh` | `... sd hg`, `AnonHugePages` 63488 KiB (31 x 2 MiB) |
| minor faults, first touch of 64 MiB | 16384 | 542 (30x fewer) |
| dTLB load mpki (`perf stat`, read pass) | 2.14 | 0.08 |

The minor-fault count is the evidence; wall clock (about 14-20 ms vs
4-6 ms) is feed-class visibility, not a verdict. 542 = 31 huge-page
faults plus the base-page remainder outside the advised range
(16384 = 64 MiB / 4 KiB exactly). One run under memory pressure
measured 2075 treatment faults (28 huge pages) - THP allocation is
best-effort, so the delta assertion only fires when `ht` is present and
the test reports `hg` without `ht` as a finding instead of a pass.
