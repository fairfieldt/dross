// SPDX-License-Identifier: GPL-2.0-or-later
//! T8112's primary watchdog. Layout follows m1n1 src/wdt.c (Asahi Linux Contributors).
use crate::{
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
#[cfg(not(feature = "apple-restart-qualification"))]
use dross_abi::io;
use spin::Once;
static REGISTERS: Once<u64> = Once::new();

pub fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Some(node) = fdt.all_nodes().find(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112-wdt"))
    }) else {
        return;
    };
    let reg = node.reg().unwrap().next().unwrap();
    let base = reg.starting_address as u64;
    let clock = node
        .property("clocks")
        .and_then(|p| p.as_usize())
        .and_then(|p| fdt.find_phandle(p as u32))
        .expect("watchdog reference clock");
    let hz = clock
        .property("clock-frequency")
        .and_then(|p| p.as_usize())
        .unwrap();
    assert!(
        base == 0x23d2b0000 && reg.size.is_some_and(|size| size >= 4096) && hz == 24_000_000,
        "T8112 watchdog layout"
    );
    let runtime = fdt
        .find_node("/chosen")
        .and_then(|n| n.property("dross,watchdog-seconds"))
        .map_or(0, |p| {
            u64::from_be_bytes(p.value.try_into().expect("watchdog lifetime must be u64"))
        });
    // u64::MAX: an open-ended session, fed until powerd ends it (launcher, power button, reboot).
    assert!(runtime <= 86400 || runtime == u64::MAX, "watchdog lifetime");
    REGISTERS.call_once(|| crate::mem::map_mmio(base, 4096));
    super::devices::delegate_mmio_window(base, 4096);
    text.push_str(&format!("@resource/apple-watchdog\napple-watchdog-base {base}\napple-watchdog-hz {hz}\napple-watchdog-seconds {runtime}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Physical,
        base,
        size: 4096,
    }))));
}

/// Return to the installed boot volume without relying on a PSCI interface Apple does not implement.
#[cfg(not(feature = "apple-restart-qualification"))]
pub fn reboot_if_present() {
    if let Some(base) = REGISTERS.get() {
        // A positive captured receipt distinguishes this fallback from SMC.
        // Missing output cannot exclude a panic or another reset source.
        crate::log::emergency(format_args!("aarch64: platform watchdog reset fallback"));
        io::write32(*base + 0x14, 0x100000);
        io::write32(*base + 0x10, 0);
        io::write32(*base + 0x1c, 4);
        io::device_fence();
        crate::cpu::halt_forever();
    }
}
