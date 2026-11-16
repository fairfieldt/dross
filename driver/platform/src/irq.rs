#[allow(unused_imports)]
use crate::prelude::*;
use crate::Result;
use core::time::Duration;

/// A notification raised by a device interrupt (an eventfd on Linux, a notification object on a microkernel).
pub struct IrqEvent {
    inner: Box<dyn IrqWait>,
}

/// What a backend provides behind [`IrqEvent`].
pub trait IrqWait: Send + Sync {
    /// Waits until the interrupt fires at least once, then returns how many times it fired since the last wait or
    /// take (≥ 1). `None` waits forever.
    fn wait(&self, timeout: Option<Duration>) -> Result<u64>;

    /// How many times it fired since the last wait or take, without waiting (0 if not at all).
    fn take(&self) -> Result<u64>;

    /// The descriptor behind the notification (an eventfd on Linux), for handing it to another process.
    fn raw_fd(&self) -> Option<i32> {
        None
    }

    /// Has a message on channel `channel` (a dross handle) also wake [`wait`](Self::wait), so a driver waits for
    /// its interrupt and its clients at once. Only where interrupts are notifications.
    fn bind_channel(&self, _channel: u32) -> Result<()> {
        Err(crate::Error::Unsupported("binding a channel to an interrupt".into()))
    }
}

impl IrqEvent {
    pub fn new(inner: Box<dyn IrqWait>) -> Self {
        IrqEvent { inner }
    }

    /// Returns `Err(Error::Timeout)` if nothing arrives in time.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<u64> {
        self.inner.wait(timeout)
    }

    pub fn take(&self) -> Result<u64> {
        self.inner.take()
    }

    pub fn raw_fd(&self) -> Option<i32> {
        self.inner.raw_fd()
    }

    /// A message on `channel` (a dross handle) wakes [`wait`](Self::wait) too.
    pub fn bind_channel(&self, channel: u32) -> Result<()> {
        self.inner.bind_channel(channel)
    }
}
