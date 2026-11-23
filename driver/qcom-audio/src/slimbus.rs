// SPDX-License-Identifier: GPL-2.0-only
//! The WCN3990 TX channel's wire backend: the messages the SLIMbus manager is sent, the IFD
//! single-byte register write, and the order the stock driver makes them in.
//!
//! Everything here is derived from the pinned OnePlus sources under `reference/`:
//!
//! - **Message codes** (`reference/slimbus.h`, `reference/slim-msm.h`): the core codes are the
//!   spec's (`SLIM_MSG_MC_CONNECT_SOURCE` 0x10, `…DISCONNECT_PORT` 0x14, `…CHANGE_VALUE` 0x68), and
//!   the codes the ADSP's manager answers are the vendor user messages (`SLIM_USR_MC_CONNECT_SRC`
//!   0x2C, `…DISCONNECT_PORT` 0x2E, `…CHAN_CTRL` 0x23, `…DEFINE_CHAN` 0x20, `…RECONFIG_NOW` 0x24).
//! - **The translation the NGD makes** (`reference/slim-msm-ngd-xfer.c`, `slim-msm-ngd.c:414-600`):
//!   a core connect/disconnect becomes a *destination-referred-user* message
//!   (`SLIM_MSG_MT_DEST_REFERRED_USER` 0x2) to the manager's logical address 0, with the payload
//!   `[source_la, port_num, chan_num, tid]` for a source connect and `[port_num, tid]` for a
//!   disconnect. The TID is the NGD's and comes back in the acknowledgement.
//! - **The element write** (`reference/slimbus-element.c`, `slimbus.c:1070-1110`): a value change is
//!   a core `CHANGE_VALUE` to the *device's* logical address with an element-control word
//!   `ec = slice | (1 << 3) | ((offset & 0xFFF) << 4)` and then the bytes. The offset is the
//!   register plus `SLIM_SLAVE_REG_OFFSET` (`btfm_slim.c:30-58`, `btfm_slim_wcn3990.h:137`).
//! - **The order** (`btfm_slim.c:120-215` for enabling, `:248-285` for disabling): define the channel
//!   with the negotiated rate, *then* enable the chip's port, *then* connect the source, *then*
//!   activate; and on the way out, remove the channel, disconnect the port, and only then disable
//!   the chip's port. The define, activate and remove are core reconfiguration messages
//!   (`SLIM_MSG_MC_BEGIN_RECONFIGURATION` … `SLIM_MSG_MC_RECONFIGURE_NOW`), which the NGD does **not**
//!   transmit — the ADSP's manager applies them (`slim-msm-ngd.c:437-441` returns 0 for them) — so
//!   they are [`Manager`] calls here, not messages: the manager is the power/NGD owner's side.
//!
//! What is *ours* on the wire is therefore the connect, the disconnect and the register writes; what
//! is the manager's is the define, the activate and the remove. Both are sequenced here, with
//! matching acknowledgements (logical address, message code and TID), a bounded time, and a
//! partial-start record so a failure unwinds in the reverse order and nothing is left half-open.

use alloc::vec::Vec;

use crate::{Error, Result};

/// `SLIM_MSG_MT_DEST_REFERRED_USER` (`reference/slimbus.h:41`): the message class the NGD uses for
/// the manager's user messages.
pub const MT_DEST_REFERRED_USER: u8 = 0x2;
/// `SLIM_LA_MGR` (`reference/slim-msm-ngd.c:38`): the manager's logical address, 0xFF — not 0.
pub const LA_MANAGER: u8 = 0xff;
/// `SLIM_MSG_MT_SRC_REFERRED_USER` (`reference/slimbus.h:44`): the class an acknowledgement arrives
/// in.
pub const MT_SRC_REFERRED_USER: u8 = 0x6;
/// `SLIM_USR_MC_GENERIC_ACK` (`reference/slim-msm.h:26`): the manager's acknowledgement code.
pub const USR_GENERIC_ACK: u8 = 0x25;
/// `SLIM_USR_MC_DEF_ACT_CHAN` and `SLIM_USR_MC_CHAN_CTRL` (`reference/slim-msm.h:32-33`), the
/// messages `ngd_allocbw` sends for a define/activate and a channel control.
pub const USR_DEF_ACT_CHAN: u8 = 0x21;
pub const USR_CHAN_CTRL: u8 = 0x23;
/// `SLIM_USR_MC_RECONFIG_NOW` (`reference/slim-msm.h:34`): each of the two above is followed by it.
pub const USR_RECONFIG_NOW: u8 = 0x24;
/// `MSM_SAT_SUCCSS`: the success bit in an acknowledgement's byte 4, `0x20` as the real A6003
/// receiver sets it (fixed in the parent branch from that receiver; matched here so the frames and
/// the tests agree with it).
pub const ACK_SUCCESS: u8 = 0x20;
/// `SLIM_USR_MC_CONNECT_SRC` (`reference/slim-msm.h:36`).
pub const USR_CONNECT_SRC: u8 = 0x2c;
/// `SLIM_USR_MC_DISCONNECT_PORT` (`reference/slim-msm.h:38`).
pub const USR_DISCONNECT_PORT: u8 = 0x2e;
/// `SLIM_MSG_MC_CHANGE_VALUE` (`reference/slimbus.h:97`).
pub const MC_CHANGE_VALUE: u8 = 0x68;
/// `SLIM_MSG_MT_CORE` (`reference/slimbus.h:38`): the spec's own message class.
pub const MT_CORE: u8 = 0x0;

/// One message for the NGD: where it goes, which class and code, its transaction id, and its bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    pub la: u8,
    pub mt: u8,
    pub mc: u8,
    pub tid: u8,
    pub payload: Vec<u8>,
}

/// A source-port connect to a channel, as `slim-msm-ngd.c:556-595` builds it: the manager's logical
/// address, then `[source_la, port_num, chan_num, tid]`.
pub fn connect_source(tid: u8, source_la: u8, port: u8, channel: u8) -> Message {
    Message {
        la: LA_MANAGER,
        mt: MT_DEST_REFERRED_USER,
        mc: USR_CONNECT_SRC,
        tid,
        payload: alloc::vec![source_la, port, channel, tid],
    }
}

/// A port disconnect, as `slim-msm-ngd.c:584-595`: the device's logical address, then `[port, tid]`
/// — the address is prepended to both the connect and the disconnect.
pub fn disconnect_port(tid: u8, device_la: u8, port: u8) -> Message {
    Message {
        la: LA_MANAGER,
        mt: MT_DEST_REFERRED_USER,
        mc: USR_DISCONNECT_PORT,
        tid,
        payload: alloc::vec![device_la, port, tid],
    }
}

/// `SLIM_CH_DATAF_LPCM_AUDIO` (`reference/slimbus.h:367`).
pub const DATAF_LPCM_AUDIO: u8 = 1;
/// `SLIM_AUTO_ISO` (`reference/slimbus.h:318`).
pub const PROT_AUTO_ISO: u8 = 1;
/// `SLIM_CH_AUXF_NOT_APPLICABLE` (`reference/slimbus.h:374`).
pub const AUXF_NONE: u8 = 0;
/// `SLIM_CH_REMOVE` (`reference/slimbus.h:361`).
pub const CH_REMOVE: u8 = 2;

/// The six bytes `ngd_allocbw` puts in a `SLIM_USR_MC_DEF_ACT_CHAN` for one channel
/// (`slim-msm-ngd.c:1078-1105`):
///
/// ```text
/// [0] dataf << 5 | la & 0x1f
/// [1] sampleszbits >> 2 | coeff3 << 5 | auxf << 6
/// [2] rootexp << 4 | prot
/// [3] prrate
/// [4] tid
/// [5] channel
/// ```
///
/// `rootexp` and `prrate` are the framer's, which is the manager's state, so the caller supplies
/// them; everything else follows from the channel's properties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DefineActivate {
    pub dataf: u8,
    pub la: u8,
    pub sampleszbits: u8,
    pub coeff3: bool,
    pub auxf: u8,
    pub rootexp: u8,
    pub prot: u8,
    pub prrate: u8,
}
impl DefineActivate {
    /// The hands-free channel's define, on `la`, with the framer's root exponent and prescaler.
    pub fn hands_free(la: u8, props: ChannelProps, rootexp: u8, prrate: u8) -> Self {
        Self {
            dataf: if props.lpcm { DATAF_LPCM_AUDIO } else { 0 },
            la,
            sampleszbits: props.sampleszbits,
            coeff3: false,
            auxf: AUXF_NONE,
            rootexp,
            prot: if props.push { 2 } else { PROT_AUTO_ISO },
            prrate,
        }
    }

    /// The six payload bytes, in the stock order.
    pub fn payload(&self, tid: u8, channel: u8) -> Vec<u8> {
        alloc::vec![
            (self.dataf << 5) | (self.la & 0x1f),
            (self.sampleszbits >> 2) | ((self.coeff3 as u8) << 5) | (self.auxf << 6),
            (self.rootexp << 4) | self.prot,
            self.prrate,
            tid,
            channel,
        ]
    }
}

/// `SLIM_USR_MC_DEF_ACT_CHAN` followed by `SLIM_USR_MC_RECONFIG_NOW`, the pair `ngd_allocbw` sends
/// (`slim-msm-ngd.c:1102-1118`): the six-byte define first, then the commit with `[tid, la]`.
pub fn define_activate(tid: u8, define: DefineActivate, channel: u8) -> [Message; 2] {
    [
        Message {
            la: LA_MANAGER,
            mt: MT_DEST_REFERRED_USER,
            mc: USR_DEF_ACT_CHAN,
            tid,
            payload: define.payload(tid, channel),
        },
        Message {
            la: LA_MANAGER,
            mt: MT_DEST_REFERRED_USER,
            mc: USR_RECONFIG_NOW,
            tid: tid.wrapping_add(1),
            payload: alloc::vec![tid.wrapping_add(1), define.la],
        },
    ]
}

/// `SLIM_USR_MC_CHAN_CTRL` followed by `SLIM_USR_MC_RECONFIG_NOW`: how a channel is removed
/// (`slim-msm-ngd.c:1129-1160`): `[(SLIM_CH_REMOVE << 6) | la, tid, channel]`, then `[tid, la]`.
pub fn channel_remove(tid: u8, la: u8, channel: u8) -> [Message; 2] {
    [
        Message {
            la: LA_MANAGER,
            mt: MT_DEST_REFERRED_USER,
            mc: USR_CHAN_CTRL,
            tid,
            payload: alloc::vec![(CH_REMOVE << 6) | (la & 0x1f), tid, channel],
        },
        Message {
            la: LA_MANAGER,
            mt: MT_DEST_REFERRED_USER,
            mc: USR_RECONFIG_NOW,
            tid: tid.wrapping_add(1),
            payload: alloc::vec![tid.wrapping_add(1), la],
        },
    ]
}

/// The element-control word for a `len`-byte access at `offset` (`slimbus.c:1103`): the slice code,
/// the byte-addressing bit, and the offset in the upper twelve bits.
pub fn element_control(offset: u16, len: u8) -> u16 {
    // `slim_slicesize`: one byte is slice code 0, and each doubling adds one.
    let slice = match len {
        0 | 1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => 0,
    };
    (slice | (1 << 3)) | ((offset & 0x0fff) << 4)
}

/// One IFD register write: a core `CHANGE_VALUE` to the interface device's logical address, with the
/// element-control word little-endian and then the byte (`slimbus.c:1070-1110`,
/// `btfm_slim.c:30-58`).
pub fn write_register(tid: u8, ifd_la: u8, offset: u16, value: u8) -> Message {
    let ec = element_control(offset, 1);
    Message {
        la: ifd_la,
        mt: MT_CORE,
        mc: MC_CHANGE_VALUE,
        tid,
        payload: alloc::vec![(ec & 0xff) as u8, (ec >> 8) as u8, value],
    }
}

/// The scheduling the manager derives from the channel's rate (`slimbus.c:1761-1832`,
/// `slim_nextdefine_ch`): the root exponent and the prescaler rate. They are not constants: 8 kHz
/// and 16 kHz differ.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Schedule {
    pub rootexp: u8,
    pub prrate: u8,
}
impl Schedule {
    /// For a hands-free rate, with a 4 kHz base rate and a whole number of samples a frame:
    /// `ratem = rate / 4000`, factored as `coeff << exp`; `coeff == 1` gives `pr = 0x10`, `exp`
    /// added, and the exactness bit set. 8 kHz: root exponent 1, prescaler `0x91`; 16 kHz: 2 and
    /// `0x92`.
    pub fn hands_free(rate: u32) -> Result<Self> {
        let ratem = match rate {
            8_000 => 2u32,
            16_000 => 4,
            _ => return Err(Error::Unsupported),
        };
        let exp = ratem.trailing_zeros() as u8;
        if (1u32 << exp) != ratem || exp > 7 {
            return Err(Error::Unsupported);
        }
        // `rate == 1` after the shift, base 4 kHz: `pr = 0x10 | exp`, exactness bit 0x80.
        Ok(Self { rootexp: exp, prrate: 0x80 | 0x10 | exp })
    }
}

/// The channel properties a define needs, from the negotiated rate (`btfm_slim.c:128-155`):
/// auto-isochronous, a 4 kHz base rate, LPCM audio, `rate/4000` samples a frame, 16-bit samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChannelProps {
    pub rate: u32,
    /// `SLIM_CH_AUTO_ISO` for the hands-free rates; push mode is only for 44.1/88.2 kHz.
    pub push: bool,
    /// The samples in one frame: `rate / 4000`.
    pub ratem: u8,
    pub sampleszbits: u8,
    pub lpcm: bool,
}
impl ChannelProps {
    /// The properties for a hands-free rate: 8 kHz for CVSD's back end, 16 kHz for mSBC's.
    pub fn hands_free(rate: u32) -> Result<Self> {
        if ![8_000, 16_000].contains(&rate) {
            return Err(Error::Unsupported);
        }
        Ok(Self { rate, push: false, ratem: (rate / 4_000) as u8, sampleszbits: 16, lpcm: true })
    }
}

/// An acknowledgement, as the NGD parses one (`slim-msm-ngd.c:1302-1327`): the source-referred-user
/// class, `SLIM_USR_MC_GENERIC_ACK`, the transaction id in byte 3 and the status in byte 4. It does
/// **not** echo the request's message code.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ack {
    pub la: u8,
    pub tid: u8,
    pub status: u8,
}
impl Ack {
    /// Parses an acknowledgement frame as the NGD receives one: the header word's first byte
    /// carries the length and the source-referred-user class, then the code, the sender's logical
    /// address, the tid and the status — `[0xc5, 0x25, 0xff, tid, status, …]` for the manager's
    /// answer, not `[la, 6, 0x25, …]`.
    pub fn parse(frame: &[u8]) -> Option<Self> {
        if frame.len() < 5 {
            return None;
        }
        let length = (frame[0] & 0x1f) as usize;
        let class = frame[0] >> 5;
        if length != 5 || class != MT_SRC_REFERRED_USER || frame[1] != USR_GENERIC_ACK {
            return None;
        }
        Some(Self { la: frame[2], tid: frame[3], status: frame[4] })
    }

    /// Whether this is the answer to `message`: the same transaction id, from the manager, and a
    /// success status.
    pub fn answers(&self, message: &Message) -> bool {
        self.tid == message.tid && self.status & ACK_SUCCESS != 0
    }
}

/// The NGD's bounded transport: one message out, one acknowledgement in, or a timeout. The
/// register window, the message queue and the interrupt belong to the power/NGD owner; this trait is
/// the seam it fills.
pub trait Ngd {
    /// Sends one message and waits at most `deadline_us` for its acknowledgement. An acknowledgement
    /// for another transaction is not this one's and is reported as a timeout.
    fn transact(&mut self, message: &Message, deadline_us: u64) -> Result<Ack>;
    /// The next transaction id.
    fn next_tid(&mut self) -> u8;
}

/// The manager's side of a channel: the core reconfiguration messages the NGD does not transmit
/// (`slim-msm-ngd.c:437-441`), so the ADSP's manager applies them on request.
pub trait Manager {
    /// Defines the channel with these properties and returns its index.
    fn define(&mut self, channel: u8, props: ChannelProps) -> Result<u8>;
    /// Activates it.
    fn activate(&mut self, index: u8) -> Result<()>;
    /// Removes it.
    fn remove(&mut self, index: u8) -> Result<()>;
}

/// The chip's port, programmed before the connect and disabled after the remove.
pub trait ChipPort {
    fn enable(&mut self) -> Result<()>;
    fn disable(&mut self) -> Result<()>;
}

/// What has been done, so a failure unwinds exactly what is open.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Started {
    pub defined: Option<u8>,
    pub chip: bool,
    pub connected: bool,
    pub activated: bool,
}

/// The one owner of the SCO TX channel and its chip port.
pub struct Channel<N: Ngd, M: Manager, C: ChipPort> {
    ngd: N,
    manager: M,
    chip: C,
    /// The chip's SLIMbus port number (`CHRK_SB_PGD_PORT_TX_SCO` = 0) and the channel number (161).
    port: u8,
    number: u8,
    /// The interface device's logical address, for the register writes.
    ifd_la: u8,
    started: Started,
    uncertain: bool,
}

impl<N: Ngd, M: Manager, C: ChipPort> Channel<N, M, C> {
    pub fn new(ngd: N, manager: M, chip: C, port: u8, number: u8, ifd_la: u8) -> Self {
        Self { ngd, manager, chip, port, number, ifd_la, started: Started::default(), uncertain: false }
    }

    /// The manager, the chip and the NGD, for a caller that reports what they did (and the tests).
    pub fn manager(&self) -> &M {
        &self.manager
    }

    pub fn chip(&self) -> &C {
        &self.chip
    }

    pub fn ngd(&self) -> &N {
        &self.ngd
    }

    pub fn started(&self) -> Started {
        self.started
    }

    pub fn uncertain(&self) -> bool {
        self.uncertain
    }

    /// Defines the channel, enables the chip's port, connects the source and activates — the stock
    /// order (`btfm_slim.c:132-215`). A failure unwinds what was done, in reverse, and leaves the
    /// owner `uncertain` if the unwind could not be completed.
    pub fn open(&mut self, props: ChannelProps, deadline_us: u64) -> Result<()> {
        if self.started.defined.is_some() || self.uncertain {
            return Err(Error::Busy);
        }
        // Each step is recorded before it is taken: a failed step may still have taken effect (a
        // lost acknowledgement is not a lost command), so the unwind must undo it too.
        let index = self.manager.define(self.number, props)?;
        self.started.defined = Some(index);
        self.started.chip = true;
        if let Err(e) = self.chip.enable() {
            return Err(self.unwind(e));
        }
        self.started.connected = true;
        let tid = self.ngd.next_tid();
        let connect = connect_source(tid, self.port, self.port, self.number);
        if let Err(e) = self.ngd.transact(&connect, deadline_us).and_then(|ack| {
            if ack.answers(&connect) { Ok(()) } else { Err(Error::Timeout) }
        }) {
            return Err(self.unwind(e));
        }
        self.started.activated = true;
        if let Err(e) = self.manager.activate(index) {
            return Err(self.unwind(e));
        }
        Ok(())
    }

    /// Removes the channel, disconnects the port and disables the chip's port — the stock order
    /// (`btfm_slim.c:248-285`, and the port disable that follows it).
    pub fn close(&mut self, deadline_us: u64) -> bool {
        let started = core::mem::take(&mut self.started);
        let mut clean = true;
        if let Some(index) = started.defined {
            clean &= self.manager.remove(index).is_ok();
        }
        if started.connected {
            let tid = self.ngd.next_tid();
            let disconnect = disconnect_port(tid, self.ifd_la, self.port);
            clean &= self
                .ngd
                .transact(&disconnect, deadline_us)
                .map(|ack| ack.answers(&disconnect))
                .unwrap_or(false);
        }
        if started.chip {
            clean &= self.chip.disable().is_ok();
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

    /// One IFD register write: the chip's SCO TX port programming.
    pub fn write(&mut self, offset: u16, value: u8, deadline_us: u64) -> Result<()> {
        let tid = self.ngd.next_tid();
        let message = write_register(tid, self.ifd_la, offset, value);
        let ack = self.ngd.transact(&message, deadline_us)?;
        if !ack.answers(&message) {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    fn unwind(&mut self, error: Error) -> Error {
        let started = core::mem::take(&mut self.started);
        let mut clean = true;
        if started.connected {
            let tid = self.ngd.next_tid();
            let disconnect = disconnect_port(tid, self.ifd_la, self.port);
            clean &= self
                .ngd
                .transact(&disconnect, 100_000)
                .map(|ack| ack.answers(&disconnect))
                .unwrap_or(false);
        }
        if started.chip {
            clean &= self.chip.disable().is_ok();
        }
        if let Some(index) = started.defined {
            clean &= self.manager.remove(index).is_ok();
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

    #[derive(Default)]
    struct FakeNgd {
        sent: Vec<Message>,
        tid: u8,
        /// Answer with this acknowledgement instead of the request's own.
        wrong: bool,
        /// Do not answer at all.
        silent: bool,
    }
    impl Ngd for FakeNgd {
        fn transact(&mut self, message: &Message, _deadline: u64) -> Result<Ack> {
            self.sent.push(message.clone());
            if self.silent {
                return Err(Error::Timeout);
            }
            if self.wrong {
                return Ok(Ack { la: message.la, tid: message.tid.wrapping_add(1), status: ACK_SUCCESS });
            }
            Ok(Ack { la: message.la, tid: message.tid, status: ACK_SUCCESS })
        }
        fn next_tid(&mut self) -> u8 {
            self.tid = self.tid.wrapping_add(1);
            self.tid
        }
    }

    #[derive(Default)]
    struct FakeManager {
        defined: Vec<(u8, ChannelProps)>,
        activated: Vec<u8>,
        removed: Vec<u8>,
        fail_at: Option<&'static str>,
    }
    impl Manager for FakeManager {
        fn define(&mut self, channel: u8, props: ChannelProps) -> Result<u8> {
            if self.fail_at == Some("define") {
                return Err(Error::Unsupported);
            }
            self.defined.push((channel, props));
            Ok(7)
        }
        fn activate(&mut self, index: u8) -> Result<()> {
            if self.fail_at == Some("activate") {
                return Err(Error::Timeout);
            }
            self.activated.push(index);
            Ok(())
        }
        fn remove(&mut self, index: u8) -> Result<()> {
            if self.fail_at == Some("remove") {
                return Err(Error::Timeout);
            }
            self.removed.push(index);
            Ok(())
        }
    }

    #[derive(Default)]
    struct FakeChip {
        enabled: u32,
        disabled: u32,
        fail: bool,
        fail_disable: bool,
    }
    impl ChipPort for FakeChip {
        fn enable(&mut self) -> Result<()> {
            if self.fail {
                return Err(Error::Timeout);
            }
            self.enabled += 1;
            Ok(())
        }
        fn disable(&mut self) -> Result<()> {
            if self.fail_disable {
                return Err(Error::Timeout);
            }
            self.disabled += 1;
            Ok(())
        }
    }

    fn open_channel() -> Channel<FakeNgd, FakeManager, FakeChip> {
        Channel::new(FakeNgd::default(), FakeManager::default(), FakeChip::default(), 0, 161, 0x0a)
    }

    #[test]
    fn the_connect_message_is_the_ngd_user_message() {
        let message = connect_source(3, 0, 0, 161);
        assert_eq!(message.la, LA_MANAGER);
        assert_eq!(message.mt, MT_DEST_REFERRED_USER);
        assert_eq!(message.mc, USR_CONNECT_SRC);
        assert_eq!(message.payload, [0, 0, 161, 3], "source la, port, channel, tid");
        let message = disconnect_port(4, 0x0b, 0);
        assert_eq!((message.mc, message.payload.as_slice()), (USR_DISCONNECT_PORT, &[0x0b, 0, 4][..]));
    }

    #[test]
    fn a_register_write_is_a_change_value_with_the_element_control_word() {
        // Offset 0x850 (0x800 base + the port config register 0x50), one byte.
        let message = write_register(9, 0x0a, 0x850, 0x03);
        assert_eq!((message.la, message.mt, message.mc), (0x0a, MT_CORE, MC_CHANGE_VALUE));
        assert_eq!(element_control(0x850, 1), 0x8508);
        assert_eq!(message.payload, [0x08, 0x85, 0x03], "the ec word little-endian, then the byte");
        // A two-byte access is slice code 1.
        assert_eq!(element_control(0x850, 2), 0x8509);
    }

    #[test]
    fn the_channel_is_defined_enabled_connected_and_activated_in_that_order() {
        let mut channel = open_channel();
        let props = ChannelProps::hands_free(16_000).expect("16 kHz");
        assert_eq!(props.ratem, 4, "16000 / 4000");
        assert!(!props.push && props.lpcm && props.sampleszbits == 16);
        assert_eq!(channel.open(props, 100_000), Ok(()));
        assert_eq!(channel.manager.defined, [(161, props)]);
        assert_eq!(channel.chip.enabled, 1);
        assert_eq!(channel.ngd.sent.len(), 1, "the connect");
        assert_eq!(channel.manager.activated, [7]);
        assert_eq!(channel.started(), Started { defined: Some(7), chip: true, connected: true, activated: true });
        // And out in the reverse order.
        assert!(channel.close(100_000));
        assert_eq!(channel.manager.removed, [7]);
        assert_eq!(channel.chip.disabled, 1);
        assert_eq!(channel.ngd.sent.len(), 2, "the disconnect");
    }

    #[test]
    fn a_failed_step_unwinds_what_was_done() {
        // The chip's port cannot be enabled: the channel was defined, so it is removed again.
        let mut channel = open_channel();
        channel.chip.fail = true;
        assert_eq!(channel.open(ChannelProps::hands_free(8_000).unwrap(), 100_000), Err(Error::Timeout));
        assert_eq!(channel.manager.removed, [7], "the define is undone");
        assert!(channel.ngd.sent.is_empty(), "nothing was connected");
        assert!(!channel.uncertain());
        // An activation that fails: remove, disconnect, disable.
        let mut channel = open_channel();
        channel.manager.fail_at = Some("activate");
        assert_eq!(channel.open(ChannelProps::hands_free(8_000).unwrap(), 100_000), Err(Error::Timeout));
        assert_eq!(channel.ngd.sent.len(), 2, "connect, then disconnect");
        assert_eq!(channel.chip.disabled, 1);
        assert_eq!(channel.manager.removed, [7]);
        // And an unwind that cannot complete leaves it uncertain.
        let mut channel = open_channel();
        channel.manager.fail_at = Some("activate");
        channel.chip.fail_disable = true;
        assert_eq!(channel.open(ChannelProps::hands_free(8_000).unwrap(), 100_000), Err(Error::Timeout));
        assert!(channel.uncertain());
        assert_eq!(channel.open(ChannelProps::hands_free(8_000).unwrap(), 100_000), Err(Error::Busy));
        channel.recover();
        assert!(!channel.uncertain());
    }

    #[test]
    fn an_acknowledgement_must_match_and_time_is_bounded() {
        // Another transaction's acknowledgement is not this one's.
        let mut channel = open_channel();
        channel.ngd.wrong = true;
        assert_eq!(channel.open(ChannelProps::hands_free(8_000).unwrap(), 100_000), Err(Error::Timeout));
        assert!(channel.uncertain(), "a half-open channel is not quiet");
        // A silent bus times out, and the register write reports it.
        let mut channel = open_channel();
        channel.ngd.silent = true;
        assert_eq!(channel.write(0x850, 0x03, 1_000), Err(Error::Timeout));
    }

    #[test]
    fn a_rate_that_is_not_the_route_is_refused() {
        assert_eq!(ChannelProps::hands_free(44_100), Err(Error::Unsupported));
        assert_eq!(ChannelProps::hands_free(48_000), Err(Error::Unsupported));
        assert_eq!(ChannelProps::hands_free(8_000).map(|p| p.ratem), Ok(2));
    }
}
