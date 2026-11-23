//! A fake WCN3990 behind a fake UART, for host tests, and synthetic TLV files.
//!
//! The fake enforces the order the start-up depends on:
//!
//! - It ignores everything until `0xFC` arrives at 115200 baud with flow control off, then boots
//!   for [`Knobs::boot_ms`] and ignores bytes meanwhile. `0xC0` at 2400 baud powers it off.
//! - It hears and answers only at its own baud rate: 115200 until [`Knobs::baud_switch_us`] after
//!   the baud command arrived, the new rate from then on. Its answer to the baud command is sent
//!   at the new rate, once the switch is done (and no earlier than [`Knobs::baud_reply_us`]), and
//!   waits for the host's RTS like every byte: Linux holds RTS not ready from before the command
//!   until the host is at the new rate (`qca_set_speed`, hci_qca.c:1481-1527) and says the
//!   controller "sends the corresponding vendor event with the new baudrate" (:1200-1208). How
//!   long the real controller takes to switch is not known. Bytes sent at another rate are lost
//!   in both directions.
//! - A line change while the host transmitter is busy corrupts the bytes in flight; the fake
//!   then stops answering.
//! - It sends only while the host's RTS (its CTS) is ready; until then its bytes wait, in order.
//!   [`FakePort`] has RTS ready on the flow line states, as Linux leaves the port, unless
//!   [`FakePort::rts_never_ready`] models an engine that never drives it ready (bt-stage3-5:
//!   the RTS pin read not ready in every sample of the version wait, and no byte came).
//! - Patch segments are answered only when the patch's download mode asks for it, and the last
//!   one always; every NVM segment is answered.
//! - After `HCI_Reset` it speaks in-band sleep: it wakes the host with `0xFD` and waits for
//!   `0xFC` before sending, drops packets sent while its receive side sleeps, answers `0xFD`
//!   with `0xFC`, and sends `0xFE` after 200 ms without sending.
//!
//! What the real controller does in the gaps is not known: the baud reply's parameters, whether
//! the reset's Command Complete comes behind a wake, and its sleep timing are this fake's
//! choices.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::h4::{self, IbsByte, Item, PacketType, Receiver};
use crate::ibs::{CONTROLLER_TX_IDLE_MS, WAKE_RETRANSMIT_MS};
use crate::port::{Line, Port};
use crate::startup::{Error, Report, Startup, Step};
use crate::tlv::{QCA_SKIP_EVT_VSE, QCA_SKIP_EVT_VSE_CC};
use crate::vendor::{
    EDL_PATCH_CMD_OPCODE, EDL_PATCH_TLV_REQ_CMD, EDL_PATCH_VER_REQ_CMD, EDL_SET_BAUDRATE_RSP_EVT, EDL_TAG_ID_BD_ADDR,
    HCI_EV_CMD_COMPLETE, HCI_EV_VENDOR, HCI_OP_RESET, POWER_OFF_PULSE, POWER_ON_PULSE, SET_BAUDRATE_OPCODE, SocVersion,
};

/// `enum qca_baudrate` index to bits per second.
pub fn baud_for_index(index: u8) -> Option<u32> {
    const RATES: [u32; 19] = [
        115_200, 57_600, 38_400, 19_200, 9_600, 230_400, 250_000, 460_800, 500_000, 720_000, 921_600, 1_000_000,
        1_250_000, 2_000_000, 3_000_000, 4_000_000, 1_600_000, 3_200_000, 3_500_000,
    ];
    RATES.get(usize::from(index)).copied()
}

#[derive(Clone, Debug)]
pub struct Knobs {
    /// False: the chip never boots (rails or pulse not reaching it).
    pub boots: bool,
    pub version: SocVersion,
    /// Replace the version reply's parameters.
    pub version_reply: Option<Vec<u8>>,
    /// Answer the baud command at the old rate, [`Knobs::baud_reply_us`] after it, before the
    /// switch.
    pub baud_reply_at_old_speed: bool,
    /// Send without waiting for the host's RTS (its CTS): a controller that ignores flow control.
    pub ignores_host_rts: bool,
    /// Result byte of the patch's last segment reply.
    pub patch_result: u8,
    /// NVM segment index and the result byte its reply carries.
    pub nvm_result: Option<(usize, u8)>,
    /// Host wake indications to ignore after the reset.
    pub ignore_wakes: u32,
    pub boot_ms: u64,
    /// Delay before any answer.
    pub reply_us: u64,
    /// From the baud command to its answer being ready (it then waits for the switch and the
    /// host's RTS).
    pub baud_reply_us: u64,
    /// From the baud command to the chip's UART running at the new rate. Linux gives it 1-10 ms
    /// plus two line changes before RTS is ready. The phone's controller answered at 3.2 Mbaud as
    /// soon as the host was there, 2.4 ms after the command had left
    /// (results/oneplus-6/bluetooth-20261112/bt-stage3-boot-9-wait2000), so it had switched by
    /// then; 1 ms is this fake's choice.
    pub baud_switch_us: u64,
    /// Parameters of the vendor event answering the baud command. The phone's: `92 01`
    /// (bt-stage3-boot-9-wait2000: `04 ff 02 92 01`).
    pub baud_reply: Vec<u8>,
    /// A Command Complete with this opcode after the baud reply, at the new rate. The phone sent
    /// opcode 0x0000 (`04 0e 04 01 00 00 00`).
    pub baud_reply_cc: Option<u16>,
    /// The chip drops its baud reply, and stops answering anything, when the host's RTS is still
    /// not ready this long after the command arrived. On the phone the reply came with the host
    /// at 3.2 Mbaud 2.8 ms after the command was sent, and never with 10.8 ms
    /// (bt-stage3-boot-9-wait2000, bt-stage3-boot-9; the version queries after it went
    /// unanswered at both rates). The limit itself is not known.
    pub baud_reply_hold_limit_us: Option<u64>,
    /// Follow each vendor event that answers a vendor command (version, answered segments) with
    /// a Command Complete for 0xFC00, as the phone's controller did after the version query
    /// (bt-stage3-boot-9-wait2000, the query at 3.2 Mbaud: `04 ff 0e .. 40` then `04 0e 04 ..`).
    pub vendor_cc: bool,
    /// Only the first N bytes of the version's Command Complete are ever sent. On the phone the
    /// start-up dropped RTS for the baud command while that event was still arriving.
    pub version_cc_cut: Option<usize>,
    /// Bytes the host receives at its first line change after the version reply, whatever the
    /// rate and RTS: the phone's `01 20`, caught across the change before the baud command.
    pub line_change_junk: Vec<u8>,
    /// Bytes sent at the chip's rate ahead of each vendor event from the baud reply on: junk the
    /// host must skip.
    pub junk_before_replies: Vec<u8>,
    /// A scripted controller for the commands the fake has no answer of its own for (all but the
    /// version query, segments, baud command and `HCI_Reset`): the events, as (code,
    /// parameters), sent in order in place of the bare Command Complete. `None`, or no events:
    /// the bare Command Complete.
    pub hci: Option<fn(u16, &[u8]) -> Vec<(u8, Vec<u8>)>>,
}

impl Default for Knobs {
    fn default() -> Self {
        Self {
            boots: true,
            // Illustrative values: product, ROM and patch match crbtfw21.tlv's header; the SoC id
            // is a placeholder. What this phone's controller reports is unconfirmed.
            version: SocVersion { product_id: 0x0000_000a, patch_ver: 0x0002, rom_ver: 0x0201, soc_id: 0x4001_0214 },
            version_reply: None,
            baud_reply_at_old_speed: false,
            ignores_host_rts: false,
            patch_result: 0,
            nvm_result: None,
            ignore_wakes: 0,
            boot_ms: 50,
            reply_us: 300,
            baud_reply_us: 300,
            baud_switch_us: 1_000,
            baud_reply: alloc::vec![EDL_SET_BAUDRATE_RSP_EVT, 0x01],
            baud_reply_cc: None,
            baud_reply_hold_limit_us: None,
            vendor_cc: false,
            version_cc_cut: None,
            line_change_junk: Vec::new(),
            junk_before_replies: Vec::new(),
            hci: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Record {
    /// A byte the chip took as a power pulse.
    Pulse {
        byte: u8,
        baud: u32,
        flow: bool,
    },
    Command {
        opcode: u16,
        params: Vec<u8>,
        replied: bool,
    },
    Acl(Vec<u8>),
    /// A packet dropped because the chip's receive side was asleep.
    DroppedAsleep(Vec<u8>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Off,
    Booting { ready_at: u64 },
    Ready,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ChipTx {
    Asleep,
    Waking { retransmit_at: u64 },
    Awake { last: u64 },
}

/// The chip's in-band sleep counters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ChipIbs {
    pub sent_wakes: u32,
    pub sent_wake_acks: u32,
    pub sent_sleeps: u32,
    pub received_wakes: u32,
    pub received_wake_acks: u32,
    pub received_sleeps: u32,
    pub ignored_wakes: u32,
}

pub struct FakeChip {
    pub knobs: Knobs,
    phase: Phase,
    baud: u32,
    /// The baud command's rate change: when the UART takes it, and the rate.
    switch: Option<(u64, u32)>,
    rx: Receiver,
    pub log: Vec<Record>,
    pub patch: Vec<u8>,
    patch_done: bool,
    pub nvm: Vec<u8>,
    nvm_segments: usize,
    ibs: bool,
    rx_awake: bool,
    tx: ChipTx,
    held: Vec<u8>,
    out: VecDeque<(u64, u32, u8)>,
    pub ibs_counts: ChipIbs,
    /// Bytes the host sent that the chip did not hear (off, booting or another rate).
    pub unheard: usize,
    /// Bytes the chip sent that the host did not hear (another rate).
    pub lost: usize,
    pub framing_errors: u32,
    /// Set by a corrupting line change or a malformed segment; the chip stops answering.
    pub confused: bool,
    /// When the baud command arrived, while its reply waits for the host's RTS.
    baud_heard: Option<u64>,
    /// The baud reply was dropped: RTS was not ready within [`Knobs::baud_reply_hold_limit_us`].
    pub baud_reply_dropped: bool,
    /// [`Knobs::line_change_junk`] is due at the host's next line change.
    junk_due: bool,
    /// The baud command has been heard: vendor events get [`Knobs::junk_before_replies`].
    switched: bool,
}

impl FakeChip {
    pub fn new(knobs: Knobs) -> Self {
        Self {
            knobs,
            phase: Phase::Off,
            baud: 115_200,
            switch: None,
            rx: Receiver::controller(),
            log: Vec::new(),
            patch: Vec::new(),
            patch_done: false,
            nvm: Vec::new(),
            nvm_segments: 0,
            ibs: false,
            rx_awake: false,
            tx: ChipTx::Asleep,
            held: Vec::new(),
            out: VecDeque::new(),
            ibs_counts: ChipIbs::default(),
            unheard: 0,
            lost: 0,
            framing_errors: 0,
            confused: false,
            baud_heard: None,
            baud_reply_dropped: false,
            junk_due: false,
            switched: false,
        }
    }

    pub fn powered(&self) -> bool {
        self.phase != Phase::Off
    }

    pub fn baud(&self) -> u32 {
        self.baud
    }

    pub fn ibs_active(&self) -> bool {
        self.ibs
    }

    /// Commands the chip heard, in order.
    pub fn commands(&self) -> impl Iterator<Item = (u16, &[u8], bool)> {
        self.log.iter().filter_map(|r| match r {
            Record::Command { opcode, params, replied } => Some((*opcode, params.as_slice(), *replied)),
            _ => None,
        })
    }

    fn power_off(&mut self) {
        let knobs = self.knobs.clone();
        let log = core::mem::take(&mut self.log);
        let (unheard, lost) = (self.unheard, self.lost);
        *self = Self::new(knobs);
        self.log = log;
        self.unheard = unheard;
        self.lost = lost;
    }

    fn send_at(&mut self, at: u64, baud: u32, bytes: &[u8]) {
        let at = self.out.back().map_or(at, |&(last, _, _)| at.max(last));
        self.out.extend(bytes.iter().map(|&b| (at, baud, b)));
    }

    /// Send a packet (with its type byte), behind a wake when in-band sleep is on.
    fn send_packet(&mut self, now: u64, frame: &[u8]) {
        let at = now + self.knobs.reply_us;
        if !self.ibs {
            self.send_at(at, self.baud, frame);
            return;
        }
        match self.tx {
            ChipTx::Awake { .. } => {
                self.send_at(at, self.baud, frame);
                self.tx = ChipTx::Awake { last: at };
            }
            ChipTx::Asleep => {
                self.send_at(at, self.baud, &[h4::IBS_WAKE]);
                self.ibs_counts.sent_wakes += 1;
                self.tx = ChipTx::Waking { retransmit_at: at + WAKE_RETRANSMIT_MS * 1000 };
                self.held.extend_from_slice(frame);
            }
            ChipTx::Waking { .. } => self.held.extend_from_slice(frame),
        }
    }

    fn send_event(&mut self, now: u64, code: u8, params: &[u8]) {
        let mut f = Vec::with_capacity(3 + params.len());
        f.extend_from_slice(&[h4::EVENT, code, params.len() as u8]);
        f.extend_from_slice(params);
        self.send_packet(now, &f);
    }

    fn command_complete(&mut self, now: u64, opcode: u16) {
        self.send_packet(now, &cc_frame(opcode));
    }

    /// A vendor event answering a vendor command: junk first once switched, a Command Complete
    /// after it with [`Knobs::vendor_cc`].
    fn vendor_reply(&mut self, now: u64, params: &[u8]) {
        if self.switched && !self.knobs.junk_before_replies.is_empty() {
            let junk = self.knobs.junk_before_replies.clone();
            self.send_at(now + self.knobs.reply_us, self.baud, &junk);
        }
        self.send_event(now, HCI_EV_VENDOR, params);
        if self.knobs.vendor_cc {
            self.command_complete(now + self.wire_us(3 + params.len()), EDL_PATCH_CMD_OPCODE);
        }
    }

    /// Time `bytes` take on the wire at the chip's rate, ten bits each: a packet sent after
    /// another leaves when that one has.
    fn wire_us(&self, bytes: usize) -> u64 {
        (bytes as u64 * 10_000_000).div_ceil(u64::from(self.baud))
    }

    /// [`Knobs::line_change_junk`], once, at the host's first line change after the version.
    pub fn take_line_change_junk(&mut self) -> Vec<u8> {
        if !self.junk_due {
            return Vec::new();
        }
        self.junk_due = false;
        self.knobs.line_change_junk.clone()
    }

    /// Bytes from the host at `now` (microseconds) on `line`.
    pub fn hear(&mut self, now: u64, bytes: &[u8], line: Line) {
        for &b in bytes {
            self.hear_byte(now, b, line);
        }
    }

    fn hear_byte(&mut self, now: u64, b: u8, line: Line) {
        self.tick(now);
        if line.baud() == 2400 {
            if b == POWER_OFF_PULSE {
                self.log.push(Record::Pulse { byte: b, baud: 2400, flow: line.flow() });
                self.power_off();
            } else {
                self.unheard += 1;
            }
            return;
        }
        match self.phase {
            Phase::Off => {
                if b == POWER_ON_PULSE && line.baud() == 115_200 {
                    self.log.push(Record::Pulse { byte: b, baud: 115_200, flow: line.flow() });
                    if self.knobs.boots && !line.flow() {
                        self.phase = Phase::Booting { ready_at: now + self.knobs.boot_ms * 1000 };
                    }
                } else {
                    self.unheard += 1;
                }
            }
            Phase::Booting { .. } => self.unheard += 1,
            Phase::Ready => {
                if line.baud() != self.baud || self.confused {
                    self.unheard += 1;
                    return;
                }
                let mut item = self.rx.push(b);
                while let Some(i) = item {
                    match i {
                        Item::Ibs(ibs) => self.host_ibs(now, ibs),
                        Item::Packet(kind) => {
                            let packet = self.rx.packet().to_vec();
                            if self.ibs && !self.rx_awake {
                                self.log.push(Record::DroppedAsleep(packet));
                            } else if kind == PacketType::Command {
                                self.command(now, &packet);
                            } else {
                                self.log.push(Record::Acl(packet));
                            }
                        }
                    }
                    item = self.rx.next_item();
                }
                self.framing_errors = self.rx.drops();
            }
        }
    }

    fn host_ibs(&mut self, now: u64, b: IbsByte) {
        if !self.ibs {
            self.unheard += 1;
            return;
        }
        match b {
            IbsByte::Wake => {
                self.ibs_counts.received_wakes += 1;
                if self.knobs.ignore_wakes > 0 {
                    self.knobs.ignore_wakes -= 1;
                    self.ibs_counts.ignored_wakes += 1;
                    return;
                }
                self.rx_awake = true;
                self.ibs_counts.sent_wake_acks += 1;
                self.send_at(now, self.baud, &[h4::IBS_WAKE_ACK]);
            }
            IbsByte::Sleep => {
                self.ibs_counts.received_sleeps += 1;
                self.rx_awake = false;
            }
            IbsByte::WakeAck => {
                self.ibs_counts.received_wake_acks += 1;
                if let ChipTx::Waking { .. } = self.tx {
                    let held = core::mem::take(&mut self.held);
                    self.send_at(now, self.baud, &held);
                    self.tx = ChipTx::Awake { last: now };
                }
            }
        }
    }

    fn command(&mut self, now: u64, packet: &[u8]) {
        let opcode = u16::from_le_bytes([packet[0], packet[1]]);
        let params = &packet[3..];
        let mut replied = true;
        match opcode {
            EDL_PATCH_CMD_OPCODE if params == [EDL_PATCH_VER_REQ_CMD] => {
                let reply = self.knobs.version_reply.clone().unwrap_or_else(|| self.knobs.version.encode().to_vec());
                match self.knobs.version_cc_cut {
                    Some(n) => {
                        self.send_event(now, HCI_EV_VENDOR, &reply);
                        let cc = cc_frame(EDL_PATCH_CMD_OPCODE);
                        // Already out when the host drops RTS: btcheck printed the version and
                        // checked both files in between.
                        self.send_at(now + self.knobs.reply_us, self.baud, &cc[..n.min(cc.len())]);
                    }
                    None => self.vendor_reply(now, &reply),
                }
                self.junk_due = !self.knobs.line_change_junk.is_empty();
            }
            EDL_PATCH_CMD_OPCODE if params.first() == Some(&EDL_PATCH_TLV_REQ_CMD) => {
                replied = self.segment(now, params);
            }
            SET_BAUDRATE_OPCODE if params.len() == 1 => match baud_for_index(params[0]) {
                Some(rate) => {
                    let mut reply = Vec::new();
                    reply.extend_from_slice(&self.knobs.junk_before_replies);
                    reply.extend_from_slice(&[h4::EVENT, HCI_EV_VENDOR, self.knobs.baud_reply.len() as u8]);
                    reply.extend_from_slice(&self.knobs.baud_reply);
                    if let Some(opcode) = self.knobs.baud_reply_cc {
                        reply.extend_from_slice(&cc_frame(opcode));
                    }
                    let switch_at = now + self.knobs.baud_switch_us;
                    if self.knobs.baud_reply_at_old_speed {
                        self.send_at(now + self.knobs.baud_reply_us, self.baud, &reply);
                    } else {
                        self.send_at(switch_at.max(now + self.knobs.baud_reply_us), rate, &reply);
                    }
                    self.switch = Some((switch_at, rate));
                    self.switched = true;
                    self.baud_heard = Some(now);
                    self.tick(now);
                }
                None => replied = false,
            },
            HCI_OP_RESET => {
                // A later reset (the host stack's own, after start-up) leaves in-band sleep as
                // it is: on the phone bt-host's start-up was answered after its HCI_Reset
                // (bt-stage3-boot-10).
                if !self.ibs {
                    self.ibs = true;
                    self.rx_awake = false;
                    self.tx = ChipTx::Asleep;
                }
                self.command_complete(now, opcode);
            }
            _ => match self.knobs.hci.map(|script| script(opcode, params)).filter(|events| !events.is_empty()) {
                Some(events) => {
                    for (code, params) in events {
                        self.send_event(now, code, &params);
                    }
                }
                None => self.command_complete(now, opcode),
            },
        }
        self.log.push(Record::Command { opcode, params: params.to_vec(), replied });
    }

    fn segment(&mut self, now: u64, params: &[u8]) -> bool {
        let len = usize::from(params[1]);
        let data = &params[2..];
        if data.len() != len || len > 243 {
            self.confused = true;
            return false;
        }
        let (reply, result) = if !self.patch_done {
            self.patch.extend_from_slice(data);
            let expected = (self.patch.len() >= 4).then(|| (crate::le32(&self.patch, 0) >> 8) as usize + 4);
            let mode = self.patch.get(14).copied().unwrap_or(0);
            let last = expected.is_some_and(|n| self.patch.len() >= n);
            self.patch_done = last;
            (
                last || !matches!(mode, QCA_SKIP_EVT_VSE | QCA_SKIP_EVT_VSE_CC),
                if last { self.knobs.patch_result } else { 0 },
            )
        } else {
            self.nvm.extend_from_slice(data);
            let index = self.nvm_segments;
            self.nvm_segments += 1;
            let result = match self.knobs.nvm_result {
                Some((i, r)) if i == index => r,
                _ => 0,
            };
            (true, result)
        };
        if reply {
            self.vendor_reply(now, &[0x00, 0x04, result]);
        }
        reply
    }

    /// Timers, booting and the baud command's rate change.
    pub fn tick(&mut self, now: u64) {
        if let Phase::Booting { ready_at } = self.phase
            && now >= ready_at
        {
            self.phase = Phase::Ready;
            self.baud = 115_200;
        }
        if let Some((at, rate)) = self.switch
            && now >= at
        {
            self.baud = rate;
            self.switch = None;
        }
        if !self.ibs {
            return;
        }
        match self.tx {
            ChipTx::Waking { retransmit_at } if now >= retransmit_at => {
                self.ibs_counts.sent_wakes += 1;
                self.send_at(now, self.baud, &[h4::IBS_WAKE]);
                self.tx = ChipTx::Waking { retransmit_at: now + WAKE_RETRANSMIT_MS * 1000 };
            }
            ChipTx::Awake { last } if now >= last + CONTROLLER_TX_IDLE_MS * 1000 => {
                self.ibs_counts.sent_sleeps += 1;
                self.send_at(now, self.baud, &[h4::IBS_SLEEP]);
                self.tx = ChipTx::Asleep;
            }
            _ => {}
        }
    }

    /// Next time the chip has something to do. Output held for the host's RTS is not an event.
    pub fn next_event(&self, host_rts_ready: bool) -> Option<u64> {
        let clear = host_rts_ready || self.knobs.ignores_host_rts;
        let mut t = self.out.front().filter(|_| clear).map(|&(at, _, _)| at);
        let mut take = |v: u64| t = Some(t.map_or(v, |t| t.min(v)));
        if let Phase::Booting { ready_at } = self.phase {
            take(ready_at);
        }
        if self.ibs {
            match self.tx {
                ChipTx::Waking { retransmit_at } => take(retransmit_at),
                ChipTx::Awake { last } => take(last + CONTROLLER_TX_IDLE_MS * 1000),
                ChipTx::Asleep => {}
            }
        }
        t
    }

    /// Bytes waiting to leave the chip, including those held for the host's RTS.
    pub fn waiting(&self) -> usize {
        self.out.len()
    }

    /// Bytes due by `now` go to `rx` if the host listens at their rate. Nothing leaves while
    /// `host_rts_ready` is false (hardware flow control: the host's RTS is the chip's CTS),
    /// unless [`Knobs::ignores_host_rts`].
    pub fn deliver(&mut self, now: u64, line: Line, host_rts_ready: bool, rx: &mut VecDeque<u8>) {
        self.tick(now);
        let clear = host_rts_ready || self.knobs.ignores_host_rts;
        if let Some(heard) = self.baud_heard {
            if clear {
                self.baud_heard = None;
            } else if self.knobs.baud_reply_hold_limit_us.is_some_and(|limit| now > heard + limit) {
                self.baud_heard = None;
                self.baud_reply_dropped = true;
                self.confused = true;
                self.out.clear();
            }
        }
        while let Some(&(at, baud, b)) = self.out.front() {
            if at > now || !clear {
                break;
            }
            self.out.pop_front();
            if baud == line.baud() { rx.push_back(b) } else { self.lost += 1 }
        }
    }
}

/// A UART with the fake chip on the other end and a simulated clock in microseconds.
pub struct FakePort {
    pub chip: FakeChip,
    now: u64,
    line: Line,
    /// End of the last queued byte, in nanoseconds.
    tx_busy_ns: u64,
    /// Bytes on the wire to the chip: arrival time (microseconds), line they were sent on.
    wire: VecDeque<(u64, Line, u8)>,
    rx: VecDeque<u8>,
    /// Most bytes one send takes.
    pub max_send: usize,
    pub lines: Vec<(u64, Line)>,
    /// Line changes made while the transmitter was busy.
    pub busy_line_changes: u32,
    /// Every byte the host sent, with the time and line.
    pub sent: Vec<(u64, Line, u8)>,
    /// The host's RTS is never ready, whatever the line state: the engine as bt-stage3-5 ran
    /// it, with the read started without `UART_PARAM_RFR_OPEN`.
    pub rts_never_ready: bool,
    /// Each receive that returned bytes: time, line, count.
    pub received: Vec<(u64, Line, usize)>,
    /// Every byte the host received, in order.
    pub got: Vec<u8>,
}

impl FakePort {
    pub fn new(knobs: Knobs) -> Self {
        Self {
            chip: FakeChip::new(knobs),
            now: 0,
            line: Line::Init115200Flow,
            tx_busy_ns: 0,
            wire: VecDeque::new(),
            rx: VecDeque::new(),
            max_send: 256,
            lines: Vec::new(),
            busy_line_changes: 0,
            sent: Vec::new(),
            rts_never_ready: false,
            received: Vec::new(),
            got: Vec::new(),
        }
    }

    /// The host's RTS: ready on the flow line states (automatic, with room), held not ready
    /// without flow (`hci_uart_set_flow_control(hu, true)`).
    pub fn rts_ready(&self) -> bool {
        self.line.flow() && !self.rts_never_ready
    }

    pub fn now_us(&self) -> u64 {
        self.now
    }

    pub fn line(&self) -> Line {
        self.line
    }

    fn sync(&mut self) {
        while let Some(&(at, line, b)) = self.wire.front() {
            if at > self.now {
                break;
            }
            self.wire.pop_front();
            self.chip.hear(at, &[b], line);
        }
        self.chip.tick(self.now);
        let rts = self.rts_ready();
        self.chip.deliver(self.now, self.line, rts, &mut self.rx);
    }

    fn cost(&mut self) {
        self.now += 2;
        self.sync();
    }

    /// Advance the clock to `target` microseconds, stopping at each chip event on the way.
    pub fn advance_to_us(&mut self, target: u64) {
        while self.now < target {
            let next = self.next_event().map_or(target, |t| t.clamp(self.now + 1, target));
            self.now = next;
            self.sync();
        }
    }

    /// Next time a byte reaches the chip or the chip does something.
    pub fn next_event(&self) -> Option<u64> {
        let wire = self.wire.front().map(|&(at, _, _)| at);
        match (wire, self.chip.next_event(self.rts_ready())) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn tx_busy(&self) -> bool {
        self.now * 1000 < self.tx_busy_ns
    }

    pub fn advance_to_ms(&mut self, ms: u64) {
        self.advance_to_us(ms * 1000);
    }

    /// Puts bytes in the chip's receive queue as if the controller had sent them: an HCI packet
    /// with its type byte. For a test that drives a session the scripted command answers cannot.
    pub fn inject(&mut self, bytes: &[u8]) {
        self.rx.extend(bytes.iter().copied());
    }

    /// Bytes the host sent on lines at `baud`.
    pub fn sent_at(&self, baud: u32) -> Vec<u8> {
        self.sent.iter().filter(|(_, l, _)| l.baud() == baud).map(|&(_, _, b)| b).collect()
    }
}

impl Port for FakePort {
    type Error = core::convert::Infallible;

    fn send(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
        self.cost();
        let n = bytes.len().min(self.max_send);
        let bytes = &bytes[..n];
        // Ten bits per byte; each byte reaches the chip when its stop bit has left.
        let per_byte_ns = 10_000_000_000 / u64::from(self.line.baud());
        for &b in bytes {
            self.tx_busy_ns = self.tx_busy_ns.max(self.now * 1000) + per_byte_ns;
            self.sent.push((self.now, self.line, b));
            self.wire.push_back((self.tx_busy_ns.div_ceil(1000), self.line, b));
        }
        Ok(n)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        self.cost();
        let n = buf.len().min(self.rx.len());
        for (slot, b) in buf.iter_mut().zip(self.rx.drain(..n)) {
            *slot = b;
        }
        if n > 0 {
            self.received.push((self.now, self.line, n));
            self.got.extend_from_slice(&buf[..n]);
        }
        Ok(n)
    }

    fn set_line(&mut self, line: Line) -> Result<(), Self::Error> {
        self.cost();
        let junk = self.chip.take_line_change_junk();
        self.rx.extend(junk);
        if self.tx_busy() {
            self.busy_line_changes += 1;
            self.chip.confused = true;
        }
        self.line = line;
        self.lines.push((self.now, line));
        Ok(())
    }

    fn tx_empty(&mut self) -> Result<bool, Self::Error> {
        self.cost();
        Ok(!self.tx_busy())
    }

    /// Bytes still queued are dropped; the one leaving now (if any) finishes. Takes no
    /// simulated time, so the start-up's timings are those it had without the flush.
    fn flush_tx(&mut self) -> Result<(), Self::Error> {
        self.sync();
        let per_byte_ns = 10_000_000_000 / u64::from(self.line.baud());
        let now_ns = self.now * 1000;
        if self.tx_busy() {
            let leaving_until = now_ns + (self.tx_busy_ns - now_ns) % per_byte_ns;
            self.wire.retain(|&(at, _, _)| at * 1000 <= leaving_until.div_ceil(1000) * 1000);
            self.tx_busy_ns = leaving_until;
        }
        Ok(())
    }

    fn now_ms(&mut self) -> u64 {
        self.sync();
        self.now / 1000
    }

    fn now_us(&mut self) -> u64 {
        self.sync();
        self.now
    }
}

/// Advance the fake clock towards `t_ms`, stopping early when the chip does something, so the
/// host sees it at the right time.
pub fn wait_until(port: &mut FakePort, t_ms: u64) {
    let now = port.now_us();
    let mut target = t_ms * 1000;
    if let Some(t) = port.next_event() {
        target = target.min(t);
    }
    port.advance_to_us(target.max(now + 1));
}

/// Run a start-up against the fake to the end, supplying the files when asked.
pub fn run<'a>(
    startup: &mut Startup<'a, FakePort>,
    patch: &'a [u8],
    nvm: &'a mut [u8],
) -> Result<Report, Error<core::convert::Infallible>> {
    let mut nvm = Some(nvm);
    for _ in 0..50_000_000u32 {
        match startup.step()? {
            Step::Busy => {}
            Step::Wait(t) => wait_until(startup.port(), t),
            Step::NeedFiles(_) => startup.provide_files(patch, nvm.take().ok_or(Error::Unexpected)?)?,
            Step::Done => return startup.report().ok_or(Error::Unexpected),
        }
    }
    panic!("start-up did not finish");
}

/// Poll a link until `until_ms`, advancing the fake clock; returns the packets received.
pub fn pump(link: &mut crate::link::Link<FakePort>, until_ms: u64) -> Vec<(PacketType, Vec<u8>)> {
    let mut got = Vec::new();
    loop {
        while let Some(p) = link.poll().expect("fake port") {
            got.push((p.kind, p.bytes.to_vec()));
        }
        let now = link.port().now_us();
        if now >= until_ms * 1000 {
            return got;
        }
        let mut next = until_ms * 1000;
        if let Some(t) = link.port().next_event() {
            next = next.min(t);
        }
        if let Some(t) = link.deadline() {
            next = next.min(t * 1000);
        }
        link.port().advance_to_us(next.max(now + 1));
    }
}

/// `04 0e 04 01 lo hi 00`: Command Complete, one credit, status 0.
fn cc_frame(opcode: u16) -> [u8; 7] {
    let [lo, hi] = opcode.to_le_bytes();
    [h4::EVENT, HCI_EV_CMD_COMPLETE, 4, 1, lo, hi, 0]
}

/// Body byte `i` of a synthetic patch.
pub fn patch_body_byte(i: usize) -> u8 {
    (i.wrapping_mul(31).wrapping_add(7)) as u8
}

/// A type 1 TLV patch with the `btqca.h` header and `body_len` pattern bytes.
pub fn patch_file(body_len: usize, download_mode: u8, product: u16, rom: u16, patch_version: u16) -> Vec<u8> {
    let length = 24 + body_len;
    let mut f = Vec::with_capacity(4 + length);
    f.extend_from_slice(&(1 | (length as u32) << 8).to_le_bytes());
    f.extend_from_slice(&((4 + length) as u32).to_le_bytes()); // total_size
    f.extend_from_slice(&(body_len as u32).to_le_bytes()); // data_length
    f.extend_from_slice(&[2, 3, download_mode, 0]); // format_version, signature, mode, reserved1
    f.extend_from_slice(&product.to_le_bytes());
    f.extend_from_slice(&rom.to_le_bytes());
    f.extend_from_slice(&patch_version.to_le_bytes());
    f.extend_from_slice(&0u16.to_le_bytes()); // reserved2
    f.extend_from_slice(&0x0001_2345u32.to_le_bytes()); // entry
    f.extend((0..body_len).map(patch_body_byte));
    f
}

/// A type 2 NVM tag set.
pub fn nvm_file(tags: &[(u16, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (id, data) in tags {
        body.extend_from_slice(&id.to_le_bytes());
        body.extend_from_slice(&(data.len() as u16).to_le_bytes());
        body.extend_from_slice(&[0; 8]); // reserve1, reserve2
        body.extend_from_slice(data);
    }
    let mut f = Vec::with_capacity(4 + body.len());
    f.extend_from_slice(&(2 | (body.len() as u32) << 8).to_le_bytes());
    f.extend_from_slice(&body);
    f
}

/// An NVM file inside an enclosing type 4 header.
pub fn nvm_sets(inner: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(4 + inner.len());
    f.extend_from_slice(&(4 | (inner.len() as u32) << 8).to_le_bytes());
    f.extend_from_slice(inner);
    f
}

/// Default address tag used by the synthetic files.
pub const SYNTHETIC_BD_ADDR: [u8; 6] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];

/// An NVM file needing all three edits: tag 17 `02 01 00 20`, tag 27 `00`.
pub fn nvm_unset() -> Vec<u8> {
    nvm_file(&[
        (EDL_TAG_ID_BD_ADDR, &SYNTHETIC_BD_ADDR),
        (17, &[0x02, 0x01, 0x00, 0x20]),
        (40, &[1, 2, 3, 4, 5]),
        (27, &[0x00]),
        (60, &[]),
    ])
}

/// An NVM file with all three settings already as Linux sets them (as in `crnv21.bin`):
/// tag 17 `82 01 11`, tag 27 `01`.
pub fn nvm_set() -> Vec<u8> {
    nvm_file(&[(EDL_TAG_ID_BD_ADDR, &SYNTHETIC_BD_ADDR), (17, &[0x82, 0x01, 0x11]), (27, &[0x01])])
}
