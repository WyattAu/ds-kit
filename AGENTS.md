# AGENTS.md

Data structures, memory-budgeted: rings, heaps, bitsets, maps, arenas. Every structure ships dhat allocation budgets (*.budget, M-5) and size budgets (M-6). loom models are mandatory for lock-free members (roadmap Part 3.2).

## The contract
- Estate roadmap Part 3 (engineering-standards/docs/ROADMAP.md) governs this repo: L0/L1 leaf, tier-A lints, hot path with no panics/allocation/syscalls.
- Every crate ships src/oracle.rs (naive reference, never deleted), proptest differential tests, and an iai bench.
- loom tests for anything lock-free, behind cfg(loom).
- Do not weaken inherited lints; #[allow] needs a one-line justification.
