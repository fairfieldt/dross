//! Fixed SDM845 AOP mailbox startup and modem load-state transaction.
//! Matching R11 msm_qmp descriptor/init/send primitives; no arbitrary messages.
use crate::{Error, Result};
use core::mem::ManuallyDrop;
pub const BASE: u64 = 0x0c300000;
pub const BYTES: u32 = 0x100000;
pub const IPC: u64 = 0x1799000c;
pub const IRQ: u32 = 421;
pub const MAGIC: u32 = 0x4d41494c;
pub const UP: u32 = 0x0000ffff;
pub const DOWN: u32 = 0xffff0000;
pub const MODEM_ON: &[u8] = b"{class: image, res: load_state, name: modem, val: on}";
pub const PACKET_BYTES: usize = 96;
/// Owns the exclusive fixed AOP mailbox; accesses are aligned volatile 32-bit
/// Device memory. kick orders prior stores then writes exactly IPC bit0, no RMW.
/// No second QMP client may issue while this transaction owns the mailbox.
pub trait Registers {
    fn read32(&mut self, offset: u32) -> Result<u32>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<()>;
    fn barrier(&mut self);
    fn kick(&mut self) -> Result<()>;
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    pub tx_offset: u32,
    pub tx_bytes: u32,
    pub rx_offset: u32,
    pub rx_bytes: u32,
}
impl Layout {
    pub fn parse(words: &[u32; 16]) -> Result<Self> {
        if words[0] != MAGIC || words[1] != 1 || words[2] != 0 {
            return Err(Error::Format);
        }
        let s = Self { tx_offset: words[14], tx_bytes: words[13], rx_offset: words[8], rx_bytes: words[7] };
        for (offset, bytes) in [(s.tx_offset, s.tx_bytes), (s.rx_offset, s.rx_bytes)] {
            if offset < 64
                || offset & 3 != 0
                || bytes < 100
                || bytes & 3 != 0
                || offset.checked_add(bytes).is_none_or(|end| end > BYTES)
            {
                return Err(Error::Range);
            }
        }
        if s.tx_offset < s.rx_offset + s.rx_bytes && s.rx_offset < s.tx_offset + s.tx_bytes {
            return Err(Error::Range);
        }
        if words[3] != UP {
            return Err(Error::State);
        }
        for i in [4, 5, 6, 9, 10, 11, 12] {
            if ![UP, DOWN].contains(&words[i]) {
                return Err(Error::State);
            }
        }
        Ok(s)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Fresh,
    Link,
    Channel,
    Ready,
    AwaitingAck,
    On,
    Uncertain,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Advanced(Phase),
    Waiting,
    Complete,
}
pub struct Mailbox<R: Registers> {
    io: ManuallyDrop<R>,
    phase: Phase,
    layout: Option<Layout>,
    deadline: u64,
    last: u64,
    polls: u32,
    touched: bool,
    remote_channel_acked: bool,
}
impl<R: Registers> Mailbox<R> {
    /// # Safety
    /// Actual kernel boot coordinator owns the exclusive QMP channel from this
    /// host epoch, holds its admitted fixed resources and finite BootGuard. A
    /// mailbox descriptor or numeric address alone is not ownership proof.
    pub unsafe fn new(io: R) -> Self {
        Self {
            io: ManuallyDrop::new(io),
            phase: Phase::Fresh,
            layout: None,
            deadline: 0,
            last: 0,
            polls: 0,
            touched: false,
            remote_channel_acked: false,
        }
    }
    /// Current source-defined channel/descriptor observations corroborate the
    /// retained ACK receipt; these reads do not create ownership or renew it.
    pub fn verify_on(&mut self) -> Result<()> {
        if self.phase != Phase::On {
            return Err(Error::State);
        }
        let result = (|| {
            if self.read(0)? != MAGIC || self.read(4)? != 1 {
                return Err(Error::State);
            }
            for offset in [0xc, 0x24, 0x28, 0x14, 0x18, 0x2c, 0x30] {
                if self.read(offset)? != UP {
                    return Err(Error::State);
                }
            }
            let layout = self.layout.ok_or(Error::State)?;
            if self.read(0x34)? != layout.tx_bytes
                || self.read(0x38)? != layout.tx_offset
                || self.read(layout.tx_offset)? != 0
            {
                return Err(Error::State);
            }
            Ok(())
        })();
        if result.is_err() {
            self.phase = Phase::Uncertain;
        }
        result
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn layout(&self) -> Option<Layout> {
        self.layout
    }
    fn next(&mut self, p: Phase, now: u64, wait: u64) -> Result<Progress> {
        self.phase = p;
        self.deadline = now.checked_add(wait).ok_or(Error::Overflow)?;
        self.polls = 0;
        Ok(Progress::Advanced(p))
    }
    fn waiting(&mut self, now: u64) -> Result<Progress> {
        self.polls += 1;
        if now >= self.deadline || self.polls >= 1_000_000 {
            return Err(Error::Deadline);
        }
        Ok(Progress::Waiting)
    }
    fn read(&mut self, offset: u32) -> Result<u32> {
        self.io.read32(offset)
    }
    fn write(&mut self, offset: u32, value: u32) -> Result<()> {
        self.touched = true;
        self.io.write32(offset, value)
    }
    fn kick(&mut self) -> Result<()> {
        self.io.barrier();
        self.io.kick()
    }
    pub fn step(&mut self, now_us: u64) -> Result<Progress> {
        if self.phase == Phase::Uncertain {
            return Err(Error::Uncertain);
        }
        if now_us < self.last {
            self.phase = Phase::Uncertain;
            return Err(Error::Epoch);
        }
        self.last = now_us;
        let r = self.advance(now_us);
        if r.is_err() {
            self.phase = Phase::Uncertain
        }
        r
    }
    fn advance(&mut self, now: u64) -> Result<Progress> {
        match self.phase {
            Phase::Fresh => {
                let mut words = [0; 16];
                for (i, w) in words.iter_mut().enumerate() {
                    *w = self.read(i as u32 * 4)?
                }
                let layout = Layout::parse(&words)?;
                // Never erase inherited pending traffic to manufacture readiness.
                if self.read(layout.tx_offset)? != 0 || self.read(layout.rx_offset)? != 0 {
                    return Err(Error::State);
                }
                self.layout = Some(layout);
                self.write(0x10, words[3])?;
                // Exact R11 init_mcore_state, including initial remote ACK fields.
                for (offset, value) in [
                    (0x24, UP),
                    (0x28, DOWN),
                    (0x2c, DOWN),
                    (0x30, DOWN),
                    (0x34, layout.tx_bytes),
                    (0x38, layout.tx_offset),
                ] {
                    self.write(offset, value)?
                }
                self.kick()?;
                self.next(Phase::Link, now, 5_000_000)
            }
            Phase::Link => {
                if self.read(0x0c)? != UP || self.read(0x24)? != UP {
                    return Err(Error::State);
                }
                if self.read(0x28)? != UP {
                    return self.waiting(now);
                }
                self.write(0x2c, UP)?;
                self.kick()?;
                self.next(Phase::Channel, now, 5_000_000)
            }
            Phase::Channel => {
                if self.read(0xc)? != UP || self.read(0x28)? != UP {
                    return Err(Error::State);
                }
                let remote = self.read(0x14)?;
                if remote != UP {
                    return self.waiting(now);
                }
                if !self.remote_channel_acked {
                    self.write(0x18, UP)?;
                    self.kick()?;
                    self.remote_channel_acked = true;
                }
                if self.read(0x30)? != UP {
                    return self.waiting(now);
                }
                self.next(Phase::Ready, now, 0)
            }
            Phase::Ready => {
                for offset in [0xc, 0x24, 0x28, 0x14, 0x18, 0x2c, 0x30] {
                    if self.read(offset)? != UP {
                        return Err(Error::State);
                    }
                }
                let layout = self.layout.ok_or(Error::State)?;
                if self.read(layout.tx_offset)? != 0 {
                    return Err(Error::State);
                }
                let mut packet = [0u8; PACKET_BYTES];
                packet[..MODEM_ON.len()].copy_from_slice(MODEM_ON);
                for (i, chunk) in packet.chunks_exact(4).enumerate() {
                    self.write(layout.tx_offset + 4 + i as u32 * 4, u32::from_le_bytes(chunk.try_into().unwrap()))?
                }
                self.io.barrier();
                self.write(layout.tx_offset, PACKET_BYTES as u32)?;
                // Source mainline readback + R11 send_irq barrier before IPC.
                if self.read(layout.tx_offset)? != PACKET_BYTES as u32 {
                    return Err(Error::Uncertain);
                }
                self.kick()?;
                self.next(Phase::AwaitingAck, now, 1_000_000)
            }
            Phase::AwaitingAck => {
                for offset in [0xc, 0x28, 0x14, 0x30] {
                    if self.read(offset)? != UP {
                        return Err(Error::State);
                    }
                }
                let layout = self.layout.ok_or(Error::State)?;
                if self.read(layout.tx_offset)? != 0 {
                    return self.waiting(now);
                }
                self.next(Phase::On, now, 0)?;
                Ok(Progress::Complete)
            }
            Phase::On => Ok(Progress::Complete),
            Phase::Uncertain => Err(Error::Uncertain),
        }
    }
}
impl<R: Registers> Drop for Mailbox<R> {
    fn drop(&mut self) {
        if !self.touched {
            unsafe { ManuallyDrop::drop(&mut self.io) }
        }
    }
}
