// SPDX-License-Identifier: GPL-2.0-only
//! The SCO TX channel as a concrete owner over the NGD's register window: every step is a message
//! on the wire, nothing is a seam.
//!
//! The sequence is the stock one, and each line of it is a message the pinned sources send:
//!
//! 1. define and activate: `SLIM_USR_MC_DEF_ACT_CHAN` with its six bytes, then
//!    `SLIM_USR_MC_RECONFIG_NOW` with `[tid, la]` (`slim-msm-ngd.c:1078-1118`);
//! 2. the chip's port: three one-byte `CHANGE_VALUE` writes through the interface device
//!    (`btfm_slim_wcn3990.c:158-215`, `slim-msm.c:1070-1110`);
//! 3. the connect: `SLIM_USR_MC_CONNECT_SRC` with `[device_la, port, chan, tid]`
//!    (`slim-msm-ngd.c:556-595`);
//!
//! and on the way out: `SLIM_USR_MC_CHAN_CTRL` with `[(SLIM_CH_REMOVE << 6) | la, tid, chan]` and
//! its `RECONFIG_NOW` (`:1129-1160`), then `SLIM_USR_MC_DISCONNECT_PORT` with `[device_la, port,
//! tid]`, then the chip's port disabled (the one-byte write with value 0).
//!
//! The transport is [`crate::ngd::Ngd`] over a [`crate::ngd::Bank`]: header word, payload from byte
//! 3, `ceil(len/4)` little-endian words to the controller's own transmit register, the answer read
//! from its receive register and matched by class, code, tid and status.
//!
//! A step is recorded before it is taken, so a failure unwinds what may have happened; an unwind
//! that cannot be confirmed leaves the channel `Uncertain` and it refuses to reopen until the
//! caller says the bus is quiet.

use alloc::vec::Vec;

use crate::{
    Error, Result,
    btfm,
    ngd::{self, Bank, Ngd},
    slimbus::{self, ChannelProps, DefineActivate, Message},
};

/// What has been done, so a failure unwinds exactly what may be open.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Started {
    pub defined: bool,
    pub chip: bool,
    pub connected: bool,
    pub activated: bool,
}

/// The one owner of the SCO TX channel, its chip port and the bus channel underneath them.
pub struct Channel<B: Bank> {
    ngd: Ngd<B>,
    /// The chip's SLIMbus port number (`CHRK_SB_PGD_PORT_TX_SCO` = 0).
    port: u8,
    /// The bus channel (`msm_wcn_init`'s third TX slot, 161).
    number: u8,
    /// The device's logical address: the first payload byte of a connect or a disconnect, and the
    /// low five bits of a define's first byte.
    device_la: u8,
    props: ChannelProps,
    /// The framer's root exponent and prescaler, which are the manager's state.
    rootexp: u8,
    prrate: u8,
    started: Started,
    uncertain: bool,
}

impl<B: Bank> Channel<B> {
    pub fn new(ngd: Ngd<B>, props: ChannelProps, port: u8, number: u8, device_la: u8, rootexp: u8, prrate: u8) -> Self {
        Self {
            ngd,
            port,
            number,
            device_la,
            props,
            rootexp,
            prrate,
            started: Started::default(),
            uncertain: false,
        }
    }

    pub fn started(&self) -> Started {
        self.started
    }

    pub fn uncertain(&self) -> bool {
        self.uncertain
    }

    pub fn number(&self) -> u8 {
        self.number
    }

    pub fn ngd(&mut self) -> &mut Ngd<B> {
        &mut self.ngd
    }

    pub fn bank(&mut self) -> &mut B {
        self.ngd.bank()
    }

    /// Defines and activates the channel, enables the chip's port and connects the source, in the
    /// stock order.
    pub fn open(&mut self) -> Result<()> {
        if self.started.defined || self.uncertain {
            return Err(Error::Busy);
        }
        // 1. The define is a software step: the properties are this side's, nothing is sent.
        self.started.defined = true;
        // 2. The chip's port: one-byte writes, each completed on the message being sent.
        self.started.chip = true;
        for write in btfm::SCO_TX_ENABLE {
            let message = slimbus::write_register(self.ngd.next_tid(), self.device_la, write.offset, write.value);
            if let Err(e) = self.ngd.write_value(&message) {
                return Err(self.unwind(e));
            }
        }
        // 3. The connect, answered by the manager.
        self.started.connected = true;
        let connect = slimbus::connect_source(self.ngd.next_tid(), self.device_la, self.port, self.number);
        self.send(&connect)?;
        // 4. And the activation, after the chip's port and the connect.
        self.started.activated = true;
        let define = DefineActivate::hands_free(self.device_la, self.props, self.rootexp, self.prrate);
        let tid = self.ngd.next_tid();
        for message in slimbus::define_activate(tid, define, self.number) {
            self.send(&message)?;
        }
        Ok(())
    }

    /// Removes the channel, disconnects the port and disables the chip's port.
    pub fn close(&mut self) -> bool {
        let started = core::mem::take(&mut self.started);
        let mut clean = true;
        // The activation is undone first, then the connect, then the chip's port, then the define.
        if started.activated {
            let tid = self.ngd.next_tid();
            for message in slimbus::channel_remove(tid, self.device_la, self.number) {
                clean &= self.send(&message).is_ok();
            }
        }
        if started.connected {
            let disconnect = slimbus::disconnect_port(self.ngd.next_tid(), self.device_la, self.port);
            clean &= self.send(&disconnect).is_ok();
        }
        if started.chip {
            for write in btfm::disable_writes() {
                let message = slimbus::write_register(self.ngd.next_tid(), self.device_la, write.offset, write.value);
                clean &= self.ngd.write_value(&message).is_ok();
            }
        }
        if !clean {
            self.uncertain = true;
        }
        clean
    }

    /// The caller has confirmed the bus and the chip are quiet.
    pub fn recover(&mut self) {
        self.uncertain = false;
        self.started = Started::default();
    }

    /// One manager message, unwound on failure.
    fn send(&mut self, message: &Message) -> Result<()> {
        match self.ngd.send(message) {
            Ok(_) => Ok(()),
            Err(e) => Err(self.unwind(e)),
        }
    }

    /// Removes what may have been done, newest first, and reports the original error.
    fn unwind(&mut self, error: Error) -> Error {
        let started = core::mem::take(&mut self.started);
        let mut clean = true;
        if started.activated {
            let tid = self.ngd.next_tid();
            for message in slimbus::channel_remove(tid, self.device_la, self.number) {
                clean &= self.ngd.send(&message).is_ok();
            }
        }
        if started.connected {
            let disconnect = slimbus::disconnect_port(self.ngd.next_tid(), self.device_la, self.port);
            clean &= self.ngd.send(&disconnect).is_ok();
        }
        if started.chip {
            for write in btfm::disable_writes() {
                let message = slimbus::write_register(self.ngd.next_tid(), self.device_la, write.offset, write.value);
                clean &= self.ngd.write_value(&message).is_ok();
            }
        }
        if !clean {
            self.uncertain = true;
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use core::cell::RefCell;
    use std::rc::Rc;

    /// The route's NGD: the second controller of the pair, version 2.
    const CONTROLLER: u8 = 1;
    const VERSION: u8 = 1;
    const BASE: u32 = 0x1000;

    /// An MMIO bank with the NGD's registers: the transmit register takes the words of one message,
    /// the interrupt register says an answer is there, and the receive register holds it.
    #[derive(Default)]
    struct FakeBank {
        /// The frames written, one per message, as the bytes they packed.
        frames: Vec<Vec<u8>>,
        /// The message being written now.
        current: Vec<u8>,
        /// The answer for the last message, as its tid.
        pending: Option<u8>,
        /// Set when a message must be refused.
        refuse: bool,
        /// Set when the transmit interrupt is never raised.
        no_tx: bool,
        /// How many messages have been answered.
        answered: u32,
        /// The interrupts already handed out.
        interrupt: Rc<RefCell<Option<u32>>>,
    }
    impl FakeBank {
        fn new() -> Self {
            FakeBank { interrupt: Rc::new(RefCell::new(None)), ..FakeBank::default() }
        }
    }
    impl Bank for FakeBank {
        fn read32(&mut self, offset: u32) -> u32 {
            if offset == BASE + ngd::reg::INT_STAT {
                // The transport looks at the interrupt register once per message: a value write is
                // told the message was sent, a manager message that an answer is there.
                if let Some(status) = self.interrupt.borrow_mut().take() {
                    return status;
                }
                return 0;
            }
            if offset == BASE + ngd::reg::RX_MSG {
                let tid = self.pending.unwrap_or(0);
                return 0xff | (0x6 << 8) | (0x25 << 16) | ((tid as u32) << 24);
            }
            if offset == BASE + ngd::reg::RX_MSG + 4 {
                return if self.refuse { 0 } else { 1 };
            }
            0
        }
        fn write32(&mut self, offset: u32, value: u32) {
            let base = BASE + ngd::reg::TX_MSG;
            if offset < base || offset >= base + 64 {
                return;
            }
            let index = ((offset - base) / 4) as usize;
            if index == 0 {
                self.current.clear();
            }
            self.current.extend_from_slice(&value.to_le_bytes());
            // A message ends when its words hold the whole length the header names.
            // The low five bits of the header's first byte are the message's byte count.
            let length = (self.current[0] & 0x1f) as usize;
            if self.current.len() >= length {
                self.current.truncate(length);
                self.frames.push(self.current.clone());
                if self.current[1] == slimbus::MC_CHANGE_VALUE {
                    // A core value change completes on the message being sent: no answer at all.
                    self.pending = None;
                    if !self.no_tx {
                        *self.interrupt.borrow_mut() = Some(ngd::INT_TX_MSG_SENT);
                    }
                } else {
                    self.pending = Some(tid_of(&self.current));
                    self.answered += 1;
                    *self.interrupt.borrow_mut() = Some(ngd::INT_RX_MSG_RCVD);
                }
                self.current.clear();
            }
        }
    }

    /// The transaction id a message carries: where its own payload puts it (`slim-msm-ngd.c`).
    fn tid_of(frame: &[u8]) -> u8 {
        match frame[1] {
            slimbus::USR_DEF_ACT_CHAN => frame[7],
            slimbus::USR_CHAN_CTRL => frame[4],
            slimbus::USR_RECONFIG_NOW => frame[3],
            slimbus::USR_CONNECT_SRC => frame[6],
            slimbus::USR_DISCONNECT_PORT => frame[5],
            _ => 0,
        }
    }

    fn channel() -> Channel<FakeBank> {
        let props = ChannelProps::hands_free(16_000).expect("16 kHz");
        Channel::new(
            Ngd::new(FakeBank::new(), CONTROLLER, VERSION),
            props,
            0,
            161,
            0x0b,
            4,
            6,
        )
    }

    #[test]
    fn the_whole_route_is_frames_on_the_bank() {
        let mut channel = channel();
        channel.open().expect("opened");
        // The frames of an open: the three chip writes, the connect, then the activation — the
        // define is a software step and sends nothing.
        let frames = channel.bank().frames.clone();
        assert_eq!(frames.len(), 6, "three writes, connect, define, commit");
        // 1. The chip's port: 6 bytes each, CHANGE_VALUE to the interface device, completing on the
        // message being sent.
        for (i, (register, value)) in [(0x0900u16, 0x01u8), (0x09f0, 0x03), (0x0850, 0x03)].into_iter().enumerate() {
            let frame = &frames[i];
            assert_eq!(frame.len(), 6, "one byte of value");
            assert_eq!((frame[1], frame[2]), (0x68, 0x0b), "CHANGE_VALUE to the device");
            let ec = u16::from_le_bytes([frame[3], frame[4]]);
            assert_eq!(ec, slimbus::element_control(register, 1), "the element-control word");
            assert_eq!(frame[5], value);
        }
        // 2. The connect: [device_la, port, channel, tid].
        let connect = &frames[3];
        assert_eq!((connect[1], connect[2]), (0x2c, 0xff));
        assert_eq!(&connect[3..7], &[0x0b, 0, 161, connect[6]]);
        // 3. The activation, after the chip's port and the connect: 9 bytes, six of payload.
        assert_eq!(frames[4][..3], [9 | (0x2 << 5), 0x21, 0xff], "the header and the manager's address");
        assert_eq!(frames[4][3], (1 << 5) | 0x0b, "LPCM and the device's address");
        assert_eq!(frames[4][4], 16 >> 2, "16-bit samples");
        assert_eq!(frames[4][5], (4 << 4) | 1, "the root exponent, auto-isochronous");
        assert_eq!(frames[4][6], 6, "the prescaler rate");
        assert_eq!(frames[4][8], 161, "the channel");
        assert_eq!((frames[5][0], frames[5][1], frames[5][2]), (5 | (0x2 << 5), 0x24, 0xff), "the commit");
        assert_eq!(frames[5][4], 0x0b, "then the device's address");
        assert_eq!(channel.started(), Started { defined: true, chip: true, connected: true, activated: true });
        assert_eq!(channel.bank().answered, 3, "only the manager's messages are answered");

        // And out, in the reverse order: the remove and its commit, the disconnect, the disable.
        let before = frames.len();
        assert!(channel.close());
        let frames = channel.bank().frames.clone();
        let closing = &frames[before..];
        assert_eq!(closing.len(), 4, "remove, commit, disconnect, disable");
        assert_eq!((closing[0][1], closing[0][3]), (0x23, (2 << 6) | 0x0b), "CHAN_CTRL, remove");
        assert_eq!(closing[0][5], 161, "the channel");
        assert_eq!(closing[1][1], 0x24, "its commit");
        assert_eq!((closing[2][1], closing[2][2]), (0x2e, 0xff), "the disconnect");
        assert_eq!(&closing[2][3..6], &[0x0b, 0, closing[2][5]], "device la, port, tid");
        assert_eq!((closing[3][1], closing[3][5]), (0x68, 0x00), "the port disabled");
        assert!(!channel.uncertain());
    }

    #[test]
    fn the_frames_are_the_same_at_eight_kilohertz_except_the_define() {
        let mut channel = Channel::new(
            Ngd::new(FakeBank::new(), CONTROLLER, VERSION),
            ChannelProps::hands_free(8_000).expect("8 kHz"),
            0,
            161,
            0x0b,
            4,
            6,
        );
        channel.open().expect("opened");
        let frames = channel.bank().frames.clone();
        // The rate is not in these frames: it is the AFE port's configuration. So 8 kHz and 16 kHz
        // pack the same six frames.
        assert_eq!(frames.len(), 6);
        assert_eq!(frames[0][1], 0x68, "the first chip write");
        assert_eq!(frames[3][1], 0x2c, "the connect");
        assert_eq!(frames[4][1], 0x21, "the activation");
        assert_eq!(ngd::base(CONTROLLER, VERSION), BASE, "the second controller, version 2");
        assert!(channel.close());
    }

    #[test]
    fn a_teardown_that_cannot_be_confirmed_leaves_it_uncertain() {
        let mut channel = channel();
        channel.open().expect("opened");
        // The remove's answer never comes: the teardown is partial and the channel stays uncertain.
        {
            let bank = channel.bank();
            bank.refuse = true;
        }
        assert!(!channel.close(), "an unconfirmed remove is not a quiet end");
        assert!(channel.uncertain());
        assert_eq!(channel.open(), Err(Error::Busy), "nothing reopens");
        channel.recover();
        assert!(!channel.uncertain());
    }

    #[test]
    fn a_refused_message_unwinds_and_a_failed_unwind_leaves_it_uncertain() {
        let mut channel = channel();
        // The connect is refused: everything before it is undone.
        channel.bank().refuse = true;
        assert!(channel.open().is_err());
        assert!(channel.uncertain(), "a refused answer part-way is not quiet");
        // And it refuses to reopen until the caller says so.
        assert_eq!(channel.open(), Err(Error::Busy));
        channel.recover();
        assert!(!channel.uncertain());
        assert_eq!(channel.started(), Started::default());
    }
}
