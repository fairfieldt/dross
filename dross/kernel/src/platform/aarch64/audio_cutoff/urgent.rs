// SPDX-License-Identifier: GPL-2.0-or-later
//! Private one-shot observer. No new timer, ABI, actuator, F scope or retry.
use ::core::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use alloc::vec::Vec;
use crate::memory::Memory;
use dross_abi::Error;

pub const MARKER: &str = "DROSS_APPLE_URGENT_LOW_QUALIFICATION_V1";
const COPIES: u64 = 4_000_000;
const SLACK_NS: u64 = 20_000_000;
const BYTES: usize = 4096;
static USED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static FRAME_VALID: AtomicBool = AtomicBool::new(false);
static IN_TIMER: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
static EPOCH: AtomicU64 = AtomicU64::new(0);
static DUE: AtomicU64 = AtomicU64::new(0);
static PC: AtomicU64 = AtomicU64::new(0);
static PSTATE: AtomicU64 = AtomicU64::new(0);
static IRQ_NS: AtomicU64 = AtomicU64::new(0);
static START: AtomicU64 = AtomicU64::new(0);
static END: AtomicU64 = AtomicU64::new(0);

#[cfg(all(feature="apple-urgent-low-qualification", any(feature="audio-cutoff-fixture", feature="apple-restart-qualification")))]
compile_error!("urgent LOW qualification cannot mix with RAM or restart qualification");

pub(crate) fn admit(fdt: &fdt::Fdt<'_>) {
    let Some(root) = fdt.find_node("/") else { stop() };
    let compatible = |s| root.compatible().is_some_and(|c| c.all().any(|v| v == s));
    // The GIC fixture is CPU/source qualification only, never native evidence.
    if compatible("linux,dummy-virt") { return; }
    let Some(chosen) = fdt.find_node("/chosen") else { stop() };
    let number = |key| chosen.property(key).and_then(|p| <[u8;8]>::try_from(p.value).ok()).map(u64::from_be_bytes);
    if !compatible("apple,j413") || !compatible("apple,t8112")
        || chosen.property("dross,urgent-low-qualification").and_then(|p|p.as_str()) != Some(MARKER)
        || number("dross,watchdog-seconds") != Some(0)
        || number("dross,recovery-watchdog-seconds") != Some(60) { stop(); }
    crate::println!("{MARKER}");
}

pub(crate) struct Trial { source: Memory, bytes: Vec<u8> }
pub(crate) fn prepare() -> Result<Trial, Error> {
    if crate::cpu::index() != 0 || !masked() || USED.swap(true, Relaxed) { return Err(Error::AccessDenied); }
    // All allocation, initialization and preflight precede the original arm.
    let source = Memory::anonymous(BYTES as u64, false, false)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(BYTES).map_err(|_|Error::NoMemory)?;
    bytes.resize(BYTES, 0x5a);
    source.write(0, &bytes)?;
    source.read(0, &mut bytes)?;
    Ok(Trial { source, bytes })
}

/// Called before dispatcher cutoff_enter, using the actual interrupted Frame.
/// Only scalar atomics cross the interruption; no borrowed mutable report.
#[inline(always)]
pub(crate) fn capture(pc: u64, pstate: u64, marker: bool) {
    // Match timer_irq's CPU identity convention. Secondary ordinary timers
    // must not clear any part of CPU0's in-flight observation.
    if crate::cpu::index() != 0 { return; }
    let valid = ACTIVE.load(Relaxed) && !DONE.load(Relaxed) && marker
        && pstate & 0xf == 5 && pstate & 0xc0 == 0x80;
    FRAME_VALID.store(valid, Relaxed);
    if valid { PC.store(pc, Relaxed); PSTATE.store(pstate, Relaxed); }
}
/// Called exclusively by the actual AIC timer-source branch, never an IPI.
#[inline(always)]
pub(crate) fn timer_begin(urgent: bool, enclosing: bool, irq_ns: u64) {
    if crate::cpu::index() != 0 { return; }
    let valid = urgent && enclosing && FRAME_VALID.load(Relaxed) && ACTIVE.load(Relaxed) && !DONE.load(Relaxed);
    IN_TIMER.store(valid, Relaxed);
    if valid { IRQ_NS.store(irq_ns, Relaxed); }
}
#[inline(always)]
pub(crate) fn timer_end() {
    if crate::cpu::index() != 0 { return; }
    IN_TIMER.store(false, Relaxed); FRAME_VALID.store(false, Relaxed); }
/// Called only after successful Low::timer store/readback and clock checks.
/// Owner-loss/revoke/failure writes and QUERY/pending service cannot credit it.
#[inline(always)]
pub(crate) fn completed(epoch: u64, due: u64, generation: u64, start: u64, end: u64, counts: (u64,u64)) {
    if crate::cpu::index() != 0 { return; }
    if IN_TIMER.load(Relaxed) && ACTIVE.load(Relaxed) && !DONE.load(Relaxed)
        && epoch == EPOCH.load(Relaxed) && due == DUE.load(Relaxed) && generation == 1
        && IRQ_NS.load(Relaxed) >= due && start >= IRQ_NS.load(Relaxed) && end >= start
        && counts == (1,0) {
        START.store(start, Relaxed); END.store(end, Relaxed); DONE.store(true, Relaxed);
    }
}

pub(crate) fn run(mut trial: Trial, epoch: u64, due: u64) {
    let start = crate::time::now_ns();
    // One original 100ms deadline, no replacement/rearm or QUERY. Wrong/late
    // admission parks without freeing uncertain work or attempting another Low.
    if crate::cpu::index() != 0 || !masked() || epoch != 1 || due <= start || due - start > dross_abi::audio_cutoff::LOW_CHECK_NS { stop(); }
    let Some(until) = due.checked_add(SLACK_NS) else { stop() };
    EPOCH.store(epoch, Relaxed); DUE.store(due, Relaxed); ACTIVE.store(true, Relaxed);
    let mut last = start;
    for copies in 1..=COPIES {
        if trial.source.read(0, &mut trial.bytes).is_err() { stop(); }
        // read has remasked F. Keep its real copy observable without adding
        // work or calls inside the admitted leaf interval.
        let bytes = ::core::hint::black_box(&trial.bytes);
        if bytes[0] != 0x5a || bytes[BYTES-1] != 0x5a { stop(); }
        let now = crate::time::now_ns();
        if now < last || now > until { stop(); }
        last = now;
        if DONE.load(Relaxed) {
            if now < END.load(Relaxed) { stop(); }
            ACTIVE.store(false, Relaxed);
            // No Gate/query, pending service or actuator action before freezing.
            crate::println!("URGENT_LOW_WINDOW_OBSERVED epoch={} due={} pc={:#x} pstate={:#x} irq={} action={} readback={} frozen={} copies={}",
                epoch, due, PC.load(Relaxed), PSTATE.load(Relaxed), IRQ_NS.load(Relaxed), START.load(Relaxed), END.load(Relaxed), now, copies);
            return;
        }
    }
    stop();
}
pub(crate) fn failed(_trial: Trial) -> ! { stop() }
fn stop() -> ! {
    // Existing terminal mask/WFI path: no cleanup, formatting or extra Low.
    crate::cpu::halt_forever()
}

#[inline(always)]
fn masked() -> bool {
    #[cfg(all(target_arch="aarch64", target_os="none"))]
    { let v: u64; unsafe { ::core::arch::asm!("mrs {v}, daif", v=out(reg)v, options(nomem,nostack,preserves_flags)); } v & 0xc0 == 0xc0 }
    #[cfg(not(all(target_arch="aarch64", target_os="none")))]
    { true } // Host DAIF is modeled, never native evidence.
}
