// SPDX-License-Identifier: GPL-2.0-or-later
//! Staged native AGX bring-up. Firmware probes retain their epoch until reset.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::format;
use apple_agx::{handoff, uat as wire_uat};
use dross_abi::{Error, vm};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use sha2::{Digest, Sha256};
mod bo;
mod bootstrap;
mod broker;
mod client_check;
mod compute_check;
mod execution;
mod firmware;
mod hardware;
mod memory;
mod owner;
mod owner_service;
#[cfg(feature="private-owner-latency")]
mod owner_latency;
mod terminal_owner;
mod payload;
mod rpc;
mod service;
mod submission;
mod uat;
dross_rt::main!(main);

fn inventory(b: &Bootstrap) -> Result<(), Error> {
    if b.value_u64("chip") != Some(0x8112)
        || b.value_u64("firmware-major") != Some(13)
        || b.value_u64("firmware-minor") != Some(5)
        || b.value_u64("firmware-patch") != Some(0)
    {
        return Err(Error::NotSupported);
    }
    let mut spans = [(0, 0); 6];
    for (index, name) in [
        "ttbs",
        "pagetables",
        "handoff",
        "hw-cal-a",
        "hw-cal-b",
        "globals",
    ]
    .into_iter()
    .enumerate()
    {
        let memory = b.handle(name).ok_or(Error::NotFound)?;
        let base = b
            .value_u64(&format!("{name}-base"))
            .ok_or(Error::InvalidArgs)?;
        let size = b
            .value_u64(&format!("{name}-size"))
            .ok_or(Error::InvalidArgs)?;
        let used = b
            .value_u64(&format!("{name}-used"))
            .ok_or(Error::InvalidArgs)?;
        let end = base.checked_add(size).ok_or(Error::OutOfRange)?;
        if size == 0
            || size > 1 << 20
            || (base | size) % wire_uat::PAGE_SIZE != 0
            || end > 1 << 40
            || used == 0
            || used > size
            || sys::mem_size(memory)? != size
            || spans[..index]
                .iter()
                .any(|&(start, length)| base < start + length && end > start)
        {
            return Err(Error::InvalidArgs);
        }
        spans[index] = (base, size);
        // Both the Memory object's policy and the delegated handle must prevent writes.
        match sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE) {
            Err(Error::AccessDenied) => {}
            Ok(at) => {
                let _ = sys::vm_unmap(at, size);
                return Err(Error::AccessDenied);
            }
            Err(error) => return Err(error),
        }
        let at = sys::vm_map(memory, 0, size, 0, vm::READ)?;
        // SAFETY: the read-only Memory mapping covers `used` bytes. The trusted
        // boot path has reserved the backing for the machine lifetime.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, used as usize) };
        println!(
            "agx inventory: {name} base={base:#x} reserved={size:#x} used={used:#x} sha256={:x}",
            Sha256::digest(bytes)
        );
        if name == "ttbs" {
            let roots = bytes
                .get(..wire_uat::CONTEXT_TABLE_BYTES)
                .ok_or(Error::OutOfRange)?;
            let active = roots
                .chunks_exact(wire_uat::CONTEXT_BYTES)
                .filter(|pair| pair.iter().any(|&b| b != 0))
                .count();
            println!(
                "agx inventory: {} context pairs, {active} nonzero; preserved",
                wire_uat::CONTEXTS
            );
        } else if name == "handoff" {
            let word = |offset| -> Result<u64, Error> {
                Ok(u64::from_le_bytes(
                    bytes
                        .get(offset..offset + 8)
                        .ok_or(Error::OutOfRange)?
                        .try_into()
                        .unwrap(),
                ))
            };
            println!(
                "agx inventory: handoff ap={:#x} fw={:#x}",
                word(handoff::MAGIC_AP)?,
                word(handoff::MAGIC_FW)?
            );
        }
        sys::vm_unmap(at, size)?;
        sys::close(memory)?;
    }
    println!("agx inventory: T8112 firmware ABI 13.5.0 boot inputs valid; GPU remains unstarted");
    Ok(())
}
fn firmware_preflight(b: &Bootstrap, initialize: bool, compute: bool) -> Result<(), Error> {
    // Allocate the parking primitive before any device action. A failure after
    // ASC starts must not make this process release its borrowed live views.
    let park = sys::notify_create()?;
    let report = owner::preflight(b);
    let mut epoch = (initialize && report.error.is_none()).then(|| firmware::probe(b, &report));
    let check = if compute {
        epoch
            .as_mut()
            .map(|firmware| compute_check::probe(b, &report, firmware))
    } else {
        None
    };
    let clients = if b.value("mode") == Some("client-vm-check") {
        epoch
            .as_mut()
            .map(|firmware| client_check::probe(b, &report, firmware))
    } else {
        None
    };
    if report.asc_may_be_running {
        println!(
            "agx owner: preflight {:?}, error {:?}; retaining live views until full watchdog reset",
            report.stage, report.error
        );
        loop {
            core::hint::black_box(&report);
            core::hint::black_box(&epoch);
            core::hint::black_box(&check);
            core::hint::black_box(&clients);
            let _ = sys::notify_wait(park, dross_rt::FOREVER);
        }
    }
    Err(report.error.unwrap_or(Error::Busy))
}
fn main(boot: Handle) -> i32 {
    let result = Bootstrap::read(boot).and_then(|mut b| {
        if b.value("mode") != Some("memory-child") {
            let channel = b.handle("hardware").ok_or(Error::NotFound)?;
            let hardware = Bootstrap::read(channel)?;
            sys::close(channel)?;
            b.values.extend(hardware.values);
            b.handles.extend(hardware.handles);
        }
        match b.value("mode") {
            Some("memory-check") => inventory(&b).and_then(|_| memory::check(&b)),
            Some("memory-child") => memory::child(&b),
            Some("bo-memory-check") => bo::check(&b),
            Some("firmware-preflight") => firmware_preflight(&b, false, false),
            Some("firmware-init") => firmware_preflight(&b, true, false),
            Some("compute-check") => firmware_preflight(&b, true, true),
            Some("client-vm-check") => firmware_preflight(&b, true, false),
            Some("serve") => owner_service::serve(&mut b),
            Some("inventory") => inventory(&b),
            _ => Err(Error::NotSupported),
        }
    });
    if let Err(error) = result {
        println!("agx bring-up check failed: {error:?}");
        return 1;
    }
    0
}
