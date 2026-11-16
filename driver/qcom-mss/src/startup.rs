//! One bounded effect/read per step, SDM845-specific boot FSM and RMB auth.
use crate::{
    Error, Result,
    assign::{Assignment, Kind, Owners, Protected, Range},
    firmware::Firmware,
};
use alloc::boxed::Box;
use core::mem::ManuallyDrop;
use qcom_mdt::Segment;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Block {
    Qdsp,
    Rmb,
}
pub const SLEEP: u32 = 0x3c;
pub const BOOT_START: u32 = 0x400;
pub const BOOT_CMD: u32 = 0x404;
pub const MBA_IMAGE: u32 = 0;
pub const PBL_STATUS: u32 = 4;
pub const MBA_COMMAND: u32 = 8;
pub const MBA_STATUS: u32 = 12;
pub const METADATA: u32 = 16;
pub const CODE_START: u32 = 20;
pub const CODE_LENGTH: u32 = 24;
pub const MSS_STATUS: u32 = 64;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Power {
    PrepareEpoch,
    ProxyDomainsTurbo,
    ProxyClocks,
    ResetClocks,
    DeassertReset,
    ActiveClocks,
    ReleaseProxyAfterHandover,
}
/// An adapter owned by qcom-platform + kernel's fixed MSS capability. It retains
/// actual clock/power/reset, metadata and assignment-buffer ownership. It must
/// never release them merely because the user task dies or a deadline expires.
pub trait Backend {
    /// PrepareEpoch retains maximum interconnect/AOP image load-state votes and
    /// installs fresh-epoch SMP2P/WDOG evidence, with no stale completions carried.
    /// Domains are CX/MX/MSS turbo; groups are the crate's exact source arrays.
    /// DeassertReset uses scoped stock PDC bit9, ALT_RESET, MSS restart sequence;
    /// the adapter supplies required200us timing and ordered reset ownership.
    fn power(&mut self, operation: Power, epoch: u64) -> Result<()>;
    /// Volatile32 reads and writes only of the fixed reviewed block offsets.
    /// Writes include architecture/device ordering before the next operation.
    fn read(&mut self, block: Block, offset: u32) -> Result<u32>;
    fn write(&mut self, block: Block, offset: u32, value: u32) -> Result<()>;
    /// Must check immutable firmware + scoped reservation and zero each LOAD BSS.
    /// MBA copying is legal only while its complete reservation is HLOS-owned;
    /// MPSS copying only in Shared phase. Never read after HLOS permission removal.
    fn stage_mba(&mut self, bytes: &[u8]) -> Result<()>;
    fn stage_metadata(&mut self, range: Range, bytes: &[u8]) -> Result<()>;
    fn stage_segment(&mut self, segment: &Segment) -> Result<()>;
    /// The fixed kernel operation serializes/copies/seals this plan privately,
    /// retains descriptors + power, and returns only definitive transport0 and
    /// secure0. Any error is treated as uncertain by this lifecycle. No retry.
    fn assign(&mut self, plan: &Assignment) -> Result<()>;
    /// One bounded source-validated current-epoch SMP2P/IRQ service operation.
    /// Default is a caller-fed event source; it never supplies synthetic ready.
    fn events(&mut self, _epoch: u64) -> Result<[Option<Event>; 5]> {
        Ok([None; 5])
    }
    /// Explicit healthy guard-custody handoff, called only after real Running.
    fn complete_running(&mut self) -> Result<()> {
        Ok(())
    }
    fn quarantine(&mut self) {}
}
pub use qcom_ipc::smp2p::Event;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Fresh,
    ProxyDomains,
    ProxyClocks,
    ResetClocks,
    Reset,
    ActiveClocks,
    StageMba,
    MpssToQ6,
    MbaToQ6,
    ProgramMba,
    EnableSleep,
    SleepReady,
    BootStart,
    BootCommand,
    BootFsm,
    Pbl,
    MbaReady,
    ClearCodeLength,
    StageMetadata,
    MetadataToQ6,
    PublishMetadata,
    MetadataCommand,
    MetadataAuth,
    MetadataToHlos,
    MpssToHlos,
    MpssShared,
    StageSegment,
    PublishCodeStart,
    PublishLoadReady,
    PublishCodeLength,
    SegmentStatus,
    MpssExclusive,
    ImageAuth,
    StartReady,
    MbaToHlos,
    Running,
    Quarantined,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Advanced(Phase),
    Waiting { wake_at_us: u64 },
    Running,
    Quarantined(Error),
}
/// Backend and immutable firmware are retained even if the user drops a started
/// session. Platform reset/reclaim, not Rust Drop, is the eventual cleanup owner.
pub struct Startup<B: Backend> {
    backend: ManuallyDrop<B>,
    firmware: ManuallyDrop<Box<Firmware>>,
    epoch: u64,
    phase: Phase,
    mba: Protected,
    mpss: Protected,
    metadata: Protected,
    deadline: u64,
    last_time: u64,
    polls: u32,
    segment: usize,
    code_length: u32,
    ready: bool,
    handover: bool,
    proxy_released: bool,
    touched: bool,
}
impl<B: Backend> Startup<B> {
    /// # Safety
    /// The platform established the source-qualified initial HLOS source masks,
    /// fixed complete ranges and a fresh quiescent remote epoch, owns every required
    /// rail/clock/reset/IRQ resource, and qualified independent watchdog recovery.
    /// Metadata is the private NC allocation described by Range::private_metadata.
    /// Source constants/numeric addresses do not constitute CPU write permission.
    /// Backend must require its private successful MBA ownership-confirmation
    /// receipt before MBA copy and actual shared assignment before MPSS writes.
    pub unsafe fn new(backend: B, firmware: Firmware, metadata: Range, epoch: u64) -> Result<Self> {
        if epoch == 0 || metadata.kind != Kind::Metadata || metadata.bytes() < firmware.metadata_allocation_bytes() {
            return Err(Error::Range);
        }
        Ok(Self {
            backend: ManuallyDrop::new(backend),
            firmware: ManuallyDrop::new(Box::new(firmware)),
            epoch,
            phase: Phase::Fresh,
            mba: unsafe { Protected::fresh_hlos(Range::MBA) },
            mpss: unsafe { Protected::fresh_hlos(Range::MPSS) },
            metadata: unsafe { Protected::fresh_hlos(metadata) },
            deadline: 0,
            last_time: 0,
            polls: 0,
            segment: 0,
            code_length: 0,
            ready: false,
            handover: false,
            proxy_released: false,
            touched: false,
        })
    }
    /// # Safety
    /// All new() obligations plus the actual backend has already completed the
    /// exact source power/proxy/reset-clock/reset/active-clock preamble, with
    /// fresh SMP2P baseline captured before reset and host item initialized only
    /// while the old remote is quiesced. Do not issue that preamble twice.
    pub unsafe fn from_prepared_epoch(backend: B, firmware: Firmware, metadata: Range, epoch: u64) -> Result<Self> {
        let mut session = unsafe { Self::new(backend, firmware, metadata, epoch) }?;
        session.phase = Phase::StageMba;
        session.touched = true;
        Ok(session)
    }
    pub fn service_events(&mut self) -> Result<()> {
        let events = match self.backend.events(self.epoch) {
            Ok(events) => events,
            Err(error) => {
                self.quarantine(error);
                return Err(error);
            }
        };
        for event in events.into_iter().flatten() {
            if let Err(error) = self.signal(self.epoch, event) {
                self.quarantine(error);
                return Err(error);
            }
        }
        Ok(())
    }
    /// The caller already owns B's actual kernel custody. This only checks the
    /// lifecycle phase; it does not create authority for any hardware access.
    pub fn running_backend(&mut self) -> Result<&mut B> {
        if self.phase != Phase::Running {
            return Err(Error::State);
        }
        Ok(&mut self.backend)
    }
    /// A running start-up's backend, for the owner that serves the modem from now on (and hands it to its next
    /// run). The firmware copy is let go: the modem has authenticated it and no later step reads it.
    pub fn into_backend(mut self) -> core::result::Result<B, Self> {
        if self.phase != Phase::Running {
            return Err(self);
        }
        // SAFETY: taken once; `self` is forgotten below, so its Drop never sees the moved backend.
        let backend = unsafe { ManuallyDrop::take(&mut self.backend) };
        // SAFETY: as above; Running means authentication finished, so nothing reads the firmware again.
        unsafe { ManuallyDrop::drop(&mut self.firmware) };
        core::mem::forget(self);
        Ok(backend)
    }
    pub fn complete_running(&mut self) -> Result<()> {
        if self.phase != Phase::Running {
            return Err(Error::State);
        }
        if let Err(error) = self.backend.complete_running() {
            self.quarantine(error);
            return Err(error);
        }
        Ok(())
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn owners(&self) -> [Owners; 3] {
        [self.mba.owners(), self.mpss.owners(), self.metadata.owners()]
    }
    pub fn proxy_retained(&self) -> bool {
        !self.proxy_released
    }
    /// A malformed/restarted SMP2P or failed external transport is not a stop
    /// proof. Retain every owner; never turn it into an automatic reboot/retry.
    pub fn quarantine_external(&mut self) -> Progress {
        self.quarantine(Error::Uncertain)
    }
    /// Deliver only source-validated inbound slave-kernel transitions from the
    /// current remote epoch (ready bit1, handover2, fatal0; WDOG SPI266).
    pub fn signal(&mut self, epoch: u64, event: Event) -> Result<()> {
        if epoch != self.epoch {
            return Err(Error::Epoch);
        }
        if matches!(self.phase, Phase::Fresh | Phase::Quarantined) {
            return Err(Error::State);
        }
        match event {
            Event::Ready => self.ready = true,
            Event::Handover => self.handover = true,
            Event::Fatal | Event::Watchdog => {
                self.quarantine(Error::Remote(-1));
                return Err(Error::Uncertain);
            }
            Event::StopAck | Event::ShutdownAck => return Err(Error::State),
        }
        Ok(())
    }
    fn quarantine(&mut self, error: Error) -> Progress {
        self.backend.quarantine();
        self.phase = Phase::Quarantined;
        self.mba.quarantine();
        self.mpss.quarantine();
        self.metadata.quarantine();
        Progress::Quarantined(error)
    }
    fn move_to(&mut self, phase: Phase, now: u64, timeout: u64) -> Result<Progress> {
        self.phase = phase;
        self.deadline = now.checked_add(timeout).ok_or(Error::Overflow)?;
        self.polls = 0;
        Ok(Progress::Advanced(phase))
    }
    fn waiting(&mut self, now: u64, interval: u64) -> Result<Progress> {
        self.polls += 1;
        if now >= self.deadline || self.polls >= 100000 {
            return Err(Error::Deadline);
        }
        Ok(Progress::Waiting { wake_at_us: now.checked_add(interval).ok_or(Error::Overflow)? })
    }
    fn transfer(backend: &mut B, range: &mut Protected, to: Owners) -> Result<()> {
        let plan = range.begin(to)?;
        if backend.assign(&plan).is_err() {
            range.quarantine();
            return Err(Error::Uncertain);
        }
        range.complete(0, 0)
    }
    /// Executes at most one scoped backend effect or one poll. Even a stopped
    /// caller clock is bounded by poll count. A synchronous secure instruction
    /// still requires the independently qualified hardware watchdog in Backend.
    pub fn step(&mut self, now_us: u64) -> Progress {
        if self.phase == Phase::Quarantined {
            return Progress::Quarantined(Error::Uncertain);
        }
        if now_us < self.last_time {
            return self.quarantine(Error::Epoch);
        }
        self.last_time = now_us;
        match self.advance(now_us) {
            Ok(p) => p,
            Err(e) => self.quarantine(e),
        }
    }
    fn advance(&mut self, now: u64) -> Result<Progress> {
        use Phase::*;
        let next = match self.phase {
            Fresh => {
                self.touched = true;
                self.backend.power(Power::PrepareEpoch, self.epoch)?;
                ProxyDomains
            }
            ProxyDomains => {
                self.backend.power(Power::ProxyDomainsTurbo, self.epoch)?;
                ProxyClocks
            }
            ProxyClocks => {
                self.backend.power(Power::ProxyClocks, self.epoch)?;
                ResetClocks
            }
            ResetClocks => {
                self.backend.power(Power::ResetClocks, self.epoch)?;
                Reset
            }
            Reset => {
                self.backend.power(Power::DeassertReset, self.epoch)?;
                ActiveClocks
            }
            ActiveClocks => {
                self.backend.power(Power::ActiveClocks, self.epoch)?;
                StageMba
            }
            StageMba => {
                if self.mba.owners() != Owners::Hlos {
                    return Err(Error::State);
                }
                self.backend.stage_mba(&self.firmware.mba)?;
                MpssToQ6
            }
            MpssToQ6 => {
                Self::transfer(&mut self.backend, &mut self.mpss, Owners::Q6)?;
                MbaToQ6
            }
            MbaToQ6 => {
                Self::transfer(&mut self.backend, &mut self.mba, Owners::Q6)?;
                ProgramMba
            }
            ProgramMba => {
                self.backend.write(Block::Rmb, MBA_IMAGE, crate::MBA_BASE as u32)?;
                EnableSleep
            }
            EnableSleep => {
                let v = self.backend.read(Block::Qdsp, SLEEP)?;
                self.backend.write(Block::Qdsp, SLEEP, v | 1)?;
                return self.move_to(SleepReady, now, 200);
            }
            SleepReady => {
                let v = self.backend.read(Block::Qdsp, SLEEP)?;
                if v & (1 << 31) != 0 {
                    return self.waiting(now, 1);
                }
                BootStart
            }
            BootStart => {
                self.backend.write(Block::Qdsp, BOOT_START, 1)?;
                BootCommand
            }
            BootCommand => {
                self.backend.write(Block::Qdsp, BOOT_CMD, 1)?;
                return self.move_to(BootFsm, now, 10000);
            }
            BootFsm => {
                if self.backend.read(Block::Rmb, MSS_STATUS)? & 1 == 0 {
                    return self.waiting(now, 10);
                }
                return self.move_to(Pbl, now, 1_000_000);
            }
            Pbl => {
                let v = self.backend.read(Block::Rmb, PBL_STATUS)? as i32;
                if v == 0 {
                    return self.waiting(now, 1000);
                }
                if v != 1 {
                    return Err(Error::Remote(v));
                }
                return self.move_to(MbaReady, now, 5_000_000);
            }
            MbaReady => {
                let v = self.backend.read(Block::Rmb, MBA_STATUS)? as i32;
                if v == 0 {
                    return self.waiting(now, 1000);
                }
                if v != 1 && v != 2 {
                    return Err(Error::Remote(v));
                }
                ClearCodeLength
            }
            ClearCodeLength => {
                self.backend.write(Block::Rmb, CODE_LENGTH, 0)?;
                StageMetadata
            }
            StageMetadata => {
                if self.metadata.owners() != Owners::Hlos {
                    return Err(Error::State);
                }
                self.backend.stage_metadata(self.metadata.range, &self.firmware.modem.metadata)?;
                MetadataToQ6
            }
            MetadataToQ6 => {
                Self::transfer(&mut self.backend, &mut self.metadata, Owners::Q6)?;
                PublishMetadata
            }
            PublishMetadata => {
                self.backend.write(Block::Rmb, METADATA, self.metadata.range.base() as u32)?;
                MetadataCommand
            }
            MetadataCommand => {
                self.backend.write(Block::Rmb, MBA_COMMAND, 1)?;
                return self.move_to(MetadataAuth, now, 1_000_000);
            }
            MetadataAuth => {
                let v = self.backend.read(Block::Rmb, MBA_STATUS)? as i32;
                if v < 0 {
                    return Err(Error::Remote(v));
                }
                if v != 3 {
                    return self.waiting(now, 1000);
                }
                MetadataToHlos
            }
            MetadataToHlos => {
                Self::transfer(&mut self.backend, &mut self.metadata, Owners::Hlos)?;
                MpssToHlos
            }
            MpssToHlos => {
                Self::transfer(&mut self.backend, &mut self.mpss, Owners::Hlos)?;
                MpssShared
            }
            MpssShared => {
                Self::transfer(&mut self.backend, &mut self.mpss, Owners::Shared)?;
                StageSegment
            }
            StageSegment => {
                if self.mpss.owners() != Owners::Shared {
                    return Err(Error::State);
                }
                let segment = self.firmware.modem.segments.get(self.segment).ok_or(Error::State)?;
                self.backend.stage_segment(segment)?;
                self.code_length = self
                    .code_length
                    .checked_add(u32::try_from(segment.memory_size).map_err(|_| Error::Overflow)?)
                    .ok_or(Error::Overflow)?;
                // Linux checks RMB code length before publishing each completed segment.
                PublishCodeStart
            }
            PublishCodeStart => {
                if self.backend.read(Block::Rmb, CODE_LENGTH)? == 0 {
                    self.backend.write(Block::Rmb, CODE_START, self.firmware.boot_address)?;
                    PublishLoadReady
                } else {
                    PublishCodeLength
                }
            }
            PublishLoadReady => {
                self.backend.write(Block::Rmb, MBA_COMMAND, 2)?;
                PublishCodeLength
            }
            PublishCodeLength => {
                self.backend.write(Block::Rmb, CODE_LENGTH, self.code_length)?;
                SegmentStatus
            }
            SegmentStatus => {
                let v = self.backend.read(Block::Rmb, MBA_STATUS)? as i32;
                if v < 0 {
                    return Err(Error::Remote(v));
                }
                self.segment += 1;
                if self.segment == self.firmware.modem.segments.len() {
                    if self.code_length != self.firmware.code_length {
                        return Err(Error::State);
                    }
                    MpssExclusive
                } else {
                    StageSegment
                }
            }
            MpssExclusive => {
                Self::transfer(&mut self.backend, &mut self.mpss, Owners::Q6)?;
                return self.move_to(ImageAuth, now, 10_000_000);
            }
            ImageAuth => {
                let v = self.backend.read(Block::Rmb, MBA_STATUS)? as i32;
                if v < 0 {
                    return Err(Error::Remote(v));
                }
                if v != 4 {
                    return self.waiting(now, 1000);
                }
                return self.move_to(StartReady, now, 5_000_000);
            }
            StartReady => {
                if !self.ready {
                    return self.waiting(now, 1000);
                }
                MbaToHlos
            }
            MbaToHlos => {
                Self::transfer(&mut self.backend, &mut self.mba, Owners::Hlos)?;
                Running
            }
            Running => {
                if self.handover && !self.proxy_released {
                    self.backend.power(Power::ReleaseProxyAfterHandover, self.epoch)?;
                    self.proxy_released = true;
                }
                return Ok(Progress::Running);
            }
            Quarantined => return Err(Error::Uncertain),
        };
        self.move_to(next, now, 0)
    }
}
impl<B: Backend> Drop for Startup<B> {
    fn drop(&mut self) {
        if !self.touched {
            unsafe {
                ManuallyDrop::drop(&mut self.backend);
                ManuallyDrop::drop(&mut self.firmware);
            }
        }
    }
}
