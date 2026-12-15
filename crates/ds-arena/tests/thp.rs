//! THP measurement for large arena chunks (HUGEPAGES-STANDARD HP-8).
//!
//! ds-arena has no mapping of its own to advise (HP-9): chunks come from
//! the global allocator, the default chunk is 4 KiB, the crate is `no_std`,
//! and the workspace denies `unsafe_code` (no syscall surface). Instead of
//! adding THP advice, this test implements the HP-8 measurement recipe on a
//! large arena workload: host THP state, `VmFlags`/`AnonHugePages` from
//! smaps, and the minor-fault delta between a `MADV_HUGEPAGE` arm and a
//! `MADV_NOHUGEPAGE` control in the same process run.
//!
//! Test-only env switches (no library feature):
//! - `DS_ARENA_THP_CONTROL=none` drops the control's `MADV_NOHUGEPAGE`
//!   (measures the host default instead of the forced 4 KiB arm).
//! - `DS_ARENA_THP_ARM=control|treatment` runs a single arm, used to read
//!   per-arm TLB counters under `perf stat`.
//!
//! Run: `cargo test -p ds-arena --test thp -- --nocapture`

#![cfg(all(target_os = "linux", not(miri)))]
// `madvise` takes a raw pointer: the harness needs it to build the control
// arm. The library stays zero-unsafe; this is test-only code operating on a
// page-aligned range inside a live allocation the test owns.
#![allow(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // harness fails loudly
#![allow(clippy::indexing_slicing)] // page[0]: chunks_mut never yields an empty slice
#![allow(missing_docs)] // test target

use std::fs;
use std::io;
use std::time::Instant;

use ds_arena::Arena;

const MIB: usize = 1 << 20;
const PAGE: usize = 4096;
/// Large-chunk regime: 32 x the 2 MiB THP size.
const REGION: usize = 64 * MIB;

fn read_trimmed(path: &str) -> String {
    fs::read_to_string(path).map_or_else(|e| format!("unavailable ({e})"), |s| s.trim().to_string())
}

/// Minor faults of the calling thread (field 10 of `/proc/thread-self/stat`):
/// thread-scoped so the other test threads of the harness do not pollute the
/// delta.
fn thread_minflt() -> u64 {
    let stat = fs::read_to_string("/proc/thread-self/stat").expect("thread stat readable");
    let tail = stat.rsplit_once(')').expect("stat comm terminator").1;
    tail.split_whitespace()
        .nth(7)
        .expect("minflt field")
        .parse()
        .expect("minflt is numeric")
}

#[derive(Debug, Default)]
struct Mapping {
    kernel_page_size_kb: u64,
    anon_huge_kb: u64,
    rss_kb: u64,
    vm_flags: String,
}

/// The smaps entry containing `addr`: page-size evidence for one arm.
fn mapping_for(addr: usize) -> Option<Mapping> {
    let smaps = fs::read_to_string("/proc/self/smaps").expect("smaps readable");
    let mut inside = false;
    let mut found: Option<Mapping> = None;
    for line in smaps.lines() {
        if let Some((range, _)) = line.split_once(' ') {
            if let Some((start, end)) = range.split_once('-') {
                if let (Ok(start), Ok(end)) = (
                    usize::from_str_radix(start, 16),
                    usize::from_str_radix(end, 16),
                ) {
                    if found.is_some() {
                        break;
                    }
                    inside = addr >= start && addr < end;
                    continue;
                }
            }
        }
        if inside {
            let mapping = found.get_or_insert_with(Mapping::default);
            if let Some(v) = line.strip_prefix("KernelPageSize:") {
                mapping.kernel_page_size_kb = kb(v);
            } else if let Some(v) = line.strip_prefix("AnonHugePages:") {
                mapping.anon_huge_kb = kb(v);
            } else if let Some(v) = line.strip_prefix("Rss:") {
                mapping.rss_kb = kb(v);
            } else if let Some(v) = line.strip_prefix("VmFlags:") {
                mapping.vm_flags = v.trim().to_string();
            }
        }
    }
    found
}

fn kb(field: &str) -> u64 {
    field
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn madvise(addr: usize, len: usize, advice: libc::c_int) -> io::Result<()> {
    // SAFETY: addr/len describe a page-aligned, non-empty range inside a
    // live allocation owned by this test; madvise changes page-size advice
    // only, never contents or validity.
    let rc = unsafe { libc::madvise(addr as *mut libc::c_void, len, advice) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[derive(Debug)]
struct Reading {
    minflt: u64,
    elapsed_ms: f64,
    checksum: u64,
    mapping: Mapping,
}

fn measure(arena: &mut Arena, advice: Option<libc::c_int>) -> Reading {
    let slot = arena.alloc(REGION, 8).expect("region fits the budget");
    let addr = slot.as_ptr() as usize;
    // The allocator hands back a chunk header offset: advise the whole
    // pages that are fully inside the allocation.
    let start = addr.div_ceil(PAGE) * PAGE;
    let end = (addr + slot.len()) / PAGE * PAGE;
    let len = end.saturating_sub(start);
    if let Some(advice) = advice {
        madvise(start, len, advice).expect("madvise on the arena chunk");
    }
    let before = thread_minflt();
    let started = Instant::now();
    for page in slot.chunks_mut(PAGE) {
        page[0] = 0x5A;
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let after = thread_minflt();
    // Read pass: one load per page exercises the dTLB (the write pass is
    // stores, which the available counter does not count). Feeding the sum
    // to black_box keeps the loads.
    let mut checksum = 0u64;
    for page in slot.chunks(PAGE) {
        checksum = checksum.wrapping_add(u64::from(page[0]));
    }
    std::hint::black_box(checksum);
    Reading {
        minflt: after.saturating_sub(before),
        elapsed_ms,
        checksum,
        mapping: mapping_for(start).expect("arena chunk mapping in smaps"),
    }
}

#[test]
fn thp_fault_delta() {
    let arm = std::env::var("DS_ARENA_THP_ARM").unwrap_or_else(|_| "both".to_string());
    let control_advice = match std::env::var("DS_ARENA_THP_CONTROL").as_deref() {
        Ok("none") => None,
        _ => Some(libc::MADV_NOHUGEPAGE),
    };

    // HP-8 step 1: host state is recorded, never assumed.
    println!(
        "host: enabled={} defrag={} pmd_kb={}",
        read_trimmed("/sys/kernel/mm/transparent_hugepage/enabled"),
        read_trimmed("/sys/kernel/mm/transparent_hugepage/defrag"),
        read_trimmed("/sys/kernel/mm/transparent_hugepage/hpage_pmd_size"),
    );
    println!("region: {REGION} bytes; control advice: {control_advice:?}");

    // Both arenas stay alive together so the two 64 MiB chunks are distinct
    // mappings (no allocator reuse between arms).
    let mut control_arena = Arena::new(REGION + PAGE);
    let mut treatment_arena = Arena::new(REGION + PAGE);

    let control = (arm != "treatment").then(|| measure(&mut control_arena, control_advice));
    let treatment =
        (arm != "control").then(|| measure(&mut treatment_arena, Some(libc::MADV_HUGEPAGE)));

    for (name, reading) in [
        ("control", control.as_ref()),
        ("treatment", treatment.as_ref()),
    ] {
        if let Some(r) = reading {
            println!(
                "{name}: minflt={} elapsed_ms={:.3} (feed-class visibility, not a verdict) \
                 checksum={} kernel_page_kb={} anon_huge_kb={} rss_kb={} vmflags=[{}]",
                r.minflt,
                r.elapsed_ms,
                r.checksum,
                r.mapping.kernel_page_size_kb,
                r.mapping.anon_huge_kb,
                r.mapping.rss_kb,
                r.mapping.vm_flags,
            );
        }
    }

    // HP-8 step 2: `hg` means MADV_HUGEPAGE is attached to the range.
    if let Some(t) = &treatment {
        assert!(
            t.mapping.vm_flags.split_whitespace().any(|f| f == "hg"),
            "MADV_HUGEPAGE must show as hg in VmFlags, got [{}]",
            t.mapping.vm_flags
        );
    }

    // HP-8 step 3: the fault delta is the deterministic-ish evidence. `ht`
    // (AnonHugePages > 0) is what makes it a THP measurement at all: `hg`
    // without `ht` is advice that did not take, a finding, not a pass.
    if let (Some(c), Some(t)) = (&control, &treatment) {
        println!(
            "delta: control {} - treatment {} = {} minor faults (ratio {}x)",
            c.minflt,
            t.minflt,
            c.minflt.saturating_sub(t.minflt),
            c.minflt / t.minflt.max(1),
        );
        if t.mapping.anon_huge_kb > 0 {
            assert!(
                t.minflt < c.minflt,
                "huge pages must amortize faults: treatment {} vs control {}",
                t.minflt,
                c.minflt
            );
        } else {
            eprintln!(
                "SKIP delta assertion: hg without ht on this host (THP disabled, \
                 fragmented or not collapsing); advice is best-effort by contract"
            );
        }
    }
}
