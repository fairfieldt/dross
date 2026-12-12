//! I/O ports (x86): a range a program has been granted, enabled for it once and then read and written by offset.
//!
//! The grant is a resource covering the ports: from init's `ioport NAME BASE COUNT` line, or an I/O BAR from pcid
//! (`pci::Device::io_bar`). The kernel lets the process at those ports and no others until it exits.
use crate::{Error, Handle, sys};
use core::arch::asm;

#[derive(Clone, Copy, Debug)]
pub struct Ports {
    base: u16,
    count: u16,
}

impl Ports {
    /// Enables `[base, base + count)`, which `resource` must cover.
    pub fn claim(resource: Handle, base: u16, count: u16) -> sys::Result<Self> {
        if count == 0 || base.checked_add(count - 1).is_none() {
            return Err(Error::InvalidArgs);
        }
        sys::ioport_enable(resource, base, count as u32)?;
        Ok(Self { base, count })
    }
    pub fn base(&self) -> u16 {
        self.base
    }
    pub fn count(&self) -> u16 {
        self.count
    }
    fn port(&self, offset: u16, width: u16) -> u16 {
        assert!(offset.checked_add(width).is_some_and(|end| end <= self.count), "I/O port outside the claimed range");
        self.base + offset
    }
    pub fn read8(&self, offset: u16) -> u8 {
        let value: u8;
        // SAFETY: a port this process was granted; what reading it does is the caller's device's business.
        unsafe { asm!("in al, dx", in("dx") self.port(offset, 1), out("al") value, options(nomem, nostack, preserves_flags)) };
        value
    }
    pub fn write8(&self, offset: u16, value: u8) {
        // SAFETY: as in `read8`.
        unsafe { asm!("out dx, al", in("dx") self.port(offset, 1), in("al") value, options(nomem, nostack, preserves_flags)) };
    }
    pub fn read16(&self, offset: u16) -> u16 {
        let value: u16;
        // SAFETY: as in `read8`.
        unsafe { asm!("in ax, dx", in("dx") self.port(offset, 2), out("ax") value, options(nomem, nostack, preserves_flags)) };
        value
    }
    pub fn write16(&self, offset: u16, value: u16) {
        // SAFETY: as in `read8`.
        unsafe { asm!("out dx, ax", in("dx") self.port(offset, 2), in("ax") value, options(nomem, nostack, preserves_flags)) };
    }
    pub fn read32(&self, offset: u16) -> u32 {
        let value: u32;
        // SAFETY: as in `read8`.
        unsafe { asm!("in eax, dx", in("dx") self.port(offset, 4), out("eax") value, options(nomem, nostack, preserves_flags)) };
        value
    }
    pub fn write32(&self, offset: u16, value: u32) {
        // SAFETY: as in `read8`.
        unsafe { asm!("out dx, eax", in("dx") self.port(offset, 4), in("eax") value, options(nomem, nostack, preserves_flags)) };
    }
    /// Fills `words` from one 16-bit port (a disk's data register): one instruction for the lot, which a virtual
    /// machine handles in one exit.
    pub fn read16s(&self, offset: u16, words: &mut [u16]) {
        let port = self.port(offset, 2);
        // SAFETY: the port as in `read8`; REP INSW stores exactly `words.len()` words at the slice, upward (the
        // direction flag is clear in Rust code).
        unsafe {
            #[cfg(target_arch = "x86")]
            asm!("rep insw", in("dx") port, inout("edi") words.as_mut_ptr() => _, inout("ecx") words.len() => _, options(nostack, preserves_flags));
            #[cfg(target_arch = "x86_64")]
            asm!("rep insw", in("dx") port, inout("rdi") words.as_mut_ptr() => _, inout("rcx") words.len() => _, options(nostack, preserves_flags));
        }
    }
    /// Writes `words` to one 16-bit port.
    pub fn write16s(&self, offset: u16, words: &[u16]) {
        let port = self.port(offset, 2);
        // SAFETY: the port as in `read8`; REP OUTSW reads exactly `words.len()` words from the slice. The compiler
        // keeps ESI for itself on 32-bit x86, so the source pointer is swapped into it and back.
        unsafe {
            #[cfg(target_arch = "x86")]
            asm!("xchg esi, {source}", "rep outsw", "xchg esi, {source}", source = inout(reg) words.as_ptr() => _,
                in("dx") port, inout("ecx") words.len() => _, options(nostack, preserves_flags, readonly));
            #[cfg(target_arch = "x86_64")]
            asm!("rep outsw", in("dx") port, inout("rsi") words.as_ptr() => _, inout("rcx") words.len() => _, options(nostack, preserves_flags, readonly));
        }
    }
}
