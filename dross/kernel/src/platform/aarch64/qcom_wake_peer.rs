// SPDX-License-Identifier: GPL-2.0-only
//! Finite A6003 built-in route. Dedicated bootstrap channel, fresh zero page,
//! one read-only CPU mapping (never the DSP DMA page), one period outstanding.
//! Only fixed control records go through IPC. Stale, slow or closed peer fails
//! the entire capture; only normal verified teardown sends the OFF record.
use super::*;
use crate::{
    ipc::{ChannelEnd, Message},
    object::{Entry, Object},
};
use dross_abi::rights;
pub(super) const PERIODS: u32 = if cfg!(feature = "enchilada-wake-browser") {
    165
} else {
    60
};
pub(super) struct Peer {
    ch: Arc<ChannelEnd>,
    page: Arc<Memory>,
    seq: u32,
}
impl Peer {
    fn send(&self, tag: &[u8; 4], seq: u32, handles: Vec<Entry>) -> Result<(), Error> {
        let mut m = Vec::from(*tag);
        m.extend_from_slice(&seq.to_le_bytes());
        self.ch.write(Message::new(m, handles)).map_err(|(e, _)| e)
    }
    fn expect(&self, tag: &[u8; 4], seq: u32, limit_ms: u64) -> Result<(), Error> {
        let until = crate::time::now_ns().saturating_add(limit_ms * 1_000_000);
        let m = self
            .ch
            .read(8, 0, crate::sched::deadline_from_ns(until))
            .map_err(|_| Error::TimedOut)?;
        if m.bytes.len() != 8
            || &m.bytes[..4] != tag
            || m.bytes[4..] != seq.to_le_bytes()
            || crate::time::now_ns() >= until
        {
            return Err(Error::AccessDenied);
        }
        Ok(())
    }
    pub(super) fn new(ch: Arc<ChannelEnd>) -> Result<Self, Error> {
        let p = Self {
            ch,
            page: Arc::new(Memory::anonymous(4096, false, false)?),
            seq: 0,
        };
        p.erase()?;
        p.send(
            b"W48K",
            PERIODS,
            alloc::vec![Entry::with_rights(
                Object::Memory(p.page.clone()),
                rights::READ | rights::MAP
            )],
        )?;
        p.expect(b"RDY!", PERIODS, 500)?;
        Ok(p)
    }
    fn erase(&self) -> Result<(), Error> {
        self.page.write(0, &[0; 4096])?;
        core::sync::atomic::fence(Ordering::SeqCst);
        Ok(())
    }
    pub(super) fn period(&mut self, pcm: &[u8; 1920]) -> Result<(), Error> {
        if self.seq >= PERIODS {
            return Err(Error::OutOfRange);
        }
        let n = self.seq + 1;
        self.page.write(0, pcm)?;
        core::sync::atomic::fence(Ordering::Release);
        let r = self
            .send(b"DATA", n, Vec::new())
            .and_then(|()| self.expect(b"USED", n, 50));
        self.erase()?;
        r?;
        self.seq = n;
        Ok(())
    }
    pub(super) fn verified_off(&self) -> Result<(), Error> {
        if self.seq != PERIODS {
            return Err(Error::Busy);
        }
        self.erase()?;
        self.send(b"OFF!", self.seq, Vec::new())
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.erase();
    }
}
