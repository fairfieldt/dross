//! Kernel-private GLINK478 index owner; never exports full descriptor WRITE.
//! Source qcom_glink_smem register(): TX tail0/head1, RX tail2/head3.
use crate::{Error, Result, smem_owner::Epoch};
use core::{marker::PhantomData, ptr::NonNull};
const LENGTH: u32 = 16384;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Fresh,
    Active,
    Uncertain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Indices {
    pub tx_tail: u32,
    pub tx_head: u32,
    pub rx_tail: u32,
    pub rx_head: u32,
}
pub struct Descriptor<'a> {
    base: NonNull<u32>,
    _owner: PhantomData<&'a ()>,
    epoch: u64,
    state: State,
    tx_head: u32,
    rx_tail: u32,
}
impl<'a> Descriptor<'a> {
    /// # Safety
    /// Exact validated item478 (32B) NC kernel mapping, pinned by owner. epoch is
    /// the actual authenticated current MSS epoch and this is its first host
    /// attach; previous host execution/queues are quiescent. The kernel retains
    /// this mapping and exposes only typed pair reads/host-index publication, not
    /// descriptor-page WRITE rights. Remote alone owns TX tail/RX head words.
    pub unsafe fn new<T>(base: *mut u8, bytes: usize, _owner: &'a T, epoch: &Epoch) -> Result<Self> {
        if bytes != 32 || base.is_null() || base as usize & 3 != 0 || (base as usize).checked_add(bytes).is_none() {
            return Err(Error::Range);
        }
        if !epoch.is_authenticated_glink() {
            return Err(Error::Correlation);
        }
        Ok(Self {
            base: NonNull::new(base.cast()).ok_or(Error::Range)?,
            _owner: PhantomData,
            epoch: epoch.id(),
            state: State::Fresh,
            tx_head: 0,
            rx_tail: 0,
        })
    }
    /// # Safety
    /// Same actual epoch owner retains the successful activate/publication
    /// receipt and its last host indices. Shared words alone cannot create it.
    pub unsafe fn resume_active<T>(
        base: *mut u8,
        bytes: usize,
        owner: &'a T,
        epoch: &Epoch,
        tx_head: u32,
        rx_tail: u32,
    ) -> Result<Self> {
        let mut edge = unsafe { Self::new(base, bytes, owner, epoch) }?;
        edge.tx_head = tx_head;
        edge.rx_tail = rx_tail;
        edge.state = State::Active;
        edge.indices()?;
        Ok(edge)
    }
    fn read(&self, i: usize) -> u32 {
        u32::from_le(unsafe { self.base.as_ptr().add(i).read_volatile() })
    }
    fn write(&mut self, i: usize, value: u32) {
        debug_assert!(i == 1 || i == 2);
        unsafe { self.base.as_ptr().add(i).write_volatile(value.to_le()) }
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn indices(&mut self) -> Result<Indices> {
        if self.state == State::Uncertain {
            return Err(Error::Uncertain);
        }
        let values =
            Indices { tx_tail: self.read(0), tx_head: self.read(1), rx_tail: self.read(2), rx_head: self.read(3) };
        acquire();
        if [values.tx_tail, values.tx_head, values.rx_tail, values.rx_head].iter().any(|v| *v >= LENGTH || v & 7 != 0) {
            self.state = State::Uncertain;
            return Err(Error::Range);
        }
        if self.state == State::Active && (values.tx_head != self.tx_head || values.rx_tail != self.rx_tail) {
            self.state = State::Uncertain;
            return Err(Error::Uncertain);
        }
        Ok(values)
    }
    /// Initialize only the two host-owned indices once, preserving both peer
    /// indices and every reserved word, even if the peer already queued VERSION.
    pub fn activate(&mut self) -> Result<Indices> {
        if self.state != State::Fresh {
            return Err(Error::Uncertain);
        }
        self.indices()?;
        self.state = State::Uncertain;
        self.write(1, 0);
        self.write(2, 0);
        release();
        if self.read(1) != 0 || self.read(2) != 0 {
            return Err(Error::Uncertain);
        }
        self.tx_head = 0;
        self.rx_tail = 0;
        self.state = State::Active;
        self.indices()
    }
    fn publish(&mut self, i: usize, value: u32) -> Result<()> {
        if self.state != State::Active {
            return Err(Error::Uncertain);
        }
        if value >= LENGTH || value & 7 != 0 {
            return Err(Error::Range);
        }
        self.indices()?;
        self.state = State::Uncertain;
        release();
        self.write(i, value);
        if self.read(i) != value {
            return Err(Error::Uncertain);
        }
        // R11 send_irq reads the host index back, then wmb before IPC. Keep
        // publication ordered before a subsequent platform kick as well.
        release();
        if i == 1 {
            self.tx_head = value
        } else {
            self.rx_tail = value
        }
        self.state = State::Active;
        Ok(())
    }
    /// Caller copied TX payload before this release publication, then kicks the
    /// fixed modem GLINK IPC bit12. A failed kick cannot replay published bytes.
    pub fn publish_tx_head(&mut self, value: u32) -> Result<()> {
        self.publish(1, value)
    }
    /// Caller finished consuming RX payload before releasing space to the peer.
    pub fn publish_rx_tail(&mut self, value: u32) -> Result<()> {
        self.publish(2, value)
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
        core::arch::asm!("dmb osh", options(nostack, preserves_flags));
    }
}
