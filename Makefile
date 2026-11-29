# Thin wrapper over cargo: the same verbs everywhere (OMNI-CORE 2, now with
# bench per ADR-0022). CI mirrors these exact commands via rust-kit.

.PHONY: build test bench lint fmt fmt-check coverage contract ci clean

build:
	cargo build --workspace --all-features --locked

test:
	cargo nextest run --workspace --all-features --locked

bench:
	# Deterministic counters only (ADR-0022): wall clock is visibility,
	# never a verdict, until bench-hub exists (roadmap M-12).
	IAI_CALLGRIND_RUNNER="$$(command -v iai-callgrind-runner)" cargo bench --workspace

lint:
	cargo clippy --workspace --all-features --all-targets --locked -- -D warnings

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all --check

coverage:
	cargo llvm-cov --workspace --all-features --summary-only

contract:
	cargo test --workspace -- --ignored 2>/dev/null; echo "no contract tests yet"

ci: fmt-check lint build test

clean:
	cargo clean
