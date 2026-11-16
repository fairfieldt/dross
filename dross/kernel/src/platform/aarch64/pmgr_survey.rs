// SPDX-License-Identifier: GPL-2.0-or-later
//! A read-only survey of every Apple PMGR power domain the device tree names (`apple,pmgr-pwrstate`, 126 on T8112),
//! logged once the machine has been up SURVEY_NS: which domains are active, clock-gated or power-gated, by label. It
//! shows which blocks stay powered at idle (nothing but apple-pmgr's page is ever switched here), the list to gate.
//! Each power-state register reads its actual state in bits [7:4] (Linux apple/pmgr-pwrstate.c): 0xf active, 0x4
//! clock-gated, 0 power-gated. No register is written.
use alloc::{string::String, vec::Vec};
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::io;

const SURVEY_NS: u64 = 120_000_000_000;
const ACTUAL_SHIFT: u32 = 4;
const ACTIVE: u32 = 0xf;
const CLOCK_GATED: u32 = 0x4;

struct Domain {
    label: String,
    address: u64,
    always_on: bool,
}
static DOMAINS: spin::Mutex<Vec<Domain>> = spin::Mutex::new(Vec::new());
static DONE: AtomicBool = AtomicBool::new(false);

/// Maps each PMGR instance and records its domains.
pub fn init(fdt: &fdt::Fdt<'_>) {
    let mut domains = Vec::new();
    for pmgr in fdt.all_nodes().filter(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,pmgr"))) {
        let Some(reg) = pmgr.reg().and_then(|mut r| r.next()) else { continue };
        let size = reg.size.unwrap_or(0) as u64;
        if size == 0 {
            continue;
        }
        let base = crate::mem::map_mmio(reg.starting_address as u64, size.next_multiple_of(4096));
        for child in pmgr.children() {
            if !child.compatible().is_some_and(|c| c.all().any(|s| s == "apple,pmgr-pwrstate")) {
                continue;
            }
            let Some(offset) = child.reg().and_then(|mut r| r.next()).map(|r| r.starting_address as u64) else { continue };
            if offset + 4 > size {
                continue;
            }
            let label = child.property("label").and_then(|p| p.as_str()).unwrap_or(child.name);
            domains.push(Domain {
                label: String::from(label),
                address: base + offset,
                always_on: child.property("apple,always-on").is_some(),
            });
        }
    }
    if !domains.is_empty() {
        crate::log::print(format_args!("pmgr: {} power domains to survey at {} s", domains.len(), SURVEY_NS / 1_000_000_000));
        *DOMAINS.lock() = domains;
    }
}

/// Logs the survey once, the first time it is called after SURVEY_NS of uptime.
pub fn maybe_log() {
    if DONE.load(Ordering::Relaxed) || crate::time::now_ns() < SURVEY_NS || DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    let domains = DOMAINS.lock();
    let (mut active, mut gated, mut off) = (Vec::new(), Vec::new(), 0usize);
    for d in domains.iter() {
        match (io::read32(d.address) >> ACTUAL_SHIFT) & 0xf {
            ACTIVE => active.push(d),
            CLOCK_GATED => gated.push(d),
            _ => off += 1,
        }
    }
    let always = active.iter().filter(|d| d.always_on).count();
    crate::log::print(format_args!(
        "pmgr: {} of {} domains active ({} of them always-on), {} clock-gated, {} power-gated",
        active.len(), domains.len(), always, gated.len(), off
    ));
    for (title, list) in [("active", &active), ("clock-gated", &gated)] {
        let mut line = String::new();
        for d in list.iter().filter(|d| !d.always_on) {
            if line.len() > 150 {
                crate::log::print(format_args!("pmgr: {title}: {line}"));
                line.clear();
            }
            let _ = write!(line, "{}{}", if line.is_empty() { "" } else { " " }, d.label);
        }
        if !line.is_empty() {
            crate::log::print(format_args!("pmgr: {title}: {line}"));
        }
    }
}
