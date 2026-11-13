//! Finite sparse SMEM inventory. No allocation metadata, FIFO or IPC writes.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{vec, vec::Vec};
use core::ops::Range;
use dross_rt::{Error, Handle, bootstrap::Bootstrap, println, sys};
use wcn3990::smem::Smem;
dross_rt::main!(main);
struct Mapping {
    base: u64,
    size: u64,
}
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, self.size);
    }
}
struct Capture {
    mapping: Mapping,
    snapshot: Vec<u8>,
    valid: Vec<Range<usize>>,
    deadline: u64,
    read_bytes: usize,
}
impl Capture {
    fn read(&mut self, at: usize, len: usize) -> Result<(), Error> {
        let end = at.checked_add(len).ok_or(Error::InvalidArgs)?;
        if at & 3 != 0 || len & 3 != 0 || end > self.snapshot.len() {
            return Err(Error::InvalidArgs);
        }
        if sys::clock() >= self.deadline {
            return Err(Error::TimedOut);
        }
        for (n, target) in self.snapshot[at..end].chunks_exact_mut(4).enumerate() {
            // SAFETY: a read-only Device Memory mapping covers this validated metadata range.
            let value = unsafe { (self.mapping.base as *const u32).add(at / 4 + n).read_volatile() };
            target.copy_from_slice(&value.to_le_bytes());
        }
        self.valid.push(at..end);
        self.read_bytes += len;
        Ok(())
    }
    fn view(&self) -> Result<Smem<'_>, Error> {
        Smem::parse_sparse(&self.snapshot, &self.valid).map_err(|_| Error::InvalidArgs)
    }
    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.snapshot[at..at + 4].try_into().unwrap())
    }
    fn half(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.snapshot[at..at + 2].try_into().unwrap())
    }
    fn allocator_headers(&mut self, part: wcn3990::smem::Partition) -> Result<(), Error> {
        // The library already validated this selected APPS/modem header and bounds.
        let low = part.offset + self.word(part.offset + 12) as usize;
        let high = part.offset + self.word(part.offset + 16) as usize;
        let mut at = part.offset + 32;
        let mut count = 0;
        while at < low {
            if count == 512 || at.checked_add(16).is_none_or(|end| end > low) {
                return Err(Error::InvalidArgs);
            }
            self.read(at, 16)?;
            count += 1;
            if self.half(at) != 0xa5a5 {
                return Err(Error::InvalidArgs);
            }
            let size = self.word(at + 4) as usize;
            let pad = self.half(at + 8) as usize;
            let hpad = self.half(at + 10) as usize;
            let next = at.checked_add(16 + hpad).and_then(|n| n.checked_add(size)).ok_or(Error::InvalidArgs)?;
            if pad > size || next <= at || next > low || next & 7 != 0 {
                return Err(Error::InvalidArgs);
            }
            at = next;
        }
        let header = (16 + part.cacheline - 1) & !(part.cacheline - 1);
        let mut at = part.offset + part.size - header;
        while at > high {
            if count == 512 {
                return Err(Error::InvalidArgs);
            }
            self.read(at, 16)?;
            count += 1;
            if self.half(at) != 0xa5a5 {
                return Err(Error::InvalidArgs);
            }
            let size = self.word(at + 4) as usize;
            let pad = self.half(at + 8) as usize;
            let start = at.checked_sub(size).ok_or(Error::InvalidArgs)?;
            if pad > size || start < high {
                return Err(Error::InvalidArgs);
            }
            at = start.checked_sub(header).ok_or(Error::InvalidArgs)?;
        }
        Ok(())
    }
}
fn inventory(boot: &Bootstrap) -> Result<(), Error> {
    use dross_rt::abi::vm;
    let memory = boot.handle("hardware/qcom-smem").ok_or(Error::NotFound)?;
    let base = boot.value_u64("qcom-smem-base").ok_or(Error::InvalidArgs)?;
    let size = boot.value_u64("qcom-smem-size").ok_or(Error::InvalidArgs)?;
    if base != 0x86000000 || size != 0x200000 || sys::mem_size(memory)? != size {
        return Err(Error::InvalidArgs);
    }
    let mapped = sys::vm_map(memory, 0, size, 0, vm::READ)?;
    let mut capture = Capture {
        mapping: Mapping { base: mapped, size },
        snapshot: vec![0; size as usize],
        valid: Vec::new(),
        deadline: sys::after_ms(2_000),
        read_bytes: 0,
    };
    capture.read(0, 208)?;
    capture.read(size as usize - 4096, 4096)?;
    println!("wcn3990-smem: SBL version={:#x} initialized={}", capture.word(64 + 7 * 4), capture.word(192));
    let geometry = match capture.view()?.partition_geometry(1) {
        Ok(Some(part)) => part,
        Ok(None) => {
            println!("wcn3990-smem: no private modem partition; global item payloads not inspected");
            return Ok(());
        }
        Err(error) => {
            println!("wcn3990-smem: table unavailable {error:?}");
            return Err(Error::InvalidArgs);
        }
    };
    if !((geometry.host0 == 0 && geometry.host1 == 1) || (geometry.host0 == 1 && geometry.host1 == 0)) {
        println!("wcn3990-smem: private modem partition absent; global fallback not inspected");
        return Ok(());
    }
    capture.read(geometry.offset, 32)?;
    let part = capture.view()?.partition(1).map_err(|_| Error::InvalidArgs)?.ok_or(Error::NotFound)?;
    println!(
        "wcn3990-smem: APPS/modem offset={:#x} bytes={:#x} hosts={}:{} cacheline={}",
        part.offset, part.size, part.host0, part.host1, part.cacheline
    );
    capture.allocator_headers(part)?;
    let mut descriptor = None;
    for id in [478, 479, 480] {
        match capture.view()?.item(1, id) {
            Ok(Some(item)) => {
                println!(
                    "wcn3990-smem: item={id} offset={:#x} bytes={:#x} cached={}",
                    item.offset, item.size, item.cached
                );
                if id == 478 {
                    descriptor = Some(item);
                }
            }
            Ok(None) => println!("wcn3990-smem: item={id} absent"),
            Err(error) => {
                println!("wcn3990-smem: item={id} invalid {error:?}");
                return Err(Error::InvalidArgs);
            }
        }
    }
    if let Some(item) = descriptor {
        if item.size != 32
            || item.offset < part.offset
            || item.offset.checked_add(32).is_none_or(|end| end > part.offset + part.size)
        {
            return Err(Error::InvalidArgs);
        }
        capture.read(item.offset, 32)?;
        println!(
            "wcn3990-smem: TX tail={} head={}; RX tail={} head={} (snapshot only)",
            capture.word(item.offset),
            capture.word(item.offset + 4),
            capture.word(item.offset + 8),
            capture.word(item.offset + 12)
        );
    }
    println!(
        "wcn3990-smem: sparse capture {} bytes in {} ranges; no FIFO payload reads or shared-memory writes",
        capture.read_bytes,
        capture.valid.len()
    );
    println!("wcn3990-smem: inventory complete; firmware liveness unverified");
    Ok(())
}
fn main(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(boot) => boot,
        Err(error) => {
            println!("wcn3990-smem: bootstrap error {error:?}");
            return 1;
        }
    };
    match inventory(&boot) {
        Ok(()) => 0,
        Err(error) => {
            println!("wcn3990-smem: stopped {error:?}");
            1
        }
    }
}
