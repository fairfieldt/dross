// SPDX-License-Identifier: GPL-2.0-only
//! Shared Enchilada ASM/ADM capture, one ordered APR conversation and one private
//! non-cacheable page. No arbitrary port, IOVA, stream format or output handle.
//! Recorded layouts: R11 apr_audio-v2.h; Linux v6.12 q6asm.c/q6adm.c. Session
//! 2, stream 1. `Endpoint` is the exclusive, demultiplexed ADSP conversation.
use crate::{
    Error, Result,
    apr::{BASIC_RESULT, Header, Transport},
    capture_stream::{self as asm, PORT, Period, Source},
};
use core::ops::Range;
const MAP: u32 = 0x10d92;
const MAP_REPLY: u32 = 0x10d93;
const UNMAP: u32 = 0x10d94;
const RUN: u32 = 0x10daa;
const CLOSE: u32 = 0x10bcd;
const COPP: u32 = 0x10326;
const COPP_REPLY: u32 = 0x10329;
const COPP_CLOSE: u32 = 0x10327;
const ROUTE: u32 = 0x10325;
pub const PAGE_BYTES: usize = 4096;
// Disjoint from the speaker; both nevertheless require exclusive SID 0x1821 ownership.
pub const IOVA: u32 = 0x1100_0000;
#[derive(Clone, Copy)]
pub enum Input {
    Bottom,
    Headset8k,
    Headset16k,
}
impl Input {
    fn port(self) -> u16 {
        match self {
            Self::Bottom => 0x4001,
            _ => 0x400f,
        }
    }
    fn source(self) -> Source {
        match self {
            Self::Bottom => Source::BuiltIn,
            _ => Source::HandsFree,
        }
    }
    fn backend(self) -> u32 {
        match self {
            Self::Headset8k => 8000,
            _ => self.source().rate(),
        }
    }
}
/// Trusted platform. Reject every operation if the independent lease/indicator or
/// DSP generation is lost. Keep mapping, endpoint, indicator and cutoff latched
/// on uncertainty. `fault` must cut off the physical input immediately and revoke
/// DMA before erasing or freeing its page. `consume` reads ONLY the completed
/// range, inside the trusted consumer, with an acquire barrier; no sample leaves
/// on a shell, debug or other generic endpoint. `wipe` erases the *entire* page
/// and orders the stores for the device. It is called only with no READ in flight.
pub trait Endpoint: Transport {
    fn live(&self) -> Result<()>;
    fn token(&mut self) -> Result<u32>;
    fn consume(&mut self, src: Source, range: Range<usize>) -> Result<()>;
    fn wipe(&mut self) -> Result<()>;
    fn fault(&mut self);
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Fresh,
    Busy,
    Ready,
    Closed,
    Fault,
}
pub struct Session<'a, T: Endpoint> {
    io: &'a mut T,
    input: Input,
    phase: Phase,
    map: u32,
    copp: u16,
    seq: u32,
    until: u64,
    last: u64,
}
impl<'a, T: Endpoint> Session<'a, T> {
    /// Caller owns the indicated source, already prepared fixed AFE backend and
    /// mapped one-page SMMU window for the whole session. No backend substitution.
    pub fn new(io: &'a mut T, input: Input, until: u64) -> Result<Self> {
        Self::bounded(io,input,until,2_000_000)
    }
    /// Attended complete-command path only; no renewal or caller-selectable format/limit.
    /// The meter and headset commissioning limits remain unchanged. Whole-command fixture
    /// timing is in results/wake-word-2235/window-duration-controls.log.
    pub fn bottom_command(io: &'a mut T, until:u64)->Result<Self> {
        Self::bounded(io,Input::Bottom,until,3_650_000)
    }
    fn bounded(io:&'a mut T,input:Input,until:u64,cap:u64)->Result<Self>{
        let last = io.now_us();
        if until <= last || until - last > cap {
            return Err(Error::Invalid);
        }
        io.live()?;
        Ok(Self { io, input, phase: Phase::Fresh, map: 0, copp: 0, seq: 0, until, last })
    }
    fn time(&mut self, end: u64) -> Result<()> {
        let now = self.io.now_us();
        if now < self.last || now >= end {
            return Err(Error::Timeout);
        }
        self.last = now;
        self.io.live()
    }
    fn poison(&mut self) {
        self.phase = Phase::Fault;
        self.io.fault()
    }
    fn command<const S: u8>(&mut self, op: u32, ports: (u16, u16), body: &[u8], rsp: u32) -> Result<u32> {
        let n = 20 + body.len();
        let mut tx = [0u8; 64];
        let tx = tx.get_mut(..n).ok_or(Error::Invalid)?;
        let token = self.io.token()?;
        Header::encode_service_command::<S>(op, token, n, tx)?;
        put16(tx, 6, ports.0);
        put16(tx, 10, ports.1);
        tx[20..].copy_from_slice(body);
        let deadline = self.until.min(self.io.now_us().saturating_add(100_000));
        self.time(deadline)?;
        self.io.send(tx, deadline)?;
        let mut buf = [0u8; crate::apr::MAX_PACKET];
        for _ in 0..100_000 {
            self.time(deadline)?;
            let Some(n) = self.io.receive(&mut buf, deadline)? else { continue };
            self.time(deadline)?;
            let p = buf.get(..n).ok_or(Error::Malformed)?;
            let h = Header::parse(p)?;
            if h.source_service != S
                || h.destination_service != S
                || h.source_domain != 4
                || h.destination_domain != 5
                || h.source_port != ports.1
                || h.destination_port != ports.0
                || h.token != token
                || h.message_type != 1
            {
                return Err(Error::Malformed);
            }
            let b = h.payload(p);
            match (h.opcode, b.len()) {
                (0x100be, 4) if w(b, 0) == op => continue,
                (BASIC_RESULT, 8) if w(b, 0) == op => {
                    if w(b, 4) != 0 {
                        return Err(Error::Dsp(w(b, 4)));
                    }
                    if rsp != BASIC_RESULT {
                        continue;
                    }
                    return Ok(0);
                }
                (MAP_REPLY, 4) if rsp == MAP_REPLY && w(b, 0) != 0 => return Ok(w(b, 0)),
                (COPP_REPLY, 8) if rsp == COPP_REPLY => {
                    if w(b, 0) != 0 {
                        return Err(Error::Dsp(w(b, 0)));
                    }
                    let id = w(b, 4);
                    if id >= 0xff {
                        return Err(Error::Malformed);
                    }
                    return Ok(id);
                }
                _ => return Err(Error::Malformed),
            }
        }
        Err(Error::Timeout)
    }
    fn map_page(&mut self)->Result<u32>{
            let mut map = [0; 20];
            put16(&mut map, 0, 3);
            put16(&mut map, 2, 1);
            put32(&mut map, 8, IOVA);
            put32(&mut map, 12, crate::tone::ADDRESS_UPPER);
            put32(&mut map, 16, PAGE_BYTES as u32);
            self.command::<7>(MAP, (0, 0), &map, MAP_REPLY)
    }
    /// Commission the real writer aperture without opening any stream, COPP,
    /// port or READ. Never re-use the session after a partial MAP/UNMAP.
    pub fn qualify_page(&mut self)->Result<()>{
        if self.phase!=Phase::Fresh{return Err(Error::Busy)}self.phase=Phase::Busy;
        let r=(||{self.io.wipe()?;self.map=self.map_page()?;self.command::<7>(UNMAP,(0,0),&self.map.to_le_bytes(),BASIC_RESULT)?;self.io.wipe()})();
        if r.is_err(){self.poison()}else{self.phase=Phase::Closed}r
    }
    pub fn open(&mut self) -> Result<()> {
        if self.phase != Phase::Fresh {
            return Err(Error::Busy);
        }
        self.phase = Phase::Busy;
        let res = (|| {
            self.io.wipe()?;
            self.map = self.map_page()?;
            self.command::<7>(asm::OPEN_READ, (PORT, PORT), &asm::open(), BASIC_RESULT)?;
            let port = self.input.port();
            let mut copp = [0; 28];
            put16(&mut copp, 2, 2);
            put16(&mut copp, 4, port);
            put32(&mut copp, 8, 0x10312);
            put16(&mut copp, 12, 1);
            put16(&mut copp, 14, 16);
            put32(&mut copp, 16, self.input.backend());
            copp[20] = 3;
            self.copp = self.command::<8>(COPP, (port, port), &copp, COPP_REPLY)? as u16;
            let mut route = [0; 16];
            put32(&mut route, 0, 1);
            put32(&mut route, 4, 1);
            put16(&mut route, 8, PORT >> 8);
            put16(&mut route, 10, 1);
            put16(&mut route, 12, self.copp);
            self.command::<8>(ROUTE, (0, 0), &route, BASIC_RESULT)?;
            self.command::<7>(asm::SET_ENCODER, (PORT, PORT), &self.input.source().encoder(), BASIC_RESULT)?;
            self.command::<7>(RUN, (PORT, PORT), &[0; 12], BASIC_RESULT)?;
            Ok(())
        })();
        if res.is_err() {
            self.poison()
        } else {
            self.phase = Phase::Ready
        }
        res
    }
    /// Post one 20 ms READ. Exactly its own tagged completion can transfer page
    /// ownership back. Nothing is consumed on timeout, bad completion or expiry.
    pub fn period(&mut self) -> Result<()> {
        if self.phase != Phase::Ready {
            return Err(Error::Busy);
        }
        self.phase = Phase::Busy;
        let res = (|| {
            self.seq = self.seq.checked_add(1).ok_or(Error::Busy)?;
            let token = self.io.token()?;
            let src = self.input.source();
            let (cmd, pending) = Period::new(src, IOVA, self.map, self.seq)?.request(token)?;
            let end = self.until.min(self.io.now_us().saturating_add(100_000));
            self.time(end)?;
            self.io.send(&cmd, end)?;
            let mut buf = [0; crate::apr::MAX_PACKET];
            for _ in 0..100_000 {
                self.time(end)?;
                let Some(n) = self.io.receive(&mut buf, end)? else { continue };
                self.time(end)?;
                let range = pending.complete(buf.get(..n).ok_or(Error::Malformed)?)?;
                self.io.consume(src, range)?;
                self.io.wipe()?;
                return self.time(self.until);
            }
            Err(Error::Timeout)
        })();
        if res.is_err() {
            self.poison()
        } else {
            self.phase = Phase::Ready
        }
        res
    }
    /// Called while still guarded, after the source has been stopped. DSP close
    /// and unmap ACKs do not themselves release the indicator or SMMU custody.
    pub fn close(&mut self) -> Result<()> {
        if self.phase != Phase::Ready {
            return Err(Error::Busy);
        }
        self.phase = Phase::Busy;
        let res = (|| {
            self.command::<7>(CLOSE, (PORT, PORT), &[], BASIC_RESULT)?;
            self.command::<8>(COPP_CLOSE, (self.input.port(), self.copp), &[], BASIC_RESULT)?;
            self.command::<7>(UNMAP, (0, 0), &self.map.to_le_bytes(), BASIC_RESULT)?;
            self.io.wipe()
        })();
        if res.is_err() {
            self.poison()
        } else {
            self.phase = Phase::Closed
        }
        res
    }
}
impl<T: Endpoint> Drop for Session<'_, T> {
    fn drop(&mut self) {
        if matches!(self.phase, Phase::Ready | Phase::Busy) {
            self.poison()
        }
    }
}
fn w(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn put16(b: &mut [u8], i: usize, n: u16) {
    b[i..i + 2].copy_from_slice(&n.to_le_bytes())
}
fn put32(b: &mut [u8], i: usize, n: u32) {
    b[i..i + 4].copy_from_slice(&n.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    struct Peer {
        page: [u8; 4096],
        sent: Vec<Vec<u8>>,
        tick: u64,
        token: u32,
        fault: usize,
        fail_at: usize,
        late: bool,
        samples: usize,
        erased: usize,
    }
    impl Peer {
        fn new() -> Self {
            Self {
                page: [0xaa; 4096],
                sent: Vec::new(),
                tick: 1,
                token: 0,
                fault: 0,
                fail_at: 0,
                late: false,
                samples: 0,
                erased: 0,
            }
        }
    }
    impl Transport for Peer {
        fn now_us(&self) -> u64 {
            self.tick
        }
        fn send(&mut self, p: &[u8], _: u64) -> Result<()> {
            assert_eq!(self.fault, 0);
            self.sent.push(p.to_vec());
            Ok(())
        }
        fn receive(&mut self, b: &mut [u8], limit: u64) -> Result<Option<usize>> {
            let p = self.sent.last().unwrap();
            let op = w(p, 16);
            let (rsp, size) = match op {
                MAP => (MAP_REPLY, 24),
                COPP => (COPP_REPLY, 28),
                asm::READ => (asm::READ_DONE, 64),
                _ => (BASIC_RESULT, 28),
            };
            b[..size].fill(0);
            put16(b, 0, if op == asm::READ { 0x50 } else { 0x150 });
            put16(b, 2, size as u16);
            b[4..8].copy_from_slice(&p[8..12]);
            b[8..12].copy_from_slice(&p[4..8]);
            b[12..16].copy_from_slice(&p[12..16]);
            put32(b, 16, rsp);
            match rsp {
                BASIC_RESULT => put32(b, 20, op),
                MAP_REPLY => put32(b, 20, 0x77),
                COPP_REPLY => put16(b, 24, 0x12),
                asm::READ_DONE => {
                    // DSP writes a small nonzero region. A reused page must first have been erased in full.
                    assert!(self.page.iter().all(|n| *n == 0));
                    self.page[4..44].fill(1);
                    b[24..36].copy_from_slice(&p[20..32]);
                    put32(b, 36, 40);
                    put32(b, 40, 4);
                    put32(b, 56, 1);
                    b[60..64].copy_from_slice(&p[36..40]);
                }
                _ => unreachable!(),
            }
            if self.sent.len() == self.fail_at {
                if self.late { self.tick = limit } else { b[12] ^= 0x80 }
            }
            Ok(Some(size))
        }
    }
    impl Endpoint for Peer {
        fn live(&self) -> Result<()> {
            if self.fault > 0 { Err(Error::Poisoned) } else { Ok(()) }
        }
        fn token(&mut self) -> Result<u32> {
            self.token += 1;
            Ok(self.token)
        }
        fn consume(&mut self, _: Source, r: Range<usize>) -> Result<()> {
            assert_eq!(r, 4..44);
            assert!(self.page[r.clone()].iter().all(|n| *n == 1));
            self.samples += r.len() / 2;
            Ok(())
        }
        fn wipe(&mut self) -> Result<()> {
            self.page.fill(0);
            self.erased += 1;
            Ok(())
        }
        fn fault(&mut self) {
            self.fault += 1;
            self.page.fill(0)
        }
    }
    fn exercise(p: &mut Peer, i: Input) -> Result<()> {
        let mut s = Session::new(p, i, 100_000)?;
        s.open()?;
        s.period()?;
        s.period()?;
        s.close()
    }
    #[test]
    fn tx_backend_rate_is_distinct_from_the_asm_rate() {
        for (i, port, backend, rate) in [
            (Input::Bottom, 0x4001, 48000, 48000),
            (Input::Headset8k, 0x400f, 8000, 16000),
            (Input::Headset16k, 0x400f, 16000, 16000),
        ] {
            let mut p = Peer::new();
            exercise(&mut p, i).unwrap();
            assert_eq!((p.samples, p.erased, p.fault), (40, 4, 0));
            assert!(p.page.iter().all(|n| *n == 0));
            let tx = &p.sent;
            assert_eq!(
                tx.iter().map(|b| w(b, 16)).collect::<Vec<_>>(),
                [
                    MAP,
                    asm::OPEN_READ,
                    COPP,
                    ROUTE,
                    asm::SET_ENCODER,
                    RUN,
                    asm::READ,
                    asm::READ,
                    CLOSE,
                    COPP_CLOSE,
                    UNMAP
                ]
            );
            assert_eq!(w(&tx[0], 36), 4096);
            assert_eq!(w(&tx[0], 28), IOVA);
            assert_eq!(w(&tx[2], 20), 2 << 16);
            assert_eq!(w(&tx[2], 24), port);
            assert_eq!(w(&tx[2], 36), backend);
            assert_eq!(w(&tx[2], 40), 3);
            assert_eq!(w(&tx[3], 20), 1);
            assert_eq!(w(&tx[3], 28), 0x10002);
            assert_eq!(w(&tx[3], 32), 0x12);
            assert_eq!(w(&tx[4], 40), rate);
            assert_eq!(w(&tx[6], 32), rate / 50 * 2);
            assert_eq!(w(&tx[6], 36), 1);
            assert_eq!(w(&tx[7], 36), 2);
        }
    }
    #[test]
    fn every_late_or_stale_response_requires_cutoff() {
        for late in [false, true] {
            for n in 1..=11 {
                let mut p = Peer::new();
                p.fail_at = n;
                p.late = late;
                assert!(exercise(&mut p, Input::Bottom).is_err());
                assert_eq!(p.fault, 1);
                assert_eq!(p.sent.len(), n);
                assert_eq!(
                    p.samples,
                    if n <= 7 {
                        0
                    } else if n == 8 {
                        20
                    } else {
                        40
                    }
                );
                assert!(p.page.iter().all(|v| *v == 0));
            }
        }
    }
    #[test]
    fn abandoned_session_retains_no_permission() {
        let mut p = Peer::new();
        {
            let mut s = Session::new(&mut p, Input::Bottom, 10000).unwrap();
            assert_eq!(s.period(), Err(Error::Busy));
            s.open().unwrap();
            assert_eq!(s.open(), Err(Error::Busy));
        }
        assert_eq!(p.fault, 1);
        assert!(Session::new(&mut p, Input::Bottom, 10000).is_err());
    }
}
