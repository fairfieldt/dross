// SPDX-License-Identifier: GPL-2.0-only
//! The bounded register-mode transport to the NGD: the message header word, the payload at byte 3,
//! the little-endian words written to `NGD_TX_MSG`, and the acknowledgement read back from
//! `NGD_RX_MSG` after `NGD_INT_RX_MSG_RCVD` — no message queue, no completion, no wait trait.
//!
//! All of it is the stock register-mode path of the pinned sources:
//!
//! - the header word is `SLIM_MSG_ASM_FIRST_WORD(l, mt, mc, dt, ad) =
//!   l | (mt << 5) | (mc << 8) | (dt << 15) | (ad << 16)` (`reference/slim-msm.h:66-67`), built with
//!   `dt = 0` for logical addressing and `l` one less than the message's length — the NGD decrements
//!   `rl` before packing it (`slim-msm-ngd.c:601-643`);
//! - the payload begins at **byte 3** of that word (`puc = ((u8 *)pbuf) + 3`), with a value change's
//!   two-byte element-control word before it (`:644-664`);
//! - the message is written as `(len + 3) >> 2` little-endian words to the transmit register
//!   (`slim-msm.c:747-758`);
//! - the NGD's registers are at `NGD_BASE(controller, version)` (`slim-msm-ngd.c:42-60`): version 2
//!   puts an odd controller at `0x1000` and an even one at `0x2000`, version 1 at `0x800`/`0xA00`.
//!   The Bluetooth route is on the *second* controller, so its base is not the first's;
//! - an acknowledgement is a source-referred-user message (`SLIM_MSG_MT_SRC_REFERRED_USER` 0x6) with
//!   `SLIM_USR_MC_GENERIC_ACK` 0x25, the tid in byte 3 and the status in byte 4
//!   (`slim-msm-ngd.c:1302-1327`).

use alloc::vec::Vec;

use crate::{
    Error, Result,
    slimbus::{self, Ack, Message, ACK_SUCCESS},
};

/// The NGD's registers, relative to its base (`slim-msm-ngd.c:44-55`).
pub mod reg {
    pub const CFG: u32 = 0x0;
    pub const STATUS: u32 = 0x4;
    pub const INT_EN: u32 = 0x10;
    pub const INT_STAT: u32 = 0x14;
    pub const INT_CLR: u32 = 0x18;
    pub const TX_MSG: u32 = 0x30;
    pub const RX_MSG: u32 = 0x70;
}

/// `NGD_INT_RX_MSG_RCVD` (`slim-msm-ngd.c:58`): a message arrived.
pub const INT_RX_MSG_RCVD: u32 = 1 << 30;
/// `NGD_INT_TX_MSG_SENT` (`slim-msm-ngd.c:59`): the message left.
pub const INT_TX_MSG_SENT: u32 = 1 << 31;
/// `NGD_INT_TX_NACKED_2` (`slim-msm-ngd.c:56`): the message was refused.
pub const INT_TX_NACKED_2: u32 = 1 << 25;
/// `NGD_INT_MSG_BUF_CONTE` (`slim-msm-ngd.c:57`): the message buffer continued unexpectedly.
pub const INT_MSG_BUF_CONTE: u32 = 1 << 26;
/// `NGD_INT_MSG_TX_INVAL` (`:58`): an invalid transmit message.
pub const INT_MSG_TX_INVAL: u32 = 1 << 27;
/// `NGD_INT_DEV_ERR` (`:60`): the device reported an error.
pub const INT_DEV_ERR: u32 = 1 << 29;
/// The four error bits a status may carry; any of them is a failure, not a step to work around.
pub const INT_ERRORS: u32 = INT_TX_NACKED_2 | INT_MSG_BUF_CONTE | INT_MSG_TX_INVAL | INT_DEV_ERR;

/// `NGD_BASE(controller, version)` (`slim-msm-ngd.c:42-44`).
pub const fn base(controller: u8, version: u8) -> u32 {
    if version != 0 {
        if controller % 2 != 0 { 0x1000 } else { 0x2000 }
    } else if controller % 2 != 0 {
        0x800
    } else {
        0xA00
    }
}

/// `SLIM_MSG_ASM_FIRST_WORD(l, mt, mc, dt, ad)` (`reference/slim-msm.h:66-67`), for logical
/// addressing (`dt = 0`).
pub const fn header(length: u8, mt: u8, mc: u8, la: u8) -> u32 {
    (length as u32) | ((mt as u32) << 5) | ((mc as u32) << 8) | ((la as u32) << 16)
}

/// One message as the words the NGD's transmit register takes: the header word with its payload
/// from byte 3, zero-padded to a whole number of little-endian words.
pub fn words(message: &Message) -> Vec<u32> {
    let mut bytes = Vec::with_capacity(3 + message.payload.len());
    // `l` is the message's length less one: the NGD decrements `rl` before packing the header. A
    // value change's element-control word is part of the payload, before its value
    // (`slimbus::write_register`).
    // `txn->rl` is `payload + 4`, and the NGD decrements it once before packing the header, so the
    // length byte is the message's whole byte count: header 3 plus payload. A 7-byte connect packs
    // `0x47`; a 6-byte register write packs `6`.
    let total = 3 + message.payload.len();
    let first = header(total as u8, message.mt, message.mc, message.la);
    bytes.extend_from_slice(&first.to_le_bytes()[..3]);
    bytes.extend_from_slice(&message.payload);
    while bytes.len() % 4 != 0 {
        bytes.push(0);
    }
    bytes.chunks_exact(4).map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]])).collect()
}

/// The NGD's register window, as the power/NGD owner provides it: 32-bit reads and writes at
/// offsets relative to [`base`].
pub trait Bank {
    fn read32(&mut self, offset: u32) -> u32;
    fn write32(&mut self, offset: u32, value: u32);
}

impl<B: Bank + ?Sized> Bank for &mut B {
    fn read32(&mut self, offset: u32) -> u32 {
        (**self).read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) {
        (**self).write32(offset, value)
    }
}

/// How many times the transport looks at the interrupt register before it gives up. The stock
/// register path waits for the message to be sent and the answer to arrive; a count is the bound
/// here, so a bus that never answers ends in a timeout rather than a hang.
pub const POLLS: u32 = 1_000;

/// The NGD of one SLIMbus controller, and the transport to it.
pub struct Ngd<B: Bank> {
    bank: B,
    controller: u8,
    version: u8,
    tid: u8,
    /// The transaction id of the message in flight, if one is.
    in_flight: Option<u8>,
}

impl<B: Bank> Ngd<B> {
    pub fn new(bank: B, controller: u8, version: u8) -> Self {
        Self { bank, controller, version, tid: 0, in_flight: None }
    }

    /// The controller's register base, from the stock macros. The Bluetooth route is the second
    /// controller, whose base differs from the first's.
    pub fn base(&self) -> u32 {
        base(self.controller, self.version)
    }

    /// The register window underneath, for a caller that reports what it wrote (and the tests).
    pub fn bank(&mut self) -> &mut B {
        &mut self.bank
    }

    /// The next transaction id: 1 to 255, never 0, and never the id of a message still in flight.
    pub fn next_tid(&mut self) -> u8 {
        loop {
            self.tid = if self.tid == u8::MAX { 1 } else { self.tid + 1 };
            if self.in_flight != Some(self.tid) {
                return self.tid;
            }
        }
    }

    /// Nothing may be pending before a message is written: a status left over from someone else's
    /// message is cleared and refused, never taken for this one's.
    fn quiet(&mut self, base: u32) -> Result<()> {
        let status = self.bank.read32(base + reg::INT_STAT);
        let pending = status & (INT_TX_MSG_SENT | INT_RX_MSG_RCVD | INT_ERRORS);
        if pending != 0 {
            self.bank.write32(base + reg::INT_CLR, pending);
            return Err(Error::Busy);
        }
        if self.in_flight.is_some() {
            return Err(Error::Busy);
        }
        Ok(())
    }

    /// Writes the message's words, in order, to the controller's transmit register.
    fn write(&mut self, base: u32, message: &Message) {
        for (i, word) in words(message).iter().enumerate() {
            self.bank.write32(base + reg::TX_MSG + (i as u32) * 4, *word);
        }
    }

    /// Waits for one interrupt bit, failing on any of the four error bits. The bit is left set for
    /// the caller to act on, and cleared by it once it has done so.
    fn wait(&mut self, base: u32, bit: u32) -> Result<()> {
        for _ in 0..POLLS {
            let status = self.bank.read32(base + reg::INT_STAT);
            if status & INT_ERRORS != 0 {
                self.bank.write32(base + reg::INT_CLR, status & INT_ERRORS);
                return Err(Error::Dsp(status));
            }
            if status & bit != 0 {
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    /// The answer's first two words, read *before* the receive interrupt is cleared.
    fn read_words(&mut self, base: u32) -> [u8; 8] {
        let mut frame = [0u8; 8];
        for (i, word) in frame.chunks_exact_mut(4).enumerate() {
            word.copy_from_slice(&self.bank.read32(base + reg::RX_MSG + (i as u32) * 4).to_le_bytes());
        }
        frame
    }

    /// A value change: one register, one byte, through the interface device. It completes when the
    /// message has been **sent** — a core `CHANGE_VALUE` gets no answer, so the receive register is
    /// never read and no acknowledgement is consumed for it.
    pub fn write_value(&mut self, message: &Message) -> Result<()> {
        let base = self.base();
        self.quiet(base)?;
        self.in_flight = Some(message.tid);
        self.write(base, message);
        let sent = self.wait(base, INT_TX_MSG_SENT);
        // Cleared once, after the wait, whether it arrived or not.
        self.bank.write32(base + reg::INT_CLR, INT_TX_MSG_SENT);
        self.in_flight = None;
        sent
    }

    /// Sends one manager message: written, sent, and answered — in that order, with the answer read
    /// before its interrupt is cleared, and its transaction id checked.
    pub fn send(&mut self, message: &Message) -> Result<Ack> {
        let base = self.base();
        self.quiet(base)?;
        self.in_flight = Some(message.tid);
        self.write(base, message);
        let result = self.exchange(base, message);
        self.in_flight = None;
        result
    }

    fn exchange(&mut self, base: u32, message: &Message) -> Result<Ack> {
        self.wait(base, INT_TX_MSG_SENT)?;
        self.bank.write32(base + reg::INT_CLR, INT_TX_MSG_SENT);
        self.wait(base, INT_RX_MSG_RCVD)?;
        let frame = self.read_words(base);
        // Read, and only then cleared: a stale answer cannot be taken for the next message's.
        self.bank.write32(base + reg::INT_CLR, INT_RX_MSG_RCVD);
        let ack = Ack::parse(&frame).ok_or(Error::Malformed)?;
        if ack.tid != message.tid {
            // Another transaction's answer is not this one's.
            return Err(Error::Timeout);
        }
        if ack.status & ACK_SUCCESS == 0 {
            return Err(Error::Dsp(ack.status as u32));
        }
        Ok(ack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slimbus;
    use alloc::vec::Vec;
    use std::collections::HashSet;

    /// The route's NGD: the second controller, version 2.
    const BASE: u32 = 0x1000;

    /// An MMIO bank with the NGD's registers and a log of every access.
    ///
    /// `pre` is a status that was already there before the message (someone else's, or a leftover);
    /// `own` is the status the message itself raises, handed out once after that.
    #[derive(Default)]
    struct FakeBank {
        /// The interrupt status at the start: a leftover, or nothing.
        status: u32,
        /// What the message itself raises, added after the first look.
        own: u32,
        started: bool,
        answer: Option<[u8; 8]>,
        log: Vec<(bool, u32, u32)>,
    }
    impl FakeBank {
        fn answering(tid: u8) -> Self {
            FakeBank {
                // Quiet at the start; the message raises its own interrupts.
                status: 0,
                own: INT_TX_MSG_SENT | INT_RX_MSG_RCVD,
                answer: Some([0xc5, 0x25, 0xff, tid, 0x20, 0, 0, 0]),
                ..FakeBank::default()
            }
        }
        fn writes(&self) -> Vec<(u32, u32)> {
            self.log.iter().filter(|(write, _, _)| *write).map(|(_, o, v)| (*o, *v)).collect()
        }
        fn reads(&self) -> Vec<u32> {
            self.log.iter().filter(|(write, _, _)| !*write).map(|(_, o, _)| *o).collect()
        }
    }
    impl Bank for FakeBank {
        fn read32(&mut self, offset: u32) -> u32 {
            self.log.push((false, offset, 0));
            if offset == BASE + reg::INT_STAT {
                let now = self.status;
                if !self.started {
                    self.started = true;
                    self.status |= self.own;
                }
                return now;
            }
            if offset == BASE + reg::RX_MSG {
                return self.answer.map(|f| u32::from_le_bytes([f[0], f[1], f[2], f[3]])).unwrap_or(0);
            }
            if offset == BASE + reg::RX_MSG + 4 {
                return self.answer.map(|f| u32::from_le_bytes([f[4], f[5], f[6], f[7]])).unwrap_or(0);
            }
            0
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.log.push((true, offset, value));
            if offset == BASE + reg::INT_CLR {
                self.status &= !value;
            }
        }
    }

    fn connect(tid: u8) -> Message {
        slimbus::connect_source(tid, 0x0b, 0, 161)
    }

    #[test]
    fn a_message_is_sent_then_answered_and_each_interrupt_is_cleared_once() {
        let mut ngd = Ngd::new(FakeBank::answering(3), 1, 1);
        assert_eq!(ngd.send(&connect(3)).map(|a| (a.tid, a.status)), Ok((3, 0x20)), "the receiver's success bit");
        let writes = ngd.bank().writes();
        // Two words at the controller's transmit register, in order.
        assert_eq!(writes[0].0, BASE + reg::TX_MSG);
        assert_eq!(writes[1].0, BASE + reg::TX_MSG + 4);
        // The transmit interrupt, then the receive one, each cleared once — and the answer read
        // before the receive interrupt is cleared.
        let tx_clears = writes.iter().filter(|(o, v)| *o == BASE + reg::INT_CLR && *v == INT_TX_MSG_SENT).count();
        let rx_clears = writes.iter().filter(|(o, v)| *o == BASE + reg::INT_CLR && *v == INT_RX_MSG_RCVD).count();
        assert_eq!((tx_clears, rx_clears), (1, 1), "one clear each");
        let reads = ngd.bank().reads();
        let rx_read = reads.iter().position(|o| *o == BASE + reg::RX_MSG).expect("the answer was read");
        let rx_clear = writes.iter().position(|(o, v)| *o == BASE + reg::INT_CLR && *v == INT_RX_MSG_RCVD).unwrap();
        assert!(rx_read < reads.len() && rx_clear < writes.len(), "both happened");
        assert!(
            ngd.bank().log.iter().position(|(w, o, _)| !*w && *o == BASE + reg::RX_MSG).unwrap()
                < ngd.bank().log.iter().position(|(w, o, v)| *w && *o == BASE + reg::INT_CLR && *v == INT_RX_MSG_RCVD).unwrap(),
            "the answer is read before its interrupt is cleared"
        );
    }

    #[test]
    fn a_pending_status_is_refused_before_anything_is_written() {
        let mut bank = FakeBank { status: INT_RX_MSG_RCVD, ..FakeBank::default() };
        bank.answer = None;
        let mut ngd = Ngd::new(bank, 1, 1);
        assert_eq!(ngd.send(&connect(3)), Err(Error::Busy));
        assert!(ngd.bank().writes().iter().all(|(o, _)| *o != BASE + reg::TX_MSG), "nothing was written");
        assert!(ngd.bank().writes().iter().any(|(o, v)| *o == BASE + reg::INT_CLR && *v == INT_RX_MSG_RCVD), "it was cleared");
    }

    #[test]
    fn any_error_bit_fails_the_message_without_reading_an_answer() {
        for bit in [INT_TX_NACKED_2, INT_MSG_BUF_CONTE, INT_MSG_TX_INVAL, INT_DEV_ERR] {
            let mut ngd = Ngd::new(FakeBank { own: bit, ..FakeBank::default() }, 1, 1);
            assert!(matches!(ngd.send(&connect(3)), Err(Error::Dsp(_))), "{bit:#x}");
            assert!(!ngd.bank().reads().contains(&(BASE + reg::RX_MSG)), "no answer was read for {bit:#x}");
        }
    }

    #[test]
    fn the_message_must_be_sent_before_an_answer_counts() {
        // The answer is already there but the transmit interrupt never comes: it is not taken.
        let bank = FakeBank { own: INT_RX_MSG_RCVD, answer: Some([0xc5, 0x25, 0xff, 3, 0x20, 0, 0, 0]), ..FakeBank::default() };
        let mut ngd = Ngd::new(bank, 1, 1);
        assert_eq!(ngd.send(&connect(3)), Err(Error::Timeout));
        assert!(!ngd.bank().reads().contains(&(BASE + reg::RX_MSG)), "the answer was not read");
    }

    #[test]
    fn a_stale_or_repeated_answer_is_refused() {
        // An answer carrying another transaction's id.
        let mut ngd = Ngd::new(FakeBank::answering(9), 1, 1);
        assert_eq!(ngd.send(&connect(3)), Err(Error::Timeout));
        // A repeated answer: the next message finds the receive interrupt still raised.
        let mut ngd = Ngd::new(FakeBank::answering(3), 1, 1);
        assert!(ngd.send(&connect(3)).is_ok());
        {
            let bank = ngd.bank();
            bank.status = INT_RX_MSG_RCVD;
            bank.own = 0;
        }
        assert_eq!(ngd.send(&connect(4)), Err(Error::Busy));
    }

    #[test]
    fn a_value_write_completes_on_the_transmit_interrupt_and_reads_no_answer() {
        let message = slimbus::write_register(9, 0x0a, 0x850, 0x03);
        let bank = FakeBank { own: INT_TX_MSG_SENT, ..FakeBank::default() };
        let mut ngd = Ngd::new(bank, 1, 1);
        assert_eq!(ngd.write_value(&message), Ok(()));
        assert!(!ngd.bank().reads().contains(&(BASE + reg::RX_MSG)), "no answer was read");
        assert!(ngd.bank().writes().iter().any(|(o, v)| *o == BASE + reg::INT_CLR && *v == INT_TX_MSG_SENT));
        // And one whose transmit never completes times out.
        let mut ngd = Ngd::new(FakeBank::default(), 1, 1);
        assert_eq!(ngd.write_value(&message), Err(Error::Timeout));
    }

    #[test]
    fn transaction_ids_are_not_reused_and_never_zero() {
        let mut ngd = Ngd::new(FakeBank::default(), 1, 1);
        let mut seen = Vec::new();
        for _ in 0..300 {
            let tid = ngd.next_tid();
            assert_ne!(tid, 0, "0 is not a transaction id");
            seen.push(tid);
        }
        assert_eq!(seen[..255].iter().collect::<HashSet<_>>().len(), 255, "every id once");
        assert_eq!(seen[255], 1, "wrapped to 1, not to 0");
        // An id in flight is skipped.
        let mut ngd = Ngd::new(FakeBank::default(), 1, 1);
        ngd.tid = 255;
        ngd.in_flight = Some(1);
        assert_eq!(ngd.next_tid(), 2, "the in-flight id 1 is not reused");
    }
}
