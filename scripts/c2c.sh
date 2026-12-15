#!/usr/bin/env bash
# Runtime false-sharing evidence for ds-ring's PaddedCursor
# (CACHELINE-STANDARD CL-1..CL-12): runs the c2c_probe example in
# control (unpadded mirror cursors) and treatment (real PaddedCursor)
# modes, pinned to two CPUs, and writes docs/contention-evidence.md.
#
# Preferred collector is `perf c2c` (per-cacheline HITM attribution), but
# it needs --phys-data, i.e. CAP_PERFMON or perf_event_paranoid <= 1. On an
# unprivileged host this script falls back to `perf stat` with the closest
# available HITM counter and says which one in the generated document.
#
# Env: ITERS (default 5000000), REPS (default 5), CPUS (default 2,3).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

ITERS="${ITERS:-5000000}"
REPS="${REPS:-5}"
CPUS="${CPUS:-2,3}"
OUT="$ROOT/docs/contention-evidence.md"
MODES=(control treatment)

die() {
    printf 'c2c.sh: %s\n' "$*" >&2
    exit 1
}

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# --- build ---------------------------------------------------------------
cargo build --release -p ds-ring --example c2c_probe --locked
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/release/examples/c2c_probe"
[ -x "$BIN" ] || die "probe binary missing: $BIN"

# --- pick the best available collector -----------------------------------
HAVE_C2C=0
if perf c2c record -o "$TMP/detect.data" -- true >/dev/null 2>&1; then
    HAVE_C2C=1
fi

HITM_EVENT=""
for event in \
    mem_load_l3_hit_retired.xsnp_hitm \
    offcore_response.demand_data_rd.l3_hit.snoop_hitm \
    mem_inst_retired.lock_loads; do
    if perf stat -e "$event" -- true >/dev/null 2>&1; then
        HITM_EVENT="$event"
        break
    fi
done
if [ "$HAVE_C2C" -eq 0 ] && [ -z "$HITM_EVENT" ]; then
    die "neither perf c2c nor any HITM counter is available"
fi
PARANOID="$(cat /proc/sys/kernel/perf_event_paranoid 2>/dev/null || echo unknown)"

# --- helpers -------------------------------------------------------------
median() {
    # Numeric median of the arguments (one per line, sorted).
    printf '%s\n' "$@" | sort -n | awk '
        { v[NR] = $1 }
        END {
            if (NR % 2) { print v[(NR + 1) / 2] }
            else { printf "%.0f\n", (v[NR / 2] + v[NR / 2 + 1]) / 2 }
        }'
}

count_of() { # stat_file event_prefix
    local value
    value="$(awk -F'|' -v ev="$2" 'index($3, ev) == 1 { gsub(/[ ,]/, "", $1); print $1; exit }' "$1")"
    case "$value" in
        '' | *[!0-9]*) die "counter $2 missing from $1" ;;
    esac
    printf '%s\n' "$value"
}

c2c_hitm() { # perf.data -> HITM load count
    local value
    value="$(perf c2c report -i "$1" --stats 2>/dev/null |
        awk 'tolower($0) ~ /load hitm/ { v = $NF; gsub(/,/, "", v); print v; exit }')"
    case "$value" in
        '' | *[!0-9]*) die "no Load HITM line in perf c2c report for $1" ;;
    esac
    printf '%s\n' "$value"
}

# --- measure -------------------------------------------------------------
declare -A HITM CYCLES INSN HITM_RUNS
for mode in "${MODES[@]}"; do
    hitm_vals=()
    cycle_vals=()
    insn_vals=()
    for ((rep = 1; rep <= REPS; rep++)); do
        if [ "$HAVE_C2C" -eq 1 ]; then
            data="$TMP/c2c-$mode-$rep.data"
            taskset -c "$CPUS" perf c2c record -o "$data" -- \
                "$BIN" "$mode" "$ITERS" >/dev/null
            hitm_vals+=("$(c2c_hitm "$data")")
            stat_events="cycles,instructions"
        else
            stat_events="$HITM_EVENT,cycles,instructions"
        fi
        stat_file="$TMP/stat-$mode-$rep.txt"
        taskset -c "$CPUS" perf stat -x'|' -e "$stat_events" -o "$stat_file" -- \
            "$BIN" "$mode" "$ITERS" >/dev/null
        if [ "$HAVE_C2C" -eq 0 ]; then
            hitm_vals+=("$(count_of "$stat_file" "$HITM_EVENT")")
        fi
        cycle_vals+=("$(count_of "$stat_file" cycles)")
        insn_vals+=("$(count_of "$stat_file" instructions)")
    done
    HITM[$mode]="$(median "${hitm_vals[@]}")"
    CYCLES[$mode]="$(median "${cycle_vals[@]}")"
    INSN[$mode]="$(median "${insn_vals[@]}")"
    HITM_RUNS[$mode]="$(printf '%s, ' "${hitm_vals[@]}")"
    HITM_RUNS[$mode]="${HITM_RUNS[$mode]%, }"
done

CONTROL_HITM="${HITM[control]}"
TREAT_HITM="${HITM[treatment]}"
if [ "$CONTROL_HITM" -gt 0 ]; then
    DELTA=$((CONTROL_HITM - TREAT_HITM))
    PCT=$((DELTA * 100 / CONTROL_HITM))
else
    die "control HITM is zero: the threads were not on competing cores"
fi

# --- write the evidence document -----------------------------------------
CPU_MODEL="$(lscpu 2>/dev/null | sed -n 's/^Model name: *//p' | head -1)"
[ -n "$CPU_MODEL" ] || CPU_MODEL="$(awk -F: '/model name|Model Name/ { sub(/^ +/, "", $2); print $2; exit }' /proc/cpuinfo)"
[ -n "$CPU_MODEL" ] || CPU_MODEL="$(uname -m)"
if [ "$HAVE_C2C" -eq 1 ]; then
    COLLECTOR_LINE="Collector: \`perf c2c record\` (per-cacheline HITM loads) plus \`perf stat\` for cycles and instructions."
else
    COLLECTOR_LINE="Collector: \`perf stat -e $HITM_EVENT\` for HITM loads (the closest available HITM counter) plus cycles and instructions. \`perf c2c\` is unavailable on this host: it needs \`--phys-data\`, which requires CAP_PERFMON or \`perf_event_paranoid\` <= 1 (this host runs ${PARANOID})."
fi

mkdir -p "$ROOT/docs"
{
    printf '# ds-ring cursor contention: runtime evidence\n\n'
    printf 'Generated by `scripts/c2c.sh` on %s (UTC), on %s pinned to CPUs %s,\n' \
        "$(date -u +%Y-%m-%dT%H:%MZ)" "$CPU_MODEL" "$CPUS"
    printf '%s iterations per run, median of %s runs per mode.\n\n' \
        "$ITERS" "$REPS"
    printf '%s\n\n' "$COLLECTOR_LINE"
    printf 'Modes: `control` is a local mirror of the Vyukov sequence protocol\n'
    printf 'with the two cursors adjacent in one cache line on purpose;\n'
    printf '`treatment` is the real `ds_ring::SpscRing` whose cursors each own a\n'
    printf '64-byte line (`PaddedCursor`, `#[repr(align(64))]`).\n\n'
    printf '| mode | HITM loads | cycles | instructions |\n'
    printf '| --- | --- | --- | --- |\n'
    printf '| control (unpadded cursors) | %s | %s | %s |\n' \
        "$CONTROL_HITM" "${CYCLES[control]}" "${INSN[control]}"
    printf '| treatment (PaddedCursor) | %s | %s | %s |\n\n' \
        "$TREAT_HITM" "${CYCLES[treatment]}" "${INSN[treatment]}"
    printf 'HITM loads per run: control %s; treatment %s. HITM tracks\n' \
        "${HITM_RUNS[control]}" "${HITM_RUNS[treatment]}"
    printf 'exchanges and stays stable across runs; cycles and instructions\n'
    printf 'move with scheduling and frequency on a shared machine, so they are\n'
    printf 'secondary (ADR-0022 posture: wall clock is visibility, never a\n'
    printf 'verdict).\n\n'
    if [ "$DELTA" -gt 0 ]; then
        printf 'Interpretation: control carries %s more HITM loads than\n' "$DELTA"
        printf 'treatment (%s%% of control), the cursor-line false-sharing\n' "$PCT"
        printf 'component that `PaddedCursor` removes. Treatment still retires\n'
        printf 'HITM loads: the slot sequence handoff is true sharing between\n'
        printf 'the two threads, and padding cannot remove it. This confirms the\n'
        printf 'static verdict in the direction it claims, and shows the residual\n'
        printf 'is the message handoff, not the cursors.\n\n'
    else
        printf 'Interpretation: RUNTIME CONTRADICTS THE STATIC VERDICT. Control\n'
        printf 'carried %s fewer HITM loads than treatment (delta %s). Do not\n' \
            "$((DELTA * -1))" "$DELTA"
        printf 're-run until it agrees: report this as the finding.\n\n'
    fi
    printf 'Caveats: the control ring is a mirror, not the real ring (same\n'
    printf 'protocol and orderings, `AtomicU64` payload instead of\n'
    printf '`UnsafeCell<Option<u64>>`), so instruction counts differ between\n'
    printf 'modes; HITM counts are the primary signal, cycles secondary.\n'
    if [ "$HAVE_C2C" -eq 0 ]; then
        printf 'Without `perf c2c` per-line attribution, the HITM split between\n'
        printf 'cursor line and slot lines is inferred from the mode delta, not\n'
        printf 'observed per address.\n'
    fi
} >"$OUT"

printf 'wrote %s: control HITM %s, treatment HITM %s (delta %s)\n' \
    "$OUT" "$CONTROL_HITM" "$TREAT_HITM" "$DELTA"
