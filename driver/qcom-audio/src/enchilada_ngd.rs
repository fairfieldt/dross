// SPDX-License-Identifier: GPL-2.0-only
//! Register (not BAM) message transport for WCD9340's fixed off check. See R11
//! 1f584f0/drivers/slimbus/{slim-msm-ngd.c:98-143,slim-msm.c:747-758}.
//! This does not set up NGD, enumerate a codec, or claim a power vote. Only use
//! while the ADSP power agreement, codec ownership and the gate are held.
use crate::{
    Error, Result,
    enchilada_off::NotClear,
    enchilada_slim::{self, Fault, Pgd},
};

const CFG: u32 = 0;
const STATUS: u32 = 4;
const IRQ: u32 = 0x14;
const CLEAR: u32 = 0x18;
const TX: u32 = 0x30;
const RX: u32 = 0x70;
const SENT: u32 = 1 << 31;
const RECEIVED: u32 = 1 << 30;
const ERRORS: u32 = (1 << 25) | (1 << 26) | (1 << 27) | (1 << 29);

/// All accesses relative to the exclusively held NGD1 block, not the controller base.
/// Accessors must reject a lost power/session lease *before* MMIO, use device memory,
/// and order MMIO before/after each access (including interrupt clears).
/// TIDs come from the manager for this enumeration and must not be recycled while
/// a reply from an older transaction could still arrive.
pub trait Bus {
    fn load(&mut self, offset: u32) -> Result<u32>;
    fn store(&mut self, offset: u32, value: u32) -> Result<()>;
    fn now_us(&self) -> u64;
    fn poll(&mut self);
    fn fresh_tid(&mut self) -> Result<u8>;
}
struct RegisterPort<'a, B> {
    io: &'a mut B,
    local: u8,
    end: u64,
    last: u64,
}
impl<B: Bus> RegisterPort<'_, B> {
    fn time(&mut self) -> Result<()> {
        let now = self.io.now_us();
        if now < self.last || now >= self.end {
            return Err(Error::Timeout);
        }
        self.last = now;
        Ok(())
    }
    fn exchange(&mut self, frame: [u8; 6], tid: Option<u8>) -> Result<u8> {
        self.time()?;
        // A powered-down NGD is *not* probed to discover whether it is up. The
        // caller has admitted it first. Refuse queue mode, lost LA or stale IRQs.
        if self.io.load(CFG)? & 7 != 1 || self.io.load(STATUS)? & 2 == 0 || self.io.load(IRQ)? != 0 {
            return Err(Error::Busy);
        }
        self.time()?;
        self.io.store(TX, u32::from_le_bytes(frame[..4].try_into().unwrap()))?;
        self.io.store(TX + 4, u32::from_le_bytes([frame[4], frame[5], 0, 0]))?;
        let mut sent = false;
        let mut value = None;
        for _ in 0..100_000 {
            self.time()?;
            let irq = self.io.load(IRQ)?;
            if irq & ERRORS != 0 || irq & !(SENT | RECEIVED) != 0 {
                return Err(Error::Readback);
            }
            if irq & RECEIVED != 0 {
                let id = tid.ok_or(Error::Malformed)?;
                if value.is_some() {
                    return Err(Error::Malformed);
                }
                let hdr = self.io.load(RX)?.to_le_bytes();
                // Exactly one payload byte, core REPLY_VALUE, logical address
                // of *our* NGD and the outstanding TID. No length from the peer
                // controls how many receive registers we read.
                if hdr != [5, 0x64, self.local, id] {
                    return Err(Error::Malformed);
                }
                value = Some(self.io.load(RX + 4)? as u8);
            }
            if irq & SENT != 0 {
                if sent {
                    return Err(Error::Malformed);
                }
                sent = true;
            }
            if irq != 0 {
                self.io.store(CLEAR, irq)?;
            }
            if sent && (tid.is_none() || value.is_some()) {
                self.time()?;
                return Ok(value.unwrap_or(0));
            }
            self.io.poll();
        }
        Err(Error::Timeout)
    }
}
impl<B: Bus> Pgd for RegisterPort<'_, B> {
    type Fault = Error;
    fn change_page(&mut self, frame: [u8; 6]) -> Result<()> {
        self.exchange(frame, None).map(|_| ())
    }
    fn request(&mut self, make: impl FnOnce(u8) -> [u8; 6]) -> Result<u8> {
        let tid = self.io.fresh_tid()?;
        if tid == 0 {
            return Err(Error::Invalid);
        }
        self.exchange(make(tid), Some(tid))
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum CheckError {
    Admission,
    Codec(NotClear<Fault<Error>>),
}
/// Only the fixed 20-register off check; no generic codec access. The owner
/// must retire this bus generation on any transfer fault, even a timeout after
/// a partial TX. An error never implies a clear codec or a reusable bus.
pub fn check<B: Bus>(io: &mut B, local: u8, codec: u8, deadline_us: u64) -> core::result::Result<(), CheckError> {
    let last = io.now_us();
    if local == 0xff || codec == 0xff || codec == local || deadline_us <= last || deadline_us - last > 100_000 {
        return Err(CheckError::Admission);
    }
    enchilada_slim::check(&mut RegisterPort { io, local, end: deadline_us, last }, codec).map_err(CheckError::Codec)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Regs {
        irq: u32,
        first: [u8; 4],
        pending: [u8; 4],
        pg: u8,
        val: u8,
        tid: u8,
        bad: u32,
        ntx: u32,
        clock: u64,
    }
    impl Bus for Regs {
        fn load(&mut self, o: u32) -> Result<u32> {
            Ok(match o {
                CFG => 1,
                STATUS => 2,
                IRQ => self.irq,
                RX => u32::from_le_bytes(self.pending),
                0x74 => u32::from(self.val),
                _ => panic!(),
            })
        }
        fn store(&mut self, o: u32, v: u32) -> Result<()> {
            match o {
                TX => self.first = v.to_le_bytes(),
                0x34 => {
                    self.ntx += 1;
                    self.irq = SENT;
                    if self.first[1] == 0x68 {
                        self.pg = v.to_le_bytes()[1];
                    } else {
                        self.pending = [5, 0x64, 0x21, self.tid];
                        self.val = if v == 0x8008 { self.pg } else { 0 };
                        self.irq |= RECEIVED;
                    }
                    match self.bad {
                        1 => self.irq |= 1 << 25,
                        2 => self.irq = 0,
                        3 => self.pending[3] ^= 1,
                        4 => self.pending[2] ^= 1,
                        5 => self.pending[0] = 31,
                        _ => (),
                    }
                }
                CLEAR => self.irq &= !v,
                _ => panic!(),
            };
            Ok(())
        }
        fn now_us(&self) -> u64 {
            self.clock
        }
        fn poll(&mut self) {
            self.clock += 1;
        }
        fn fresh_tid(&mut self) -> Result<u8> {
            self.tid = self.tid.checked_add(1).ok_or(Error::Busy)?;
            Ok(self.tid)
        }
    }
    #[test]
    fn walks_the_codec_over_registers() {
        let mut r = Regs::default();
        assert_eq!(check(&mut r, 0x21, 0x19, 100), Ok(()));
        assert_eq!((r.ntx, r.tid, r.pg, r.irq), (26, 23, 2, 0));
    }
    #[test]
    fn stale_irq_error_with_ack_timeout_and_bad_reply_abort() {
        for bad in 1..=5 {
            let mut r = Regs { bad, ..Regs::default() };
            assert!(check(&mut r, 0x21, 0x19, 10).is_err());
            assert!(r.ntx <= 2);
        }
        let mut r = Regs { irq: SENT, ..Regs::default() };
        assert!(check(&mut r, 0x21, 0x19, 100).is_err());
        assert_eq!(r.ntx, 0);
    }
}
