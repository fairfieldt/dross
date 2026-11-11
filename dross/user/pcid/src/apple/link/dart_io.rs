// SPDX-License-Identifier: GPL-2.0-or-later
//! Exact private PMGR RPC and fenced RO load, also exercised over CPU RAM.
use pcid::apple::link::{DartArea, DartPower, DartRegister, Fault};
use pcid::apple::{
    Header,
    link::{BarSnapshot, ClockGuard},
};
fn read(address: u64, deadline: u64, clock: &mut ClockGuard) -> Result<u32, Fault> {
    clock.observe(dross_rt::sys::clock(), deadline)?;
    dross_abi::io::device_fence();
    let value = dross_abi::io::read32(address);
    dross_abi::io::device_fence();
    clock.observe(dross_rt::sys::clock(), deadline)?;
    Ok(value)
}
fn fixed(pages: &[u64; 8], deadline: u64, clock: &mut ClockGuard) -> Result<(), Fault> {
    // Same masks and tuple as ConfigAccess::guard + native_discovery::active.
    for (offset, set, clear) in [(0x800, 1, 0), (0x804, 1, 0), (0x814, 1, 0), (0x208, 1, 4)] {
        let raw = read(pages[0] + offset, deadline, clock)?;
        if raw == u32::MAX || raw & set != set || raw & clear != 0 {
            return Err(Fault::Hardware);
        }
    }
    for (page, id, command) in [(2, 0x100c106b, 2), (3, 0x443314e4, 2), (4, 0x5f7114e4, 0)] {
        if read(pages[page], deadline, clock)? != id
            || read(pages[page] + 4, deadline, clock)? & 0xffff != command
        {
            return Err(Fault::Config);
        }
    }
    if read(pages[2] + 0x18, deadline, clock)? & 0xffffff != 0x10100 {
        return Err(Fault::Bridge);
    }
    for (page, offset, expected) in [
        (2, 0x20, 0xc100c000),
        (2, 0x24, 0x1fff1),
        (2, 0x28, 0),
        (2, 0x2c, 0),
        (3, 0x10, 0xc1000004),
        (3, 0x14, 0),
        (3, 0x18, 0xc0000004),
        (3, 0x1c, 0),
    ] {
        if read(pages[page] + offset, deadline, clock)? != expected {
            return Err(Fault::Config);
        }
    }
    Ok(())
}
/// Each address must be an actual4KiB mapping retained by this private owner.
/// Separate from legacy bounded config tracing; no trace limit is changed.
pub unsafe fn group(
    pages: &[u64; 8],
    deadline: u64,
    clock: &mut ClockGuard,
) -> Result<(BarSnapshot, u32), Fault> {
    fixed(pages, deadline, clock)?;
    let mut headers = [Header { words: [0; 16] }; 3];
    for (header, page) in headers.iter_mut().zip([2, 3, 4]) {
        for (index, word) in header.words.iter_mut().enumerate() {
            *word = read(pages[page] + index as u64 * 4, deadline, clock)?;
        }
    }
    let msi_config = read(pages[0] + 0x124, deadline, clock)?;
    let mut routes = [0; 64];
    for (index, word) in routes.iter_mut().enumerate() {
        *word = read(pages[0] + 0x828 + index as u64 * 4, deadline, clock)?;
    }
    let selector = read(pages[3] + 0x80, deadline, clock)?;
    fixed(pages, deadline, clock)?;
    Ok((
        BarSnapshot {
            root: headers[0],
            wifi: headers[1],
            bluetooth: headers[2],
            msi_config,
            routes,
        },
        selector,
    ))
}
pub fn power(client: &mut apple_pmgr::client::Client, deadline: u64) -> Result<DartPower, Fault> {
    let observation = client
        .read_state(apple_pmgr::Domain::PcieGp, deadline)
        .map_err(|_| Fault::Transport)?;
    Ok(DartPower {
        raw: observation.raw,
        measured_ns: observation.measured_ns,
        uncertain: observation.uncertain,
    })
}
/// Caller owns three valid4KiB READ views. Register construction admits only
/// the source read set; this is code confinement, not a per-register kernel ACL.
pub unsafe fn load(dart0: u64, dart1: u64, port: u64, register: DartRegister) -> u32 {
    let offset = register.offset() as u64;
    let address = match register.area() {
        DartArea::Dart => {
            if offset < 4096 {
                dart0 + offset
            } else {
                dart1 + offset - 4096
            }
        }
        DartArea::Port => port + offset,
    };
    dross_abi::io::device_fence();
    let value = dross_abi::io::read32(address);
    dross_abi::io::device_fence();
    value
}

/// Caller retains the checked mapping set. Shared verbatim by native adapter
/// and the4-core RAM fixture; a late sample keeps its loaded raw word.
pub unsafe fn sample(
    pages: &[u64; 8],
    register: DartRegister,
    deadline: u64,
    clock: &mut ClockGuard,
) -> pcid::apple::link::Sample<u32> {
    let mut raw = None;
    let outcome = (|| {
        clock.observe(dross_rt::sys::clock(), deadline)?;
        raw = Some(unsafe { load(pages[6], pages[7], pages[0], register) });
        clock.observe(dross_rt::sys::clock(), deadline)?;
        Ok(())
    })();
    pcid::apple::link::Sample { raw, outcome }
}
