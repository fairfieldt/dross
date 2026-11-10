//! Bounded, one-way firmware-controller shutdown. No queue or data commands.
//! Successful controllers stay owned and inactive across system suspend.
#![no_std]

pub mod wire;

pub const NVME_BDF: u16 = 0x0100;
pub const SD_BDF: u16 = 0x0200;
pub const ISA_BDF: u16 = 0x00a3;
pub const NVME_MASK: u32 = 1;
pub const SD_MASK: u32 = 2;
pub const ISA_MASK: u32 = 4;
pub const SHUTDOWN_US: u64 = 5_000_000;
pub const NVME_DISABLE_US: u64 = 2_000_000;
pub const SD_IDLE_US: u64 = 1_000_000;
pub const SD_RESET_US: u64 = 100_000;

const COMMAND: u16 = 4;
const MEM: u32 = 2;
const BME: u32 = 4;
const INTX_DISABLE: u32 = 0x400;
const NVME_CC: usize = 0x14;
const NVME_CSTS: usize = 0x1c;
const CC_EN: u32 = 1;
const CC_SHN: u32 = 3 << 14;
const CC_NORMAL: u32 = 1 << 14;
const CSTS_RDY: u32 = 1;
const CSTS_FATAL: u32 = 2;
const CSTS_SHST: u32 = 3 << 2;
const CSTS_COMPLETE: u32 = 2 << 2;
const SD_PRESENT: usize = 0x24;
// SDHCI 3.00 Present State: command/data inhibit, DAT line active, read/write.
const SD_ACTIVE: u32 = 0x307;
const SD_CARD_PRESENT: u32 = 1 << 16;
const SD_DAT0: u32 = 1 << 20;
const SD_POWER: usize = 0x29;
const SD_WAKE: usize = 0x2b;
const SD_CLOCK: usize = 0x2c;
const SD_RESET: usize = 0x2f;
const SD_STATUS: usize = 0x30;
const SD_INT_ENABLE: usize = 0x34;
const SD_SIGNAL: usize = 0x38;
// Defined W1C bits for the accepted SDHCI <=3.00 register layout only.
const SD_STATUS_KNOWN: u32 = 0x07ff_91ff;

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    Transport = 1,
    Identity,
    BarLayout,
    Header,
    MemoryDecodeOff,
    Capabilities,
    PowerState,
    DeviceGone,
    UnsupportedState,
    ShutdownTimeout,
    DisableTimeout,
    SdIdleTimeout,
    SdResetTimeout,
    Readback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Nvme,
    Sd,
}
impl Kind {
    pub const fn mask(self) -> u32 {
        match self {
            Self::Nvme => NVME_MASK,
            Self::Sd => SD_MASK,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Identity {
    pub bdf: u16,
    pub vendor: u16,
    pub device: u16,
    pub class: u32,
    pub bar0_size: u64,
    pub bar0_flags: u32,
    pub bar1_size: u64,
    pub bar1_flags: u32,
}
impl Identity {
    /// Refuse unfamiliar engines or slot layouts before any register write.
    pub fn kind(self) -> Result<Kind> {
        match (self.bdf, self.vendor, self.device, self.class) {
            (NVME_BDF, 0x2646, 0x500d, 0x010802) => {
                if self.bar0_flags & 1 != 0 || self.bar0_size != 0x4000 {
                    return Err(Error::BarLayout);
                }
                Ok(Kind::Nvme)
            }
            (SD_BDF, 0x1217, 0x8621, 0x080501) => {
                if self.bar0_flags & 1 != 0
                    || self.bar0_size != 0x1000
                    || self.bar1_flags & 1 != 0
                    || self.bar1_size != 0x800
                {
                    return Err(Error::BarLayout);
                }
                Ok(Kind::Sd)
            }
            _ => Err(Error::Identity),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
    Config,
    Mmio,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Validated,
    ControllerState,
    NormalShutdown,
    NvmeDisabled,
    SdIdle,
    SdReset,
    InterruptsOff,
    BmeOff,
}

/// Read-only common SDHCI register image, captured before support predicates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SdState {
    pub slot_info: u8,
    pub version: u16,
    pub capabilities: u32,
    pub capabilities2: u32,
    pub present: u32,
    pub power: u8,
    pub clock: u16,
    pub reset: u8,
    pub host_control2: u16,
    pub host_control: u8,
    pub interrupt_status: u32,
    pub interrupt_enable: u32,
    pub signal_enable: u32,
}

/// MMIO functions must be volatile and only access the validated BAR0 mapping.
/// PCI writes are made through the exclusive, retained pcid connection.
pub trait Io {
    fn config_read(&mut self, offset: u16, size: u8) -> Result<u32>;
    fn config_write(&mut self, offset: u16, size: u8, value: u32) -> Result<()>;
    fn disable_irqs(&mut self) -> Result<()>;
    fn read8(&mut self, offset: usize) -> Result<u8>;
    fn write8(&mut self, offset: usize, value: u8) -> Result<()>;
    fn read16(&mut self, offset: usize) -> Result<u16>;
    fn read32(&mut self, offset: usize) -> Result<u32>;
    fn write32(&mut self, offset: usize, value: u32) -> Result<()>;
    fn read64(&mut self, offset: usize) -> Result<u64>;
    fn now_us(&mut self) -> u64;
    fn relax(&mut self);
    fn stage(&mut self, _stage: Stage, _first: u32, _second: u32) {}
    fn sd_state(&mut self, _state: SdState) {}
    fn readback_error(
        &mut self,
        _space: Space,
        _register: u16,
        _mask: u32,
        _expected: u32,
        _actual: u32,
    ) {
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub before_command: u16,
    pub after_command: u16,
    pub version: u32,
    pub capabilities: u64,
    pub initial_control: u32,
    pub initial_status: u32,
    pub final_control: u32,
    pub final_status: u32,
    pub sd_interrupt_enables: u32,
    pub command_after_irqs: u16,
    pub msi_control: u16,
    pub msix_control: u16,
    pub elapsed_us: u64,
    pub normal_shutdown: bool,
}

#[derive(Clone, Copy, Default)]
struct Caps {
    msi: Option<u16>,
    msix: Option<u16>,
}

fn checked(
    io: &mut impl Io,
    space: Space,
    register: u16,
    mask: u32,
    expected: u32,
    actual: u32,
) -> Result<()> {
    if actual & mask == expected & mask {
        return Ok(());
    }
    io.readback_error(space, register, mask, expected, actual);
    Err(Error::Readback)
}

fn live32(v: u32) -> Result<u32> {
    if v == u32::MAX {
        Err(Error::DeviceGone)
    } else {
        Ok(v)
    }
}
fn config(io: &mut impl Io, offset: u16, size: u8) -> Result<u32> {
    let v = io.config_read(offset, size)?;
    if v == match size {
        1 => 0xff,
        2 => 0xffff,
        _ => u32::MAX,
    } {
        Err(Error::DeviceGone)
    } else {
        Ok(v)
    }
}
fn validate(io: &mut impl Io, id: Identity) -> Result<(Kind, Caps, u16)> {
    let kind = id.kind()?;
    if config(io, 0, 4)? != ((id.device as u32) << 16 | id.vendor as u32)
        || config(io, 8, 4)? >> 8 != id.class
    {
        return Err(Error::Identity);
    }
    if config(io, 0x0e, 1)? & 0x7f != 0 {
        return Err(Error::Header);
    }
    let command = config(io, COMMAND, 2)? as u16;
    if command as u32 & MEM == 0 {
        return Err(Error::MemoryDecodeOff);
    }
    let mut caps = Caps::default();
    if config(io, 6, 2)? & 0x10 != 0 {
        let mut next = io.config_read(0x34, 1)? as u16;
        let mut seen = 0u64;
        let mut occupied = 0u64;
        let mut power_seen = false;
        for _ in 0..48 {
            if next == 0 {
                break;
            }
            if !(0x40..=0xfc).contains(&next) || next & 3 != 0 {
                return Err(Error::Capabilities);
            }
            let bit = 1u64 << (next / 4);
            if (seen | occupied) & bit != 0 {
                return Err(Error::Capabilities);
            }
            seen |= bit;
            let header = config(io, next, 2)?;
            let mut length = 4u16;
            match header & 0xff {
                1 => {
                    if power_seen || next > 0xf8 {
                        return Err(Error::Capabilities);
                    }
                    power_seen = true;
                    length = 8;
                    if config(io, next + 4, 2)? & 3 != 0 {
                        return Err(Error::PowerState);
                    }
                }
                5 => {
                    let control = config(io, next + 2, 2)?;
                    length = if control & (1 << 7) != 0 { 16 } else { 12 };
                    if control & (1 << 8) != 0 {
                        length += 8;
                    }
                    if caps.msi.replace(next).is_some() {
                        return Err(Error::Capabilities);
                    }
                }
                0x11 => {
                    length = 12;
                    if caps.msix.replace(next).is_some() {
                        return Err(Error::Capabilities);
                    }
                }
                _ => {}
            }
            if next + length > 0x100 {
                return Err(Error::Capabilities);
            }
            for word in next / 4..(next + length) / 4 {
                let covered = 1u64 << word;
                if occupied & covered != 0 {
                    return Err(Error::Capabilities);
                }
                occupied |= covered;
            }
            next = (header >> 8) as u16;
        }
        if next != 0 {
            return Err(Error::Capabilities);
        }
    }
    if caps.msi.is_none() || kind == Kind::Nvme && caps.msix.is_none() {
        return Err(Error::Capabilities);
    }
    for offset in [caps.msi, caps.msix].into_iter().flatten() {
        let _ = config(io, offset + 2, 2)?;
    }
    io.stage(Stage::Validated, command as u32, id.class);
    Ok((kind, caps, command))
}

fn wait32(
    io: &mut impl Io,
    offset: usize,
    mask: u32,
    expected: u32,
    budget: u64,
    failure: Error,
) -> Result<u32> {
    let deadline = io.now_us().saturating_add(budget);
    loop {
        let value = live32(io.read32(offset)?)?;
        if offset == NVME_CSTS
            && (value & CSTS_FATAL != 0 || value & CSTS_SHST != 0 && value & (1 << 6) != 0)
        {
            return Err(Error::UnsupportedState);
        }
        if value & mask == expected {
            return Ok(value);
        }
        if io.now_us() >= deadline {
            return Err(failure);
        }
        io.relax();
    }
}

fn nvme(io: &mut impl Io, report: &mut Report) -> Result<()> {
    let cap = io.read64(0)?;
    let version = live32(io.read32(8)?)?;
    if cap == u64::MAX {
        return Err(Error::DeviceGone);
    }
    if cap & (1 << 37) == 0 || !(1..=2).contains(&(version >> 16)) {
        return Err(Error::UnsupportedState);
    }
    report.capabilities = cap;
    report.version = version;
    let mut control = live32(io.read32(NVME_CC)?)?;
    let status = live32(io.read32(NVME_CSTS)?)?;
    report.initial_control = control;
    report.initial_status = status;
    io.stage(Stage::ControllerState, control, status);
    if status & CSTS_FATAL != 0
        || (status & CSTS_RDY != 0) != (control & CC_EN != 0)
        || status & CSTS_SHST != 0 && status & (1 << 6) != 0
        || status & CSTS_SHST == CSTS_SHST
        || control & CC_SHN == CC_SHN
        || control & CC_SHN == 2 << 14
    {
        return Err(Error::UnsupportedState);
    }
    if control & CC_EN != 0 {
        // Normal shutdown first: no firmware queue addresses or data are touched.
        control = control & !CC_SHN | CC_NORMAL;
        io.write32(NVME_CC, control)?;
        if live32(io.read32(NVME_CC)?)? != control {
            return Err(Error::Readback);
        }
    }
    // Firmware may already have requested shutdown while clearing EN. Wait
    // for that shutdown too; RDY0 alone must not interrupt its cache flush.
    if control & CC_EN != 0 || control & CC_SHN == CC_NORMAL || status & CSTS_SHST == 1 << 2 {
        let complete = wait32(
            io,
            NVME_CSTS,
            CSTS_SHST,
            CSTS_COMPLETE,
            SHUTDOWN_US,
            Error::ShutdownTimeout,
        )?;
        report.normal_shutdown = true;
        io.stage(Stage::NormalShutdown, control, complete);
    }
    control &= !(CC_EN | CC_SHN);
    io.write32(NVME_CC, control)?;
    if live32(io.read32(NVME_CC)?)? != control {
        return Err(Error::Readback);
    }
    report.final_status = wait32(
        io,
        NVME_CSTS,
        CSTS_RDY,
        0,
        NVME_DISABLE_US,
        Error::DisableTimeout,
    )?;
    report.final_control = control;
    io.stage(Stage::NvmeDisabled, control, report.final_status);
    Ok(())
}

fn sd_idle(io: &mut impl Io, powered: bool, budget: u64) -> Result<u32> {
    let deadline = io.now_us().saturating_add(budget);
    loop {
        let state = live32(io.read32(SD_PRESENT)?)?;
        let busy = powered && state & SD_CARD_PRESENT != 0 && state & SD_DAT0 == 0;
        if state & SD_ACTIVE == 0 && !busy {
            return Ok(state);
        }
        if io.now_us() >= deadline {
            return Err(Error::SdIdleTimeout);
        }
        io.relax();
    }
}
fn zero32(io: &mut impl Io, offset: usize) -> Result<()> {
    io.write32(offset, 0)?;
    let actual = live32(io.read32(offset)?)?;
    checked(io, Space::Mmio, offset as u16, u32::MAX, 0, actual)
}
fn sdhci(io: &mut impl Io, report: &mut Report) -> Result<()> {
    let snapshot = SdState {
        slot_info: config(io, 0x40, 1)? as u8,
        version: io.read16(0xfe)?,
        capabilities: io.read32(0x40)?,
        capabilities2: io.read32(0x44)?,
        present: io.read32(SD_PRESENT)?,
        power: io.read8(SD_POWER)?,
        clock: io.read16(SD_CLOCK)?,
        reset: io.read8(SD_RESET)?,
        host_control2: io.read16(0x3e)?,
        host_control: io.read8(0x28)?,
        interrupt_status: io.read32(SD_STATUS)?,
        interrupt_enable: io.read32(SD_INT_ENABLE)?,
        signal_enable: io.read32(SD_SIGNAL)?,
    };
    // This bounded read-only row must precede any rejection or controller write.
    io.sd_state(snapshot);
    let SdState {
        slot_info,
        version,
        capabilities,
        present: state,
        power,
        clock,
        reset,
        host_control2,
        ..
    } = snapshot;
    // PCI slot info: precisely one slot, starting at BAR0. BAR1 is vendor space.
    if slot_info != 0 {
        return Err(Error::BarLayout);
    }
    if version == u16::MAX
        || capabilities == u32::MAX
        || state == u32::MAX
        || power == 0xff
        || clock == 0xffff
        || reset == 0xff
        || host_control2 == 0xffff
    {
        return Err(Error::DeviceGone);
    }
    // Version4.00 is distinct from the opt-in v4 operating mode (Linux
    // sdhci_enable_v4_mode). Exact O2 SEABIRD1 uses common sdhci_reset, with
    // no CQE/SD Express setup. Qualify only a legacy-mode instance without
    // advertised extended engines, never a live v4 engine. Firmware leaves a
    // present card powered (3.3 V bus, SD clock on, SDMA or 32-bit ADMA2
    // selected); that is accepted only if nothing is in flight right now:
    // no command or data inhibit, no transfer, card not busy (DAT0 high).
    // Reset-all then turns bus power and clock off without a card command,
    // as removing the card would.
    let legacy_v4 = version & 0xff == 3;
    if legacy_v4 {
        let extended_caps = (1 << 3) | (1 << 27) | (1 << 28) | (1 << 31); // UHS2/ADMA3/VDD2/HS400
        let dma_select = snapshot.host_control & 0x18;
        let busy = state & SD_ACTIVE != 0 || state & SD_CARD_PRESENT != 0 && power & 1 != 0 && state & SD_DAT0 == 0;
        if snapshot.capabilities2 & extended_caps != 0
            || host_control2 != 0
            || snapshot.host_control & 0xc0 != 0
            || !matches!(dma_select, 0 | 0x10)
            || state & 0xf8000000 != 0
            || busy
            || power & !0x0f != 0
            || (snapshot.interrupt_status | snapshot.interrupt_enable | snapshot.signal_enable)
                & 0x4000
                != 0
        {
            return Err(Error::UnsupportedState);
        }
    } else if version & 0xff > 2 {
        return Err(Error::UnsupportedState);
    }
    if reset != 0
        || power & 0x10 != 0
        || host_control2 & (0x100 | 0x1000 | 0x2000) != 0
        || host_control2 & 7 == 7
    {
        return Err(Error::UnsupportedState);
    }
    report.version = version as u32;
    report.capabilities = capabilities as u64;
    report.initial_control = power as u32 | (clock as u32) << 8;
    report.initial_status = state;
    io.stage(Stage::ControllerState, report.initial_control, state);
    // Finish any in-flight transfer/card busy before reset can abort anything.
    let idle = sd_idle(io, power & 1 != 0, SD_IDLE_US)?;
    io.stage(Stage::SdIdle, idle, report.initial_control);
    zero32(io, SD_SIGNAL)?;
    zero32(io, SD_INT_ENABLE)?;
    io.write8(SD_WAKE, 0)?;
    if io.read8(SD_WAKE)? & 7 != 0 {
        return Err(Error::Readback);
    }
    io.write8(SD_RESET, 1)?;
    let deadline = io.now_us().saturating_add(SD_RESET_US);
    loop {
        let value = io.read8(SD_RESET)?;
        if value == 0xff {
            return Err(Error::DeviceGone);
        }
        if value & 1 == 0 {
            break;
        }
        if io.now_us() >= deadline {
            return Err(Error::SdResetTimeout);
        }
        io.relax();
    }
    if legacy_v4 {
        let control = io.read16(0x3e)? as u32;
        checked(io, Space::Mmio, 0x3e, 0xffff, 0, control)?;
        let host = io.read8(0x28)? as u32;
        checked(io, Space::Mmio, 0x28, 0xd8, 0, host)?;
    }
    // Reset-all turns SD bus power and clocks off. Require that, do not guess a
    // vendor sequence if the controller retains an active engine.
    let power = io.read8(SD_POWER)?;
    let clock = io.read16(SD_CLOCK)?;
    if power & 0x11 != 0 || clock & 0x0d != 0 || io.read8(SD_RESET)? != 0 {
        return Err(Error::Readback);
    }
    zero32(io, SD_SIGNAL)?;
    zero32(io, SD_INT_ENABLE)?;
    io.write8(SD_WAKE, 0)?;
    if io.read8(SD_WAKE)? & 7 != 0 {
        return Err(Error::Readback);
    }
    let status = live32(io.read32(SD_STATUS)?)?;
    if status & !SD_STATUS_KNOWN != 0 {
        return Err(Error::UnsupportedState);
    }
    // Acknowledge only observed, defined W1C events; never echo reserved bits.
    io.write32(SD_STATUS, status & SD_STATUS_KNOWN)?;
    if live32(io.read32(SD_STATUS)?)? != 0 {
        return Err(Error::Readback);
    }
    report.final_control = power as u32 | (clock as u32) << 8;
    report.final_status = sd_idle(io, false, SD_RESET_US)?;
    report.sd_interrupt_enables = io.read32(SD_SIGNAL)? | io.read32(SD_INT_ENABLE)?;
    if report.sd_interrupt_enables != 0 {
        return Err(Error::Readback);
    }
    io.stage(Stage::SdReset, report.final_control, report.final_status);
    Ok(())
}

fn interrupts_off(io: &mut impl Io, caps: Caps) -> Result<(u16, u16, u16)> {
    // Engine sources are stopped first. PCI INTx/MSI/MSI-X delivery is disabled
    // and checked directly; no extra NVMe INTMS access is needed after shutdown.
    let command = config(io, COMMAND, 2)?;
    io.config_write(COMMAND, 2, command | INTX_DISABLE)?;
    let after = config(io, COMMAND, 2)?;
    checked(
        io,
        Space::Config,
        COMMAND,
        0xffff,
        command | INTX_DISABLE,
        after,
    )?;
    io.disable_irqs()?;
    let msi = if let Some(offset) = caps.msi {
        let control = config(io, offset + 2, 2)?;
        checked(io, Space::Config, offset + 2, 1, 0, control)?;
        control as u16
    } else {
        0
    };
    let msix = if let Some(offset) = caps.msix {
        let control = config(io, offset + 2, 2)?;
        checked(io, Space::Config, offset + 2, 1 << 15, 0, control)?;
        control as u16
    } else {
        0
    };
    io.stage(
        Stage::InterruptsOff,
        after,
        (msix as u32) << 16 | msi as u32,
    );
    Ok((after as u16, msi, msix))
}

/// No BME clear occurs until engine stop and interrupt readbacks have passed.
/// A failure is quarantined: caller must retain the owner, never reuse/release.
pub fn park(io: &mut impl Io, id: Identity) -> Result<Report> {
    let start = io.now_us();
    let (kind, caps, before) = validate(io, id)?;
    let mut report = Report {
        before_command: before,
        ..Report::default()
    };
    match kind {
        Kind::Nvme => nvme(io, &mut report)?,
        Kind::Sd => sdhci(io, &mut report)?,
    }
    (
        report.command_after_irqs,
        report.msi_control,
        report.msix_control,
    ) = interrupts_off(io, caps)?;
    // Final stop proof after posted IRQ/config traffic, before BME is touched.
    match kind {
        Kind::Nvme => {
            let control = live32(io.read32(NVME_CC)?)?;
            checked(io, Space::Mmio, NVME_CC as u16, CC_EN, 0, control)?;
            let status = live32(io.read32(NVME_CSTS)?)?;
            checked(
                io,
                Space::Mmio,
                NVME_CSTS as u16,
                CSTS_RDY | CSTS_FATAL,
                0,
                status,
            )?;
        }
        Kind::Sd => {
            if report.version & 0xff == 3 {
                let mode = io.read16(0x3e)? as u32;
                checked(io, Space::Mmio, 0x3e, 0xffff, 0, mode)?;
                let host = io.read8(0x28)? as u32;
                checked(io, Space::Mmio, 0x28, 0xd8, 0, host)?;
            }
            let state = live32(io.read32(SD_PRESENT)?)?;
            checked(io, Space::Mmio, SD_PRESENT as u16, SD_ACTIVE, 0, state)?;
            let power = io.read8(SD_POWER)? as u32;
            checked(io, Space::Mmio, SD_POWER as u16, 0x11, 0, power)?;
            let clock = io.read16(SD_CLOCK)? as u32;
            checked(io, Space::Mmio, SD_CLOCK as u16, 0x0d, 0, clock)?;
            let reset = io.read8(SD_RESET)? as u32;
            checked(io, Space::Mmio, SD_RESET as u16, 0xff, 0, reset)?;
            for offset in [SD_SIGNAL, SD_INT_ENABLE] {
                let actual = live32(io.read32(offset)?)?;
                checked(io, Space::Mmio, offset as u16, u32::MAX, 0, actual)?;
            }
        }
    }
    let command = config(io, COMMAND, 2)?;
    let after = command & !BME;
    io.config_write(COMMAND, 2, after)?;
    let readback = config(io, COMMAND, 2)?;
    checked(io, Space::Config, COMMAND, 0xffff, after, readback)?;
    report.after_command = readback as u16;
    report.elapsed_us = io.now_us().saturating_sub(start);
    io.stage(Stage::BmeOff, report.before_command as u32, readback);
    Ok(report)
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
mod tests;
