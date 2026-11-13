// SPDX-License-Identifier: GPL-2.0-only
//! Trusted reporter boundary. Whole MCA pages still contain 0x700/0x704;
//! only the source whitelist may be read. No FIFO page is granted at all.
use crate::{
    inventory::{self, WINDOWS},
    read::{self, Fault, ReadIo, Register},
};
use alloc::{format, vec::Vec};
use dross_abi::{io, rights, vm};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
pub fn info(h: Handle) -> Result<[u64; 6], Error> {
    let mut words = [0; 6];
    sys::raw(
        dross_abi::sys::OBJECT_INFO,
        [h.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0],
    )?;
    Ok(words)
}
/// Kernel/SDK descriptors are already queued, but every read is still bounded.
/// Reject malformed lines, missing/extra tags and unconsumed attachments rather
/// than relying on the legacy parser's intentionally permissive behavior.
pub fn receive(channel: Handle) -> Result<Bootstrap, Error> {
    receive_until(channel, sys::after_ms(5000))
}
pub fn receive_until(channel: Handle, deadline: u64) -> Result<Bootstrap, Error> {
    let mut bytes = alloc::vec![0; dross_abi::MSG_BYTES];
    let mut handles = alloc::vec![Handle(0); dross_abi::MSG_HANDLES];
    let (length, count) = sys::channel_read(channel, &mut bytes, &mut handles, deadline)?;
    let text = core::str::from_utf8(&bytes[..length]).map_err(|_| Error::InvalidArgs)?;
    if !text.ends_with('\n')
        || text.lines().filter(|line| line.starts_with('@')).count() != count
        || text
            .lines()
            .any(|line| line.is_empty() || (!line.starts_with('@') && !line.contains(' ')))
    {
        return Err(Error::InvalidArgs);
    }
    let b = Bootstrap::parse(&bytes[..length], &handles[..count]);
    if b.handles.len() != count {
        return Err(Error::InvalidArgs);
    }
    Ok(b)
}
pub fn metadata(d: &Bootstrap) -> Result<(), Error> {
    if d.handles.len() != WINDOWS.len()
        || d.values.len() != 5 + WINDOWS.len() * 2
        || d.value("chip") != Some("33042")
        || d.value("board") != Some("apple,j413")
        || d.value("profile") != Some(inventory::PROFILE)
        || d.value_u64("version") != Some(1)
        || d.value_u64("nco-ref-hz") != Some(inventory::NCO_REF_HZ)
    {
        return Err(Error::InvalidArgs);
    }
    for (i, w) in WINDOWS.iter().enumerate() {
        if d.handles[i].0 != w.name
            || d.value_u64(&format!("{}-base", w.name)) != Some(w.base)
            || d.value_u64(&format!("{}-size", w.name)) != Some(4096)
        {
            return Err(Error::InvalidArgs);
        }
    }
    if d.values
        .iter()
        .enumerate()
        .any(|(i, v)| d.values[..i].iter().any(|old| old.0 == v.0))
    {
        return Err(Error::InvalidArgs);
    }
    Ok(())
}
pub fn device_info(words: [u64; 6]) -> bool {
    words[0] == 1 && words[1] == inventory::RIGHTS as u64 && words[2] == 4096 && words[3] == 0
}
/// Caller owns all mapped pages through the operation; used identically for
/// actual RO device maps and the separate CPU fixture's ordinary RO RAM maps.
/// This grants no mapping or MMIO authority by itself.
pub unsafe fn load(pages: &[u64; 20], r: Register) -> Result<u64, Fault> {
    if !r.allowed() {
        return Err(Fault::Bounds);
    }
    let address = pages[r.page as usize]
        .checked_add(r.offset as u64)
        .ok_or(Fault::Bounds)?;
    if address % (r.width as u64) != 0 {
        return Err(Fault::Bounds);
    }
    io::device_fence();
    let value = if r.width == 4 {
        io::read32(address) as u64
    } else {
        io::read64(address)
    };
    io::device_fence();
    Ok(value)
}
pub struct Owner {
    _descriptor: Bootstrap,
    _derived: Vec<Handle>,
    pages: [u64; 20],
}
impl Owner {
    pub fn open(d: Bootstrap) -> Result<Self, Error> {
        metadata(&d)?;
        for (_, h) in &d.handles {
            if !device_info(info(*h)?) || sys::mem_size(*h)? != 4096 {
                return Err(Error::AccessDenied);
            }
        }
        let mut pages = [0; 20];
        let mut derived = Vec::new();
        derived.try_reserve_exact(20).map_err(|_| Error::NoMemory)?;
        for (i, (_, h)) in d.handles.iter().enumerate() {
            match sys::vm_map(*h, 0, 4096, 0, vm::READ | vm::WRITE) {
                Err(Error::AccessDenied) => {}
                _ => return Err(Error::AccessDenied),
            }
            pages[i] = sys::vm_map(*h, 0, 4096, 0, vm::READ)?;
            let (child, offset, extent) = sys::vm_memory(pages[i])?;
            let words = info(child)?;
            if offset != 0
                || extent != 4096
                || words[0] != 1
                || words[1] & rights::WRITE as u64 != 0
            {
                return Err(Error::AccessDenied);
            }
            match sys::vm_map(child, 0, 4096, 0, vm::READ | vm::WRITE) {
                Err(Error::AccessDenied) => {}
                _ => return Err(Error::AccessDenied),
            }
            derived.push(child);
        }
        Ok(Self {
            _descriptor: d,
            _derived: derived,
            pages,
        })
    }
}
impl ReadIo for Owner {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn load(&mut self, r: Register) -> Result<u64, Fault> {
        unsafe { load(&self.pages, r) }
    }
}
/// Bounded snapshot and single ACK exchange, after the independent exporter has
/// admitted its RAM file. No retransmit, hardware retry, reset or cleanup write.
pub fn run(boot: Handle) -> Result<(), Error> {
    use dross_rt::{
        deadline::{Deadline, Duration},
        owned,
    };
    let b = receive(boot)?;
    sys::close(boot)?;
    if b.handles.len() != 2 + usize::from(b.handle("pci").is_some())
        || b.handles
            .iter()
            .enumerate()
            .any(|(i, v)| b.handles[..i].iter().any(|old| old.0 == v.0))
        || b.values
            .iter()
            .enumerate()
            .any(|(i, v)| b.values[..i].iter().any(|old| old.0 == v.0))
        || !b.values.iter().all(|v| match v.0.as_str() {
            "program" => v.1 == "apple-audio-transport-ro",
            "boot-epoch" => v.1.parse::<u64>().is_ok(),
            "cpu" => v.1.parse::<u64>().is_ok(),
            _ => false,
        })
    {
        return Err(Error::InvalidArgs);
    }
    let descriptor = b.handle("descriptor").ok_or(Error::InvalidArgs)?;
    let snapshot = b.handle("snapshot").ok_or(Error::InvalidArgs)?;
    for (name, h) in &b.handles {
        if name == "pci" {
            sys::close(*h)?
        } else if !matches!(name.as_str(), "descriptor" | "snapshot") {
            return Err(Error::AccessDenied);
        }
    }
    let epoch = b
        .value_u64("boot-epoch")
        .filter(|e| *e != 0)
        .ok_or(Error::InvalidArgs)?;
    let channel = info(snapshot)?;
    if channel[0] != 2
        || channel[1] & (rights::READ | rights::WRITE | rights::WAIT) as u64
            != (rights::READ | rights::WRITE | rights::WAIT) as u64
    {
        return Err(Error::AccessDenied);
    }
    let d = receive(descriptor)?;
    sys::close(descriptor)?;
    let mut owner = Owner::open(d)?;
    let borrowed = unsafe { owned::BorrowedHandle::<owned::Untyped>::from_raw(snapshot) };
    let ready = owned::receive(borrowed, Deadline::from_now(Duration::from_secs(5)))?;
    if ready.handle_count() != 0 || ready.bytes() != crate::snapshot::READY {
        return Err(Error::InvalidArgs);
    }
    let c = read::capture(&mut owner, epoch, false);
    let frame = crate::snapshot::encode(&c).ok_or(Error::InvalidArgs)?;
    let expected = crate::snapshot::ack(&frame).ok_or(Error::InvalidArgs)?;
    sys::channel_write(snapshot, &frame, &[])?;
    let reply = owned::receive(borrowed, Deadline::from_now(Duration::from_secs(5)))?;
    if reply.handle_count() != 0 || reply.bytes() != expected {
        return Err(Error::InvalidArgs);
    }
    dross_rt::println!(
        "audio-transport-ro: raw snapshot saved/read back samples={} fault={:?}; no writes or transport readiness claim",
        c.samples.len(),
        c.fault
    );
    Ok(())
}
