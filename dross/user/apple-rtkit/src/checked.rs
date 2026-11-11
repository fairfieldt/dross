// SPDX-License-Identifier: GPL-2.0-or-later
//! Checked publication for an already initialized, owner-serialized RTKit.
//! Errors are terminal for this guard. They never imply coprocessor stop.
use dross_abi::io;
use dross_rt::sys;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Clock,
    Deadline,
    UnexpectedMessage,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub fault: Fault,
    /// Conservative: the first TX data word may already have been written.
    /// The owner must retain even when the endpoint/doorbell was not written.
    pub may_have_published: bool,
}
#[derive(Default)]
pub struct Clock {
    last: Option<u64>,
    fault: Option<Fault>,
}
impl Clock {
    pub const fn new() -> Self {
        Self {
            last: None,
            fault: None,
        }
    }
    pub fn observe(&mut self, now: u64) -> Result<u64, Fault> {
        if let Some(fault) = self.fault {
            return Err(fault);
        }
        if self.last.is_some_and(|last| now < last) {
            self.fault = Some(Fault::Clock);
            return Err(Fault::Clock);
        }
        self.last = Some(now);
        Ok(now)
    }
    pub fn check(&mut self, now: u64, deadline: u64) -> Result<u64, Fault> {
        self.observe(now)?;
        if now >= deadline || deadline == u64::MAX {
            self.fault = Some(Fault::Deadline);
            return Err(Fault::Deadline);
        }
        Ok(now)
    }
    pub(super) fn refuse(&mut self, may_have_published: bool) -> Error {
        self.fault = Some(Fault::UnexpectedMessage);
        Error {
            fault: Fault::UnexpectedMessage,
            may_have_published,
        }
    }
}

// Private injection seam: production MMIO and the host recorder execute the
// same decisions, clock checks and I/O sequence. It is not a wire interface.
pub(super) trait Io {
    fn now(&mut self) -> u64;
    fn read32(&mut self, address: u64) -> u32;
    fn read64(&mut self, address: u64) -> u64;
    fn write32(&mut self, address: u64, value: u32);
    fn write64(&mut self, address: u64, value: u64);
    fn fence(&mut self);
    fn wait(&mut self);
}
pub(super) struct Native;
impl Io for Native {
    fn now(&mut self) -> u64 {
        sys::clock()
    }
    fn read32(&mut self, address: u64) -> u32 {
        io::read32(address)
    }
    fn read64(&mut self, address: u64) -> u64 {
        io::read64(address)
    }
    fn write32(&mut self, address: u64, value: u32) {
        io::write32(address, value);
    }
    fn write64(&mut self, address: u64, value: u64) {
        io::write64(address, value);
    }
    fn fence(&mut self) {
        io::device_fence();
    }
    fn wait(&mut self) {
        super::pause();
    }
}
pub(super) fn check(
    io: &mut impl Io,
    clock: &mut Clock,
    deadline: u64,
    may_have_published: bool,
) -> Result<(), Error> {
    clock
        .check(io.now(), deadline)
        .map(|_| ())
        .map_err(|fault| Error {
            fault,
            may_have_published,
        })
}
pub(super) fn send(
    io: &mut impl Io,
    mailbox: u64,
    ep: u8,
    message: u64,
    payload: Option<(u64, u32)>,
    clock: &mut Clock,
    deadline: u64,
) -> Result<(), Error> {
    check(io, clock, deadline, false)?;
    if let Some((address, value)) = payload {
        io.write32(address, value);
        io.fence();
        check(io, clock, deadline, false)?;
    }
    loop {
        check(io, clock, deadline, false)?;
        let busy = io.read32(mailbox + 0x110) & (1 << 16) != 0;
        // A status access/preemption can itself cross the deadline or regress.
        check(io, clock, deadline, false)?;
        if !busy {
            break;
        }
        io.wait();
    }
    // Both TX words have independent pre/post checks. A partial first-word
    // write is never retried or followed by another command after failure.
    check(io, clock, deadline, false)?;
    io.write64(mailbox + 0x800, message);
    io.fence();
    check(io, clock, deadline, true)?;
    io.write64(mailbox + 0x808, ep as u64);
    io.fence();
    check(io, clock, deadline, true)
}
