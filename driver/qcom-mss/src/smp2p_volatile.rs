//! Bounded scoped SMP2P payload access. Kernel retains allocator/lock metadata;
//! a driver receives only exact local428 WRITE or remote435 READ payload scope.
use crate::{
    Error, Result,
    smp2p::{ITEM_BYTES, Snapshot, outbound_image},
};
use core::{marker::PhantomData, ptr::NonNull};
struct View<'a> {
    base: NonNull<u32>,
    _owner: PhantomData<&'a ()>,
}
impl<'a> View<'a> {
    unsafe fn new<T>(base: *const u8, bytes: usize, _owner: &'a T) -> Result<Self> {
        if bytes != ITEM_BYTES
            || base.is_null()
            || base as usize & 3 != 0
            || (base as usize).checked_add(bytes).is_none()
        {
            return Err(Error::Range);
        }
        Ok(Self { base: NonNull::new(base as *mut u32).ok_or(Error::Range)?, _owner: PhantomData })
    }
    fn read(&self, index: usize) -> u32 {
        debug_assert!(index < ITEM_BYTES / 4);
        u32::from_le(unsafe { self.base.as_ptr().add(index).read_volatile() })
    }
    fn write(&mut self, index: usize, value: u32) {
        debug_assert!(index < ITEM_BYTES / 4);
        unsafe { self.base.as_ptr().add(index).write_volatile(value.to_le()) }
    }
}
fn acquire() {
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb oshld", options(nostack, preserves_flags));
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Acquire);
}
fn release() {
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!("dmb oshst", options(nostack, preserves_flags));
    }
}
pub struct Remote<'a> {
    view: View<'a>,
    epoch: u64,
}
impl<'a> Remote<'a> {
    /// # Safety
    /// Exact validated uncached remote-owned item435 mapping,340B, read-only to
    /// host, pinned by owner for this epoch. Never a caller physical address or
    /// metadata slice. No WB alias; remote firmware is the only writer.
    pub unsafe fn new<T>(base: *const u8, bytes: usize, owner: &'a T, epoch: u64) -> Result<Self> {
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        Ok(Self { view: unsafe { View::new(base, bytes, owner) }?, epoch })
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    /// At most4 header-stability attempts,90 aligned volatile words each. Copies
    /// only published entries; no plain copy/vector reads from the shared mapping.
    pub fn snapshot(&self) -> Result<Option<Snapshot>> {
        for _ in 0..4 {
            let before: [u32; 5] = core::array::from_fn(|i| self.view.read(i));
            acquire();
            if before[1] & 255 == 0 {
                return Ok(None);
            }
            let count = (before[3] >> 16) as usize;
            if count > 16 {
                return Err(Error::Range);
            }
            let mut bytes = [0; ITEM_BYTES];
            for (i, w) in before.iter().enumerate() {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
            }
            for i in 5..5 + count * 5 {
                bytes[i * 4..i * 4 + 4].copy_from_slice(&self.view.read(i).to_le_bytes());
            }
            acquire();
            let after: [u32; 5] = core::array::from_fn(|i| self.view.read(i));
            if before == after {
                return Snapshot::parse(&bytes);
            }
        }
        Err(Error::Uncertain)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Fresh,
    Published,
    Uncertain,
}
pub struct Local<'a> {
    view: View<'a>,
    epoch: u64,
    state: State,
}
impl<'a> Local<'a> {
    /// # Safety
    /// Exact host-owned item428 mapping,340B, WRITE scope only for this item.
    /// Actual MSS epoch owner quiesced the peer and excludes every other host
    /// writer. Initialization has not yet been issued in this epoch. owner pins
    /// NC mapping and reserves physical payload for the remote's whole lifetime.
    pub unsafe fn new<T>(base: *mut u8, bytes: usize, owner: &'a T, epoch: u64) -> Result<Self> {
        if epoch == 0 {
            return Err(Error::Epoch);
        }
        Ok(Self { view: unsafe { View::new(base, bytes, owner) }?, epoch, state: State::Fresh })
    }
    /// # Safety
    /// The same exclusive kernel epoch owner retains a receipt from its successful
    /// publish_initial(). This does not reconstruct ownership from shared bytes.
    /// Mapping remains pinned; no other host writer exists.
    pub unsafe fn resume_published<T>(base: *mut u8, bytes: usize, owner: &'a T, epoch: u64) -> Result<Self> {
        let mut s = unsafe { Self::new(base, bytes, owner, epoch) }?;
        let expected = outbound_image();
        for i in [0usize, 2, 3, 5, 6, 7, 8] {
            if s.view.read(i) != u32::from_le_bytes(expected[i * 4..i * 4 + 4].try_into().unwrap()) {
                return Err(Error::Uncertain);
            }
        }
        if s.view.read(1) & !0x100 != 1 || s.view.read(4) & !3 != 0 {
            return Err(Error::Uncertain);
        }
        s.state = State::Published;
        Ok(s)
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    /// Caller kicks fixed modem SMP2P IPC bit14 only after true. Version invalid
    /// first, complete header+entry, release barrier, version1 publication last.
    pub fn publish_initial(&mut self) -> Result<bool> {
        if self.state != State::Fresh {
            return Err(Error::State);
        }
        self.state = State::Uncertain;
        let image = outbound_image();
        self.view.write(1, 0);
        release();
        for i in 0..ITEM_BYTES / 4 {
            if i != 1 {
                self.view.write(i, u32::from_le_bytes(image[i * 4..i * 4 + 4].try_into().unwrap()));
            }
        }
        release();
        self.view.write(1, u32::from_le_bytes(image[4..8].try_into().unwrap()));
        release();
        for i in 0..ITEM_BYTES / 4 {
            if self.view.read(i) != u32::from_le_bytes(image[i * 4..i * 4 + 4].try_into().unwrap()) {
                return Err(Error::Uncertain);
            }
        }
        self.state = State::Published;
        Ok(true)
    }
    fn update(&mut self, index: usize, value: u32) -> Result<bool> {
        if self.state != State::Published {
            return Err(Error::State);
        }
        if self.view.read(index) == value {
            return Ok(false);
        }
        self.state = State::Uncertain;
        self.view.write(index, value);
        release();
        if self.view.read(index) != value {
            return Err(Error::Uncertain);
        }
        self.state = State::Published;
        Ok(true)
    }
    pub fn negotiate_features(&mut self, remote_features: u32) -> Result<bool> {
        self.update(1, 1 | ((remote_features & 1) << 8))
    }
    /// Only the source-defined local ACK flag bit1 changes; no peer flags or
    /// reset-done bit is cleared. The caller kicks only after actual change.
    pub fn acknowledge_restart(&mut self, ack: bool) -> Result<bool> {
        if self.state != State::Published {
            return Err(Error::State);
        }
        let previous = self.view.read(4);
        self.update(4, (previous & !2) | if ack { 2 } else { 0 })
    }
}
// No Drop publication/reset, no metadata access, and no IPC instruction here.
