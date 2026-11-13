//! Bounded SPSC GLINK SMEM FIFO ownership. No polling loops or implicit resets.
//! Linux v6.12 qcom_glink_smem.c: 8-byte alignment, 8+8-byte TX reserve.
use crate::{Error, Result};
use alloc::{vec, vec::Vec};
use core::{
    ptr::NonNull,
    sync::atomic::{Ordering, compiler_fence},
};

/// An uncached, platform-authorized shared-memory mapping; not ordinary Rust memory.
pub struct Shared {
    base: NonNull<u8>,
    len: usize,
}
impl Shared {
    /// # Safety
    /// The mapping must remain valid, uncached and scoped to this SMEM region.
    /// No alias may perform unsynchronized host writes. Remote writes are allowed.
    pub unsafe fn new(base: *mut u8, len: usize) -> Result<Self> {
        if len == 0 || len > isize::MAX as usize || (base as usize).checked_add(len).is_none() || base as usize & 3 != 0
        {
            return Err(Error::Range);
        }
        Ok(Self { base: NonNull::new(base).ok_or(Error::Range)?, len })
    }
    fn range(&self, at: usize, len: usize) -> Result<()> {
        if at.checked_add(len).is_none_or(|end| end > self.len) {
            return Err(Error::Range);
        }
        Ok(())
    }
    pub fn read32(&self, at: usize) -> Result<u32> {
        self.range(at, 4)?;
        if at & 3 != 0 {
            return Err(Error::Range);
        }
        Ok(u32::from_le(unsafe { self.base.as_ptr().add(at).cast::<u32>().read_volatile() }))
    }
    fn write32(&mut self, at: usize, value: u32) -> Result<()> {
        self.range(at, 4)?;
        if at & 3 != 0 {
            return Err(Error::Range);
        }
        unsafe {
            self.base.as_ptr().add(at).cast::<u32>().write_volatile(value.to_le());
        }
        Ok(())
    }
    fn copy_from(&self, at: usize, target: &mut [u8]) -> Result<()> {
        self.range(at, target.len())?;
        for (n, b) in target.iter_mut().enumerate() {
            *b = unsafe { self.base.as_ptr().add(at + n).read_volatile() };
        }
        Ok(())
    }
    fn copy_to(&mut self, at: usize, bytes: &[u8]) -> Result<()> {
        self.range(at, bytes.len())?;
        for (n, b) in bytes.iter().enumerate() {
            unsafe {
                self.base.as_ptr().add(at + n).write_volatile(*b);
            }
        }
        Ok(())
    }
}
fn acquire() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb oshld", options(nostack, preserves_flags));
    }
    compiler_fence(Ordering::Acquire);
}
fn release() {
    compiler_fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb oshst", options(nostack, preserves_flags));
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Transmit,
    Receive,
}
pub struct Fifo {
    shared: Shared,
    data: usize,
    length: usize,
    head: usize,
    tail: usize,
    role: Role,
    owned: u32,
}
impl Fifo {
    /// Creates a FIFO view of already allocated SMEM items. The caller must
    /// prove a fresh transport epoch separately before zeroing host indices.
    pub fn new(shared: Shared, data: usize, length: usize, head: usize, tail: usize, role: Role) -> Result<Self> {
        if length < 32 || length & 7 != 0 || length > u32::MAX as usize || data & 7 != 0 || head == tail {
            return Err(Error::Range);
        }
        shared.range(data, length)?;
        for index in [head, tail] {
            shared.range(index, 4)?;
            if index & 3 != 0 || index >= data && index < data + length {
                return Err(Error::Range);
            }
        }
        let owned = shared.read32(if role == Role::Transmit { head } else { tail })?;
        let s = Self { shared, data, length, head, tail, role, owned };
        s.indices()?;
        Ok(s)
    }
    pub fn capacity(&self) -> usize {
        self.length
    }
    fn indices(&self) -> Result<(usize, usize)> {
        let head = self.shared.read32(self.head)? as usize;
        let tail = self.shared.read32(self.tail)? as usize;
        if head >= self.length || tail >= self.length || (head | tail) & 7 != 0 {
            return Err(Error::Range);
        }
        let owned = if self.role == Role::Transmit { head } else { tail };
        if owned != self.owned as usize {
            return Err(Error::Uncertain);
        }
        acquire();
        Ok((head, tail))
    }
    pub fn available(&self) -> Result<usize> {
        let (head, tail) = self.indices()?;
        let used = if head >= tail { head - tail } else { self.length - tail + head };
        Ok(if self.role == Role::Receive { used } else { self.length.saturating_sub(used + 16) })
    }
    /// Copies and publishes a command; successful return requires an IPC kick
    /// by the executor. Bytes remain published even if that kick later fails.
    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if self.role != Role::Transmit {
            return Err(Error::Unsupported);
        }
        let padded = bytes.len().checked_add(7).ok_or(Error::Range)? & !7;
        if bytes.is_empty() || padded > self.available()? {
            return Err(Error::Busy);
        }
        self.write_inner(bytes, padded)
    }
    /// Uses the dedicated reserved slot, leaving FIFO_FULL_RESERVE intact.
    pub fn read_notification(&mut self) -> Result<()> {
        if self.role != Role::Transmit {
            return Err(Error::Unsupported);
        }
        let (head, tail) = self.indices()?;
        let free = if tail <= head { self.length - head + tail } else { tail - head };
        if free < 16 {
            return Err(Error::Busy);
        }
        self.write_inner(&[13, 0, 0, 0, 0, 0, 0, 0], 8)
    }
    fn write_inner(&mut self, bytes: &[u8], padded: usize) -> Result<()> {
        let head = self.owned as usize;
        let first = bytes.len().min(self.length - head);
        self.shared.copy_to(self.data + head, &bytes[..first])?;
        if first < bytes.len() {
            self.shared.copy_to(self.data, &bytes[first..])?;
        }
        for n in bytes.len()..padded {
            self.shared.copy_to(self.data + (head + n) % self.length, &[0])?;
        }
        release();
        let next = ((head + padded) % self.length) as u32;
        self.shared.write32(self.head, next)?;
        self.owned = next;
        Ok(())
    }
    pub fn peek(&self, offset: usize, count: usize) -> Result<Vec<u8>> {
        if self.role != Role::Receive {
            return Err(Error::Unsupported);
        }
        let available = self.available()?;
        if offset.checked_add(count).is_none_or(|n| n > available) {
            return Err(Error::Length);
        }
        let start = (self.owned as usize + offset) % self.length;
        let mut out = vec![0; count];
        let first = count.min(self.length - start);
        self.shared.copy_from(self.data + start, &mut out[..first])?;
        if first < count {
            self.shared.copy_from(self.data, &mut out[first..])?;
        }
        Ok(out)
    }
    pub fn consume(&mut self, count: usize) -> Result<()> {
        if self.role != Role::Receive {
            return Err(Error::Unsupported);
        }
        if count == 0 || count & 7 != 0 || count > self.available()? {
            return Err(Error::Length);
        }
        // Complete all reads before releasing the space back to the producer.
        #[cfg(target_arch = "aarch64")]
        unsafe {
            core::arch::asm!("dmb osh", options(nostack, preserves_flags));
        }
        compiler_fence(Ordering::SeqCst);
        let next = ((self.owned as usize + count) % self.length) as u32;
        self.shared.write32(self.tail, next)?;
        self.owned = next;
        Ok(())
    }
}
