//! WCN3990 start-up and shutdown as step state machines.
//!
//! Start-up follows `qca_setup` for WCN3990 in Linux v6.12:
//!
//! 1. `qca_regulator_init`: 2400 baud, flow off, `0xC0` (into boot state), wait until sent, flow
//!    on, settle; 115200 baud, flow off, `0xFC` (power on), wait until sent, flow on, 100 ms;
//!    reopen the port with flow on (`qca_port_reopen`). Received bytes up to here are discarded.
//!    `qca_send_power_pulse` turns flow control back on (RTS asserted) as soon as each pulse has
//!    left (`hci_qca.c:1408-1409`); with no 2400-with-flow line state, Dross uses 115200 with
//!    flow for both settles (no byte is sent during them).
//! 2. `qca_read_soc_version`: vendor command `0xFC00` `[0x19]`, answered by a vendor event.
//!    The controller follows it with a Command Complete for `0xFC00`; Dross waits up to
//!    [`VERSION_CC_WAIT_MS`] for it before the baud switch drops RTS (Linux moves on at once).
//! 3. The caller supplies the files named after the ROM version (`qca_uart_setup` names).
//! 4. `qca_set_speed(QCA_OPER_SPEED)`: flow off (RTS not ready), `01 48 FC 01 11`, wait until
//!    sent, 1-10 ms ([`Config::baud_settle_us`], default 2 ms), 3.2 Mbaud, flow on, then up to
//!    100 ms for the controller's vendor event at the new speed. Linux sets
//!    `QCA_DROP_VENDOR_EVENT` before the command goes and its receive path runs throughout, so
//!    every event from the command on is dropped and the first vendor event ends the wait, even
//!    one that arrives before the host has changed rate (`hci_qca.c:1499-1503`, `:1197-1215`,
//!    `:1536-1545`). Dross reads the port during the settle too, for the same reason. Before the
//!    command it drops whatever is left of earlier answers, an unfinished event included: that
//!    is what lost the reply on the phone (bt-stage3-9; [`Receiver`](crate::h4::Receiver) skips
//!    the junk around it). Command Completes in the window (the phone sent one for opcode 0x0000
//!    after its reply) are dropped like every other event.
//! 5. `qca_uart_setup`: the patch in segments (`qca_download_firmware`), 10 ms, the NVM file in
//!    segments, every one answered, then `HCI_Reset`.
//!
//! In-band sleep is off during start-up (`QCA_IBS_DISABLED`) and switched on when it succeeds.
//!
//! Where Dross differs from Linux it says so: transmitter-empty waits that time out are errors
//! (Linux carries on), the patch header is checked against the controller and the expected
//! product (Linux only logs it), a segment reply with a non-zero result is an error (Linux logs
//! it), a vendor event of another type while a segment answer is awaited is dropped (Linux takes
//! any vendor event as the answer and fails on its type, `btqca.c:475-495`), and both files are
//! checked before the baud switch (Linux checks each just before its download). The receiver
//! runs with start-up rules until HCI_Reset is answered ([`Link::set_strict`]). Linux's three
//! power-on retries are the caller's choice.

use crate::h4::PacketType;
use crate::link::{Link, LinkError};
use crate::port::{Line, Port};
use crate::tlv::{self, NvmEdits, PatchExpect, PatchHeader, Segment, Segments, TlvError};
use crate::vendor::{
    self, EDL_PATCH_CMD_OPCODE, EDL_PATCH_VER_REQ_CMD, FileNames, HCI_EV_CMD_COMPLETE, HCI_EV_CMD_STATUS,
    HCI_EV_VENDOR, HCI_OP_RESET, MAX_SIZE_PER_TLV_SEGMENT, POWER_OFF_PULSE, POWER_ON_PULSE, QCA_BAUDRATE_3200000,
    QCA_PRE_SHUTDOWN_CMD, ReplyError, SocVersion,
};

/// `CMD_TRANS_TIMEOUT_MS`: bound on `serdev_device_wait_until_sent`.
pub const TX_EMPTY_TIMEOUT_MS: u64 = 100;
/// After the power-on pulse (`msleep(100)`).
pub const POWER_ON_SETTLE_MS: u64 = 100;
/// After the power-off pulse: Linux `usleep_range(1000, 10000)`; Dross takes the upper end.
pub const POWER_OFF_SETTLE_MS: u64 = 10;
/// Default wait, in microseconds, after the baud command has left, with RTS held not ready:
/// Linux `usleep_range(1000, 10000)` (`qca_set_baudrate`, hci_qca.c:1351-1365), then two
/// `set_termios` before RTS is ready again (`host_set_baudrate`, then flow on: :1515, :1526).
/// On the phone 2 ms brought the reply at 3.2 Mbaud as soon as RTS was ready (2.8 ms from the
/// send, results/oneplus-6/bluetooth-20261112/bt-stage3-boot-9-wait2000), and 10 ms brought
/// nothing at either rate (10.8 ms, bt-stage3-boot-9; also bt-stage3-boot-8), so the wait is
/// 2 ms, inside Linux's range. (An idle Linux waits close to 10 ms: an hrtimer range sleep is
/// programmed for its upper end, kernel/time/timer.c:2802-2814, hrtimer.c:527, :1752.)
pub const BAUD_SETTLE_US: u64 = 2_000;
/// After the version reply, how long to wait for the Command Complete the controller sends
/// behind it, before the baud switch drops RTS. 7 bytes take 0.6 ms at 115200; on the phone the
/// start-up dropped RTS while that event was arriving and kept its first bytes as an unfinished
/// event (bt-stage3-boot-9-wait2000). Not in Linux.
pub const VERSION_CC_WAIT_MS: u64 = 10;
/// The range Linux's `usleep_range(1000, 10000)` allows.
pub const BAUD_SETTLE_RANGE_US: core::ops::RangeInclusive<u64> = 1_000..=10_000;
/// `wait_for_completion_timeout(&qca->drop_ev_comp, msecs_to_jiffies(100))`.
pub const BAUD_REPLY_TIMEOUT_MS: u64 = 100;
/// `msleep(10)` between patch and NVM.
pub const NVM_PAUSE_MS: u64 = 10;
/// After the pre-shutdown command: Linux `usleep_range(8000, 10000)`.
pub const PRE_SHUTDOWN_SETTLE_MS: u64 = 10;
/// `HCI_INIT_TIMEOUT`: Linux's bound on each synchronous command.
pub const HCI_INIT_TIMEOUT_MS: u64 = 10_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// Bound on each reply to a command. Linux: [`HCI_INIT_TIMEOUT_MS`].
    pub reply_timeout_ms: u64,
    /// Product id the patch header must carry. `crbtfw21.tlv` from the enchilada OTA has 0x000a.
    pub patch_product: u16,
    /// Patch version the patch header must carry, if any.
    pub patch_version: Option<u16>,
    /// Wait after the baud command has left, in microseconds, within
    /// [`BAUD_SETTLE_RANGE_US`]. Default [`BAUD_SETTLE_US`].
    pub baud_settle_us: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            reply_timeout_ms: HCI_INIT_TIMEOUT_MS,
            patch_product: 0x000a,
            patch_version: None,
            baud_settle_us: BAUD_SETTLE_US,
        }
    }
}

/// Where a start-up or shutdown failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    PowerOff,
    PowerOn,
    Version,
    Files,
    Baud,
    Patch,
    Nvm,
    Reset,
    PreShutdown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error<E> {
    Port(E),
    /// The transmitter did not empty within [`TX_EMPTY_TIMEOUT_MS`].
    TxStuck(Stage),
    /// No answer within the stage's bound.
    Timeout(Stage),
    Version(ReplyError),
    Patch(TlvError),
    Nvm(TlvError),
    Segment {
        stage: Stage,
        index: usize,
        error: ReplyError,
    },
    /// Command Status with a failure for the command being waited on.
    CommandStatus {
        opcode: u16,
        status: u8,
    },
    ResetStatus(u8),
    /// Files supplied when the start-up was not asking for them.
    Unexpected,
    /// [`Config::baud_settle_us`] outside [`BAUD_SETTLE_RANGE_US`].
    Config,
    /// A queue or frame error from the link; does not happen with the sizes used here.
    Link(Stage),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// More to do now.
    Busy,
    /// Nothing to do before this time (milliseconds); stepping earlier is harmless.
    Wait(u64),
    /// Supply these files with [`Startup::provide_files`].
    NeedFiles(FileNames),
    Done,
}

/// Milliseconds from the first step to the end of each stage.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Timings {
    pub power_on: u64,
    pub version: u64,
    pub baud: u64,
    pub patch: u64,
    pub nvm: u64,
    pub reset: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Report {
    pub version: SocVersion,
    pub names: FileNames,
    pub patch: PatchHeader,
    pub nvm: NvmEdits,
    pub patch_segments: u32,
    pub patch_replies: u32,
    pub nvm_segments: u32,
    /// Events that were not the awaited answer, including the baud reply.
    pub events_dropped: u32,
    /// Bytes of an unfinished event dropped before the baud command.
    pub stale_bytes: usize,
    /// Bytes the receiver skipped as junk during start-up, `stale_bytes` included, and how many
    /// times it skipped.
    pub skipped: u64,
    pub skips: u32,
    pub timings: Timings,
}

struct Event {
    code: u8,
    len: usize,
    params: [u8; 255],
}

impl Event {
    fn params(&self) -> &[u8] {
        &self.params[..self.len]
    }

    /// Command Status or Command Complete for `opcode`: its status, if it carries one.
    fn status_for(&self, opcode: u16) -> Option<u8> {
        let p = self.params();
        match self.code {
            HCI_EV_CMD_STATUS if p.len() >= 4 && u16::from_le_bytes([p[2], p[3]]) == opcode => Some(p[0]),
            HCI_EV_CMD_COMPLETE if p.len() >= 4 && u16::from_le_bytes([p[1], p[2]]) == opcode => Some(p[3]),
            _ => None,
        }
    }
}

fn link_err<E>(stage: Stage) -> impl Fn(LinkError<E>) -> Error<E> {
    move |e| match e {
        LinkError::Port(e) => Error::Port(e),
        LinkError::QueueFull | LinkError::Frame(_) => Error::Link(stage),
    }
}

/// Next event from the link; other packets are dropped.
fn next_event<P: Port>(link: &mut Link<P>, stage: Stage) -> Result<Option<Event>, Error<P::Error>> {
    let Some(p) = link.poll().map_err(link_err(stage))? else { return Ok(None) };
    if p.kind != PacketType::Event || p.bytes.len() < 2 {
        return Ok(None);
    }
    let mut e = Event { code: p.bytes[0], len: p.bytes.len() - 2, params: [0; 255] };
    e.params[..e.len].copy_from_slice(&p.bytes[2..]);
    Ok(Some(e))
}

/// Queue empty and last bit sent; an error after the bound.
fn drained<P: Port>(link: &mut Link<P>, stage: Stage, now: u64, deadline: u64) -> Result<bool, Error<P::Error>> {
    link.transmit().map_err(link_err(stage))?;
    if link.idle() && link.port().tx_empty().map_err(Error::Port)? {
        return Ok(true);
    }
    if now >= deadline { Err(Error::TxStuck(stage)) } else { Ok(false) }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Begin,
    OffDrain { deadline: u64 },
    OffSettle { until: u64 },
    OnDrain { deadline: u64 },
    OnSettle { until: u64 },
    Version { deadline: u64 },
    Files,
    VersionTail { until: u64 },
    BaudStart,
    BaudDrain { deadline: u64 },
    BaudSettle { until_us: u64 },
    BaudReply { deadline: u64 },
    Patch,
    NvmPause { until: u64 },
    Nvm,
    Reset { deadline: u64 },
    Done,
    Failed,
}

pub struct Startup<'a, P> {
    link: Link<P>,
    config: Config,
    state: State,
    start: Option<u64>,
    version: Option<SocVersion>,
    patch: Option<(&'a [u8], PatchHeader)>,
    nvm: Option<(&'a [u8], NvmEdits)>,
    segments: Option<Segments<'a>>,
    pending: Option<Segment<'a>>,
    awaiting: Option<(usize, u64)>,
    counts: [u32; 3],
    events_dropped: u32,
    /// A vendor event came between the baud command and the host's line change.
    baud_answered_early: bool,
    /// When the version reply came (milliseconds).
    version_at: u64,
    stale_bytes: usize,
    timings: Timings,
}

impl<'a, P: Port> Startup<'a, P> {
    pub fn new(port: P, config: Config) -> Self {
        let mut link = Link::new(port);
        link.set_strict(true);
        Self {
            link,
            config,
            state: State::Begin,
            start: None,
            version: None,
            patch: None,
            nvm: None,
            segments: None,
            pending: None,
            awaiting: None,
            counts: [0; 3],
            events_dropped: 0,
            baud_answered_early: false,
            version_at: 0,
            stale_bytes: 0,
            timings: Timings::default(),
        }
    }

    pub fn port(&mut self) -> &mut P {
        self.link.port()
    }

    pub fn link(&self) -> &Link<P> {
        &self.link
    }

    /// The link, with in-band sleep on after a successful start-up.
    pub fn into_link(self) -> Link<P> {
        self.link
    }

    pub fn version(&self) -> Option<SocVersion> {
        self.version
    }

    /// The baud command's answer came before the host changed rate (held RTS notwithstanding).
    pub fn baud_answered_early(&self) -> bool {
        self.baud_answered_early
    }

    pub fn report(&self) -> Option<Report> {
        if self.state != State::Done {
            return None;
        }
        let (_, patch) = self.patch?;
        let (_, nvm) = self.nvm?;
        let version = self.version?;
        Some(Report {
            version,
            names: version.file_names(),
            patch,
            nvm,
            patch_segments: self.counts[0],
            patch_replies: self.counts[1],
            nvm_segments: self.counts[2],
            events_dropped: self.events_dropped,
            stale_bytes: self.stale_bytes,
            skipped: self.link.stats().skipped,
            skips: self.link.stats().framing_errors,
            timings: self.timings,
        })
    }

    /// Bytes of an unfinished event dropped before the baud command.
    pub fn stale_bytes(&self) -> usize {
        self.stale_bytes
    }

    /// Supply the files named by [`Step::NeedFiles`]. The patch is checked against the
    /// controller; the NVM file is checked and edited in place, as Linux edits its copy.
    pub fn provide_files(&mut self, patch: &'a [u8], nvm: &'a mut [u8]) -> Result<(), Error<P::Error>> {
        let (State::Files, Some(v)) = (self.state, self.version) else { return Err(Error::Unexpected) };
        let expect = PatchExpect {
            product_id: self.config.patch_product,
            rom_build: v.rom_ver,
            patch_version: self.config.patch_version,
        };
        if !BAUD_SETTLE_RANGE_US.contains(&self.config.baud_settle_us) {
            self.state = State::Failed;
            return Err(Error::Config);
        }
        let header = tlv::check_patch(patch, &expect).map_err(|e| {
            self.state = State::Failed;
            Error::Patch(e)
        })?;
        let edits = tlv::edit_nvm(nvm, QCA_BAUDRATE_3200000).map_err(|e| {
            self.state = State::Failed;
            Error::Nvm(e)
        })?;
        self.patch = Some((patch, header));
        self.nvm = Some((nvm, edits));
        self.state = State::VersionTail { until: self.version_at + VERSION_CC_WAIT_MS };
        Ok(())
    }

    pub fn step(&mut self) -> Result<Step, Error<P::Error>> {
        if self.state == State::Failed {
            return Err(Error::Unexpected);
        }
        let r = self.advance();
        if r.is_err() {
            self.state = State::Failed;
        }
        r
    }

    fn set_line(&mut self, line: Line) -> Result<(), Error<P::Error>> {
        self.link.port().set_line(line).map_err(Error::Port)
    }

    /// `qca_send_power_pulse`: flush the port first (`serdev_device_write_flush`), so a transmit
    /// left unfinished never holds up the line change.
    fn pulse_line(&mut self, line: Line) -> Result<(), Error<P::Error>> {
        self.link.port().flush_tx().map_err(Error::Port)?;
        self.set_line(line)
    }

    fn elapsed(&self, now: u64) -> u64 {
        now - self.start.unwrap_or(now)
    }

    fn wait(&self, until: u64) -> Step {
        Step::Wait(self.link.deadline().map_or(until, |d| d.min(until)))
    }

    /// `qca_recv_event` with `QCA_DROP_VENDOR_EVENT` set, between the baud command and the line
    /// change: every event is dropped, Command Completes included; a vendor event completes the
    /// wait (hci_qca.c:1197-1215).
    fn baud_listen(&mut self) -> Result<(), Error<P::Error>> {
        while let Some(e) = next_event(&mut self.link, Stage::Baud)? {
            self.events_dropped += 1;
            if e.code == HCI_EV_VENDOR {
                self.baud_answered_early = true;
            }
        }
        Ok(())
    }

    fn start_patch(&mut self, now: u64) -> Result<Step, Error<P::Error>> {
        self.timings.baud = self.elapsed(now);
        let (patch, header) = self.patch.ok_or(Error::Unexpected)?;
        self.segments = Some(tlv::segments(patch, header.download_mode));
        self.state = State::Patch;
        Ok(Step::Busy)
    }

    fn advance(&mut self) -> Result<Step, Error<P::Error>> {
        let now = self.link.port().now_ms();
        self.start.get_or_insert(now);
        let timeout = self.config.reply_timeout_ms;
        match self.state {
            State::Begin => {
                self.pulse_line(Line::Boot2400NoFlow)?;
                self.link.send_raw(&[POWER_OFF_PULSE]).map_err(link_err(Stage::PowerOff))?;
                self.state = State::OffDrain { deadline: now + TX_EMPTY_TIMEOUT_MS };
                Ok(Step::Busy)
            }
            State::OffDrain { deadline } => {
                if !drained(&mut self.link, Stage::PowerOff, now, deadline)? {
                    return Ok(Step::Wait(now + 1));
                }
                // qca_send_power_pulse: hci_uart_set_flow_control(hu, false) once the pulse has left.
                self.set_line(Line::Init115200Flow)?;
                self.state = State::OffSettle { until: now + POWER_OFF_SETTLE_MS };
                Ok(Step::Busy)
            }
            State::OffSettle { until } => {
                if now < until {
                    return Ok(Step::Wait(until));
                }
                self.pulse_line(Line::Init115200NoFlow)?;
                self.link.send_raw(&[POWER_ON_PULSE]).map_err(link_err(Stage::PowerOn))?;
                self.state = State::OnDrain { deadline: now + TX_EMPTY_TIMEOUT_MS };
                Ok(Step::Busy)
            }
            State::OnDrain { deadline } => {
                if !drained(&mut self.link, Stage::PowerOn, now, deadline)? {
                    return Ok(Step::Wait(now + 1));
                }
                // As after the power-off pulse: flow on (RTS asserted) for the 100 ms.
                self.set_line(Line::Init115200Flow)?;
                self.state = State::OnSettle { until: now + POWER_ON_SETTLE_MS };
                Ok(Step::Busy)
            }
            State::OnSettle { until } => {
                if now < until {
                    return Ok(Step::Wait(until));
                }
                // qca_port_reopen: a fresh port, flow control on.
                self.set_line(Line::Init115200Flow)?;
                self.link.discard_input().map_err(link_err(Stage::PowerOn))?;
                self.timings.power_on = self.elapsed(now);
                self.link
                    .send_command(EDL_PATCH_CMD_OPCODE, &[EDL_PATCH_VER_REQ_CMD])
                    .map_err(link_err(Stage::Version))?;
                self.state = State::Version { deadline: now + timeout };
                Ok(Step::Busy)
            }
            State::Version { deadline } => match next_event(&mut self.link, Stage::Version)? {
                Some(e) if e.code == HCI_EV_VENDOR => {
                    let v = SocVersion::parse(e.params()).map_err(Error::Version)?;
                    self.version = Some(v);
                    self.version_at = now;
                    self.timings.version = self.elapsed(now);
                    self.state = State::Files;
                    Ok(Step::NeedFiles(v.file_names()))
                }
                Some(e) => {
                    if let Some(status @ 1..) = e.status_for(EDL_PATCH_CMD_OPCODE) {
                        return Err(Error::CommandStatus { opcode: EDL_PATCH_CMD_OPCODE, status });
                    }
                    self.events_dropped += 1;
                    Ok(Step::Busy)
                }
                None if now >= deadline => Err(Error::Timeout(Stage::Version)),
                None => Ok(self.wait(deadline)),
            },
            State::Files => Ok(Step::NeedFiles(self.version.ok_or(Error::Unexpected)?.file_names())),
            State::VersionTail { until } => match next_event(&mut self.link, Stage::Version)? {
                Some(e) => {
                    self.events_dropped += 1;
                    if e.status_for(EDL_PATCH_CMD_OPCODE).is_some() {
                        self.state = State::BaudStart;
                    }
                    Ok(Step::Busy)
                }
                None if now >= until => {
                    self.state = State::BaudStart;
                    Ok(Step::Busy)
                }
                None => Ok(self.wait(until)),
            },
            State::BaudStart => {
                self.set_line(Line::Init115200NoFlow)?;
                // Nothing before the command can be its answer: read what the line change kept,
                // drop the whole events, then any unfinished one.
                while next_event(&mut self.link, Stage::Baud)?.is_some() {
                    self.events_dropped += 1;
                }
                self.stale_bytes += self.link.drop_partial();
                self.link.send_raw(&vendor::baud_frame(QCA_BAUDRATE_3200000)).map_err(link_err(Stage::Baud))?;
                self.state = State::BaudDrain { deadline: now + TX_EMPTY_TIMEOUT_MS };
                Ok(Step::Busy)
            }
            State::BaudDrain { deadline } => {
                let done = drained(&mut self.link, Stage::Baud, now, deadline)?;
                self.baud_listen()?;
                if !done {
                    return Ok(Step::Wait(now + 1));
                }
                let until_us = self.link.port().now_us() + self.config.baud_settle_us;
                self.state = State::BaudSettle { until_us };
                Ok(Step::Busy)
            }
            State::BaudSettle { until_us } => {
                self.baud_listen()?;
                if self.link.port().now_us() < until_us {
                    // The millisecond it ends in: the caller may step again before it is over.
                    return Ok(Step::Wait(until_us / 1000));
                }
                // host_set_baudrate, then flow control on: one line change here.
                self.set_line(Line::Run3200000Flow)?;
                self.state = State::BaudReply { deadline: now + BAUD_REPLY_TIMEOUT_MS };
                Ok(Step::Busy)
            }
            State::BaudReply { deadline } => {
                if self.baud_answered_early {
                    return self.start_patch(now);
                }
                match next_event(&mut self.link, Stage::Baud)? {
                    Some(e) => {
                        // QCA_DROP_VENDOR_EVENT: every event is dropped; a vendor event ends the wait.
                        self.events_dropped += 1;
                        if e.code == HCI_EV_VENDOR {
                            return self.start_patch(now);
                        }
                        Ok(Step::Busy)
                    }
                    None if now >= deadline => Err(Error::Timeout(Stage::Baud)),
                    None => Ok(self.wait(deadline)),
                }
            }
            State::Patch => {
                if let Some(step) = self.download(now, Stage::Patch)? {
                    return Ok(step);
                }
                self.timings.patch = self.elapsed(now);
                self.state = State::NvmPause { until: now + NVM_PAUSE_MS };
                Ok(Step::Busy)
            }
            State::NvmPause { until } => {
                if now < until {
                    return Ok(Step::Wait(until));
                }
                let (nvm, _) = self.nvm.ok_or(Error::Unexpected)?;
                self.segments = Some(tlv::segments(nvm, 0));
                self.state = State::Nvm;
                Ok(Step::Busy)
            }
            State::Nvm => {
                if let Some(step) = self.download(now, Stage::Nvm)? {
                    return Ok(step);
                }
                self.timings.nvm = self.elapsed(now);
                self.link.send_command(HCI_OP_RESET, &[]).map_err(link_err(Stage::Reset))?;
                self.state = State::Reset { deadline: now + timeout };
                Ok(Step::Busy)
            }
            State::Reset { deadline } => match next_event(&mut self.link, Stage::Reset)? {
                Some(e) => {
                    match (e.code, e.status_for(HCI_OP_RESET)) {
                        (HCI_EV_CMD_COMPLETE, Some(0)) => {
                            self.timings.reset = self.elapsed(now);
                            self.link.set_ibs(true);
                            self.link.set_strict(false);
                            self.state = State::Done;
                            return Ok(Step::Done);
                        }
                        (HCI_EV_CMD_COMPLETE, Some(status)) => return Err(Error::ResetStatus(status)),
                        (HCI_EV_CMD_STATUS, Some(status @ 1..)) => {
                            return Err(Error::CommandStatus { opcode: HCI_OP_RESET, status });
                        }
                        _ => self.events_dropped += 1,
                    }
                    Ok(Step::Busy)
                }
                None if now >= deadline => Err(Error::Timeout(Stage::Reset)),
                None => Ok(self.wait(deadline)),
            },
            State::Done => Ok(Step::Done),
            State::Failed => Err(Error::Unexpected),
        }
    }

    /// One step of a download. `None` when every segment is sent and answered as required.
    fn download(&mut self, now: u64, stage: Stage) -> Result<Option<Step>, Error<P::Error>> {
        let event = next_event(&mut self.link, stage)?;
        if let Some((index, deadline)) = self.awaiting {
            return match event {
                Some(e) if e.code == HCI_EV_VENDOR && !vendor::is_segment_reply(e.params()) => {
                    // A late baud reply, say: Linux would take it as the answer and fail.
                    self.events_dropped += 1;
                    Ok(Some(Step::Busy))
                }
                Some(e) if e.code == HCI_EV_VENDOR => {
                    vendor::parse_segment_reply(e.params()).map_err(|error| Error::Segment { stage, index, error })?;
                    if stage == Stage::Patch {
                        self.counts[1] += 1;
                    }
                    self.awaiting = None;
                    Ok(Some(Step::Busy))
                }
                Some(e) => {
                    if let Some(status @ 1..) = e.status_for(EDL_PATCH_CMD_OPCODE) {
                        return Err(Error::CommandStatus { opcode: EDL_PATCH_CMD_OPCODE, status });
                    }
                    self.events_dropped += 1;
                    Ok(Some(Step::Busy))
                }
                None if now >= deadline => Err(Error::Timeout(stage)),
                None => Ok(Some(self.wait(deadline))),
            };
        }
        if event.is_some() {
            self.events_dropped += 1;
        }
        let segment = match self.pending.take() {
            Some(s) => s,
            None => match self.segments.as_mut().and_then(Iterator::next) {
                Some(s) => s,
                None => return Ok(None),
            },
        };
        let mut params = [0; MAX_SIZE_PER_TLV_SEGMENT + 2];
        let n = vendor::segment_params(segment.data, &mut params);
        match self.link.send_command(EDL_PATCH_CMD_OPCODE, &params[..n]) {
            Ok(()) => {}
            Err(LinkError::QueueFull) => {
                self.pending = Some(segment);
                return Ok(Some(Step::Wait(now + 1)));
            }
            Err(e) => return Err(link_err(stage)(e)),
        }
        self.counts[if stage == Stage::Patch { 0 } else { 2 }] += 1;
        if segment.reply {
            self.awaiting = Some((segment.index, now + self.config.reply_timeout_ms));
        }
        Ok(Some(Step::Busy))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ShutdownReport {
    /// The controller answered the pre-shutdown command.
    pub pre_shutdown_answered: bool,
    /// The power-off pulse left the transmitter within [`TX_EMPTY_TIMEOUT_MS`].
    pub pulse_sent: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShutdownState {
    Begin,
    PreWait { deadline: u64 },
    PreSettle { until: u64 },
    Pulse,
    OffDrain { deadline: u64 },
    OffSettle { until: u64 },
    Done,
}

/// `qca_power_off` (with the pre-shutdown command) or `qca_power_shutdown` (without), for
/// WCN3990: `0xFC08` and its Command Complete, 8-10 ms, then 2400 baud, flow off, `0xC0`.
/// Linux carries on when the pre-shutdown command fails, and so does this.
pub struct Shutdown<P> {
    link: Link<P>,
    state: ShutdownState,
    pre_shutdown: bool,
    reply_timeout_ms: u64,
    report: ShutdownReport,
}

impl<P: Port> Shutdown<P> {
    pub fn new(link: Link<P>, pre_shutdown: bool, reply_timeout_ms: u64) -> Self {
        Self { link, state: ShutdownState::Begin, pre_shutdown, reply_timeout_ms, report: ShutdownReport::default() }
    }

    pub fn port(&mut self) -> &mut P {
        self.link.port()
    }

    pub fn into_port(self) -> P {
        self.link.into_port()
    }

    pub fn report(&self) -> Option<ShutdownReport> {
        (self.state == ShutdownState::Done).then_some(self.report)
    }

    pub fn step(&mut self) -> Result<Step, Error<P::Error>> {
        let now = self.link.port().now_ms();
        match self.state {
            ShutdownState::Begin => {
                if self.pre_shutdown {
                    self.link.send_command(QCA_PRE_SHUTDOWN_CMD, &[]).map_err(link_err(Stage::PreShutdown))?;
                    self.state = ShutdownState::PreWait { deadline: now + self.reply_timeout_ms };
                } else {
                    self.state = ShutdownState::Pulse;
                }
                Ok(Step::Busy)
            }
            ShutdownState::PreWait { deadline } => match next_event(&mut self.link, Stage::PreShutdown)? {
                Some(e) => {
                    if e.code == HCI_EV_CMD_COMPLETE && e.status_for(QCA_PRE_SHUTDOWN_CMD).is_some() {
                        self.report.pre_shutdown_answered = true;
                        self.state = ShutdownState::PreSettle { until: now + PRE_SHUTDOWN_SETTLE_MS };
                    }
                    Ok(Step::Busy)
                }
                None if now >= deadline => {
                    self.state = ShutdownState::PreSettle { until: now + PRE_SHUTDOWN_SETTLE_MS };
                    Ok(Step::Busy)
                }
                None => Ok(Step::Wait(self.link.deadline().map_or(deadline, |d| d.min(deadline)))),
            },
            ShutdownState::PreSettle { until } => {
                if now < until {
                    return Ok(Step::Wait(until));
                }
                self.state = ShutdownState::Pulse;
                Ok(Step::Busy)
            }
            ShutdownState::Pulse => {
                // qca_power_shutdown: IBS off and queues flushed before the pulse.
                self.link.set_ibs(false);
                self.link.flush();
                self.link.port().flush_tx().map_err(Error::Port)?;
                self.link.port().set_line(Line::Boot2400NoFlow).map_err(Error::Port)?;
                self.link.send_raw(&[POWER_OFF_PULSE]).map_err(link_err(Stage::PowerOff))?;
                self.state = ShutdownState::OffDrain { deadline: now + TX_EMPTY_TIMEOUT_MS };
                Ok(Step::Busy)
            }
            ShutdownState::OffDrain { deadline } => match drained(&mut self.link, Stage::PowerOff, now, deadline) {
                Ok(false) => Ok(Step::Wait(now + 1)),
                done @ (Ok(true) | Err(Error::TxStuck(_))) => {
                    self.report.pulse_sent = done.is_ok();
                    self.state = ShutdownState::OffSettle { until: now + POWER_OFF_SETTLE_MS };
                    Ok(Step::Busy)
                }
                Err(e) => Err(e),
            },
            ShutdownState::OffSettle { until } => {
                if now < until {
                    return Ok(Step::Wait(until));
                }
                self.state = ShutdownState::Done;
                Ok(Step::Done)
            }
            ShutdownState::Done => Ok(Step::Done),
        }
    }
}
