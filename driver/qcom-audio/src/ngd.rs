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
}

impl<B: Bank> Ngd<B> {
    pub fn new(bank: B, controller: u8, version: u8) -> Self {
        Self { bank, controller, version, tid: 0 }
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

    /// A value change: one register, one byte, through the interface device. It completes when the
    /// message has been **sent** — a core `CHANGE_VALUE` gets no answer of its own, so nothing is
    /// read from the receive register and no acknowledgement is consumed for it.
    pub fn write_value(&mut self, message: &Message) -> Result<()> {
        let base = self.base();
        let words = words(message);
        for (i, word) in words.iter().enumerate() {
            self.bank.write32(base + reg::TX_MSG + (i as u32) * 4, *word);
        }
        for _ in 0..POLLS {
            let status = self.bank.read32(base + reg::INT_STAT);
            if status & INT_TX_NACKED_2 != 0 {
                self.bank.write32(base + reg::INT_CLR, INT_TX_NACKED_2);
                return Err(Error::Dsp(status));
            }
            if status & INT_TX_MSG_SENT != 0 {
                self.bank.write32(base + reg::INT_CLR, INT_TX_MSG_SENT);
                return Ok(());
            }
        }
        Err(Error::Timeout)
    }

    pub fn next_tid(&mut self) -> u8 {
        self.tid = self.tid.wrapping_add(1);
        self.tid
    }

    /// Sends one message and waits for its acknowledgement, at most [`POLLS`] looks at the interrupt
    /// register. The words go to the transmit register; the answer is read from the receive register
    /// and must carry this message's transaction id and a success status.
    pub fn send(&mut self, message: &Message) -> Result<Ack> {
        let base = self.base();
        let words = words(message);
        for (i, word) in words.iter().enumerate() {
            self.bank.write32(base + reg::TX_MSG + (i as u32) * 4, *word);
        }
        // The message has to have left before an answer can be its own.
        for _ in 0..POLLS {
            let status = self.bank.read32(base + reg::INT_STAT);
            if status & INT_TX_NACKED_2 != 0 {
                self.bank.write32(base + reg::INT_CLR, INT_TX_NACKED_2);
                return Err(Error::Dsp(status));
            }
            if status & INT_RX_MSG_RCVD != 0 {
                self.bank.write32(base + reg::INT_CLR, INT_RX_MSG_RCVD);
                return self.read_ack(base, message);
            }
        }
        Err(Error::Timeout)
    }

    fn read_ack(&mut self, base: u32, message: &Message) -> Result<Ack> {
        // The answer's first bytes: header, code, sender's logical address, tid, status.
        let mut frame = [0u8; 8];
        for (i, word) in frame.chunks_exact_mut(4).enumerate() {
            word.copy_from_slice(&self.bank.read32(base + reg::RX_MSG + (i as u32) * 4).to_le_bytes());
        }
        // Read, and only then acknowledge the interrupt.
        self.bank.write32(base + reg::INT_CLR, INT_RX_MSG_RCVD);
        let ack = Ack::parse(&frame).ok_or(Error::Malformed)?;
        // A manager message carries its transaction id in its own payload, so the answer must echo
        // it. A value write does not: the controller assigns that id, so its answer is matched by
        // class, code and status only.
        if message.mc != slimbus::MC_CHANGE_VALUE && ack.tid != message.tid {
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

    /// An MMIO bank: registers by offset, with the answer the test put in the receive register.
    #[derive(Default)]
    struct FakeBank {
        regs: Vec<(u32, u32)>,
        writes: Vec<(u32, u32)>,
        /// The interrupt status the first look returns, then zero.
        status_once: u32,
        seen_status: bool,
    }
    /// The route's NGD: the second controller, version 2.
    const BASE: u32 = 0x1000;

    impl FakeBank {
        fn with_ack(frame: [u8; 8]) -> Self {
            let mut bank = FakeBank { status_once: INT_RX_MSG_RCVD, ..FakeBank::default() };
            for (i, word) in frame.chunks_exact(4).enumerate() {
                let value = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
                bank.regs.push((BASE + reg::RX_MSG + (i as u32) * 4, value));
            }
            bank
        }
    }
    impl Bank for FakeBank {
        fn read32(&mut self, offset: u32) -> u32 {
            if offset == BASE + reg::INT_STAT {
                if !self.seen_status {
                    self.seen_status = true;
                    return self.status_once;
                }
                return 0;
            }
            self.regs.iter().rev().find(|(o, _)| *o == offset).map(|(_, v)| *v).unwrap_or(0)
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.writes.push((offset, value));
        }
    }

    /// The bytes a generic acknowledgement carries: la, source-referred user, GENERIC_ACK, tid,
    /// status — the layout `slim-msm-ngd.c:1302-1327` reads.
    fn ack_frame(la: u8, tid: u8, status: u8) -> [u8; 8] {
        // Header 0xc5 (length 5, source-referred user), GENERIC_ACK, the sender's address, tid,
        // status.
        [0xc5, 0x25, la, tid, status, 0, 0, 0]
    }

    #[test]
    fn the_header_word_and_the_payload_at_byte_three_are_the_stock_ones() {
        // `SLIM_MSG_ASM_FIRST_WORD(6, 0x2, 0x2c, 0, 0xff)` for a 7-byte connect message.
        let connect = slimbus::connect_source(3, 0x0b, 0, 161);
        assert_eq!(header(7, 0x2, 0x2c, 0xff), 0x00ff_2c47, "l | mt<<5 | mc<<8 | la<<16");
        let packed = words(&connect);
        assert_eq!(packed.len(), 2, "7 bytes is two words");
        // byte0 = length-1 | mt<<5, byte1 = mc, byte2 = la, then the payload from byte 3.
        let first = packed[0].to_le_bytes();
        assert_eq!(first[0], 0x47, "7 bytes, and the message type above it");
        assert_eq!(first[1], 0x2c, "the message code");
        assert_eq!(first[2], 0xff, "the manager's logical address");
        assert_eq!(first[3], 0x0b, "the payload's first byte, the device's address");
        assert_eq!(packed[1].to_le_bytes()[..3], [0, 161, 3], "port, channel, tid");

        // A value change puts its element-control word before the payload.
        let write = slimbus::write_register(9, 0x0a, 0x850, 0x03);
        let packed = words(&write);
        let bytes: Vec<u8> = packed.iter().flat_map(|w| w.to_le_bytes()).collect();
        // 6 bytes: the header, the element-control word, the value — so `l` is 5.
        assert_eq!(&bytes[..6], &[6, 0x68, 0x0a, 0x08, 0x85, 0x03], "6 bytes: header, ec, value");
    }

    #[test]
    fn the_base_is_the_controllers_own() {
        // The Bluetooth route is the second controller (index 1): version 2 puts it at 0x1000, and
        // the first controller (index 0) is elsewhere.
        assert_eq!(base(1, 1), 0x1000, "the second controller, version 2");
        assert_eq!(base(0, 1), 0x2000, "the first controller, version 2");
        assert_eq!(base(1, 0), 0x800, "the second controller, version 1");
        assert_eq!(base(0, 0), 0xA00, "the first controller, version 1");
        let ngd = Ngd::new(FakeBank::default(), 1, 1);
        assert_eq!(ngd.base(), 0x1000, "the route's NGD is not the first one");
    }

    #[test]
    fn a_message_is_written_to_the_transmit_register_and_its_answer_read_back() {
        let connect = slimbus::connect_source(3, 0x0b, 0, 161);
        let bank = FakeBank::with_ack(ack_frame(0xff, 3, 1));
        let mut ngd = Ngd::new(bank, 1, 1);
        assert_eq!(ngd.send(&connect).map(|a| (a.tid, a.status)), Ok((3, 1)));
        // Two words at the controller's own transmit register, in order; the transmit interrupt is
        // not cleared (it was never raised), and the receive interrupt is cleared after the read.
        let writes = &ngd.bank.writes;
        assert_eq!(writes[0].0, 0x1000 + reg::TX_MSG);
        assert_eq!(writes[1].0, 0x1000 + reg::TX_MSG + 4);
        assert_eq!(writes.last(), Some(&(0x1000 + reg::INT_CLR, INT_RX_MSG_RCVD)));
    }

    #[test]
    fn another_transactions_answer_a_refusal_or_silence_are_not_an_answer() {
        let connect = slimbus::connect_source(3, 0x0b, 0, 161);
        // A different tid.
        let mut ngd = Ngd::new(FakeBank::with_ack(ack_frame(0xff, 4, 1)), 1, 1);
        assert_eq!(ngd.send(&connect), Err(Error::Timeout));
        // A NACK status.
        let mut ngd = Ngd::new(FakeBank::with_ack(ack_frame(0xff, 3, 0)), 1, 1);
        assert_eq!(ngd.send(&connect), Err(Error::Dsp(0)));
        // Silence: the interrupt never comes.
        let mut ngd = Ngd::new(FakeBank::default(), 1, 1);
        assert_eq!(ngd.send(&connect), Err(Error::Timeout));
        // A refused transmit.
        let mut bank = FakeBank { status_once: INT_TX_NACKED_2, ..FakeBank::default() };
        let mut ngd = Ngd::new(&mut bank, 1, 1);
        assert!(matches!(ngd.send(&connect), Err(Error::Dsp(_))));
    }
}
