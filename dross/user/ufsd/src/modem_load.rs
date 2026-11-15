//! The modem's firmware from the phone's own modem partition, as a normal OS
//! loads it: ufsd serves `modem_<active slot>` on LUN 4 read-only as `block/modem`
//! (`probe::ModemFirmware`), phone-modemd reads it through `bytes`, the
//! FAT reader finds `image/mba.mbn`, `image/wlanmdsp.mbn` and the modem's
//! `modem.mdt` and splits, the splits are packed into the MSS bundle as
//! pack-modem.py packs them, and each of the three is sealed by the kernel
//! (MEM_SEAL_FIRMWARE), which keeps it only if it is a pinned file.
use crate::{
    modem_fat::{Bytes, Fat, bundle_header, bundle_parts},
};
use alloc::vec::Vec;
use dross_abi::vm;
use dross_rt::{Handle, println, sys};

const PAGE: u64 = 4096;

/// The three immutable firmware objects the modem takes: boot modules, or copies sealed from the modem partition.
#[derive(Clone, Copy)]
pub struct Firmware {
    pub mba: Handle,
    pub bundle: Handle,
    pub wlan: Handle,
}
/// Process memory to fill, then seal.
struct Staged {
    memory: Handle,
    at: u64,
    size: u64,
}
impl Staged {
    fn new(bytes: u64) -> Result<Self, &'static str> {
        let size = bytes.next_multiple_of(PAGE).max(PAGE);
        let memory = sys::mem_create(size, 0).map_err(|_| "memory")?;
        let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).map_err(|_| "map")?;
        Ok(Self { memory, at, size })
    }
    fn write(&mut self, offset: u64, bytes: &[u8]) -> crate::modem_fat::Result<()> {
        if offset.checked_add(bytes.len() as u64).is_none_or(|e| e > self.size) {
            return Err(crate::modem_fat::FatError::Range);
        }
        // SAFETY: `at` maps `size` bytes of this process's own fresh Memory.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), (self.at + offset) as *mut u8, bytes.len()) };
        Ok(())
    }
    /// Seal the first `length` bytes and let the staging copy go.
    fn seal(self, authority: Handle, length: u64, name: &str) -> Result<Handle, &'static str> {
        let sealed = sys::mem_seal_firmware(authority, self.memory, length);
        let _ = sys::vm_unmap(self.at, self.size);
        let _ = sys::close(self.memory);
        sealed.inspect_err(|e| println!("modem firmware: {name} not sealed {e:?}")).map_err(|_| "seal")
    }
}

fn file<B: crate::modem_fat::Bytes>(authority: Handle, fat: &mut Fat<B>, name: &str) -> Result<Handle, &'static str> {
    let entry = fat.find(&["image", name]).map_err(|_| "file missing")?;
    let mut staged = Staged::new(entry.size as u64)?;
    fat.read(&entry, &mut |at, bytes| staged.write(at, bytes)).map_err(|_| "file read")?;
    staged.seal(authority, entry.size as u64, name)
}

fn bundle<B: crate::modem_fat::Bytes>(authority: Handle, fat: &mut Fat<B>) -> Result<Handle, &'static str> {
    let names = bundle_parts(|name| fat.find(&["image", name]).is_ok());
    let mut entries = Vec::new();
    for (id, name) in &names {
        entries.push((*id, fat.find(&["image", name]).map_err(|_| "bundle part missing")?));
    }
    let header = bundle_header(&entries.iter().map(|(id, e)| (*id, e.size as u64)).collect::<Vec<_>>())
        .ok_or("bundle layout")?;
    let total = header.len() as u64 + entries.iter().map(|(_, e)| e.size as u64).sum::<u64>();
    let mut staged = Staged::new(total)?;
    staged.write(0, &header).map_err(|_| "bundle")?;
    let mut offset = header.len() as u64;
    for (_, entry) in &entries {
        fat.read(entry, &mut |at, bytes| staged.write(offset + at, bytes)).map_err(|_| "bundle read")?;
        offset += entry.size as u64;
    }
    staged.seal(authority, total, "modem bundle")
}

/// Read and seal the three files from `bytes`, the partition's `size` bytes. `authority` is the modem-start authority
/// the kernel's seal takes, so only the process that may start the modem seals its firmware.
pub fn load<B: Bytes>(authority: Handle, bytes: B, size: u64) -> Result<Firmware, &'static str> {
    let started = sys::clock();
    let mut fat = Fat::open(bytes, size).map_err(|_| "not a FAT volume")?;
    let firmware = Firmware {
        mba: file(authority, &mut fat, "mba.mbn")?,
        wlan: file(authority, &mut fat, "wlanmdsp.mbn")?,
        bundle: bundle(authority, &mut fat)?,
    };
    println!("modem firmware: read and sealed in {} ms", (sys::clock() - started) / 1_000_000);
    Ok(firmware)
}
