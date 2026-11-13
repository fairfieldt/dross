//! The host controller, as far as UFSHCI goes: enabling it, UIC commands and the DME attributes they carry, and the
//! power mode change. Everything polls with a deadline. Interrupts stay masked, and status bits latch regardless.
//! Register definitions: JEDEC UFSHCI; Linux include/ufs/ufshci.h.
use crate::{Error, Result};

pub mod reg {
    pub const CAP: usize = 0x00;
    pub const VERSION: usize = 0x08;
    pub const IS: usize = 0x20;
    pub const IE: usize = 0x24;
    pub const HCS: usize = 0x30;
    pub const HCE: usize = 0x34;
    pub const UECPA: usize = 0x38;
    pub const UECDL: usize = 0x3c;
    pub const UECN: usize = 0x40;
    pub const UECT: usize = 0x44;
    pub const UECDME: usize = 0x48;
    pub const UTRLBA: usize = 0x50;
    pub const UTRLBAU: usize = 0x54;
    pub const UTRLDBR: usize = 0x58;
    pub const UTRLCLR: usize = 0x5c;
    pub const UTRLRSR: usize = 0x60;
    pub const UTMRLBA: usize = 0x70;
    pub const UTMRLBAU: usize = 0x74;
    pub const UTMRLDBR: usize = 0x78;
    pub const UTMRLRSR: usize = 0x80;
    pub const UICCMD: usize = 0x90;
    pub const UCMDARG1: usize = 0x94;
    pub const UCMDARG2: usize = 0x98;
    pub const UCMDARG3: usize = 0x9c;
}

pub mod is {
    pub const UE: u32 = 1 << 2;
    pub const UPMS: u32 = 1 << 4;
    pub const ULLS: u32 = 1 << 7;
    pub const UCCS: u32 = 1 << 10;
    pub const DFES: u32 = 1 << 11;
    pub const UTPES: u32 = 1 << 12;
    pub const HCFES: u32 = 1 << 16;
    pub const SBFES: u32 = 1 << 17;
    pub const CEFES: u32 = 1 << 18;
    /// After any of these the controller can't be assumed to have stopped using what it was given.
    pub const FATAL: u32 = ULLS | DFES | UTPES | HCFES | SBFES | CEFES;
}

pub mod hcs {
    pub const DP: u32 = 1 << 0;
    pub const UTRLRDY: u32 = 1 << 1;
    pub const UTMRLRDY: u32 = 1 << 2;
    pub const UCRDY: u32 = 1 << 3;
    pub const READY: u32 = DP | UTRLRDY | UTMRLRDY | UCRDY;
    pub const UPMCRS_SHIFT: u32 = 8;
    pub const UPMCRS_MASK: u32 = 7;
    pub const PWR_LOCAL: u32 = 1;
}

pub mod cap {
    pub const ADDRESS_64: u32 = 1 << 24;
}

pub mod uic {
    pub const DME_GET: u32 = 0x01;
    pub const DME_SET: u32 = 0x02;
    pub const DME_PEER_GET: u32 = 0x03;
    pub const DME_LINK_STARTUP: u32 = 0x16;
}

/// UniPro attributes.
pub mod attr {
    pub const PA_LOCAL_TX_LCC_ENABLE: u16 = 0x155e;
    pub const PA_ACTIVETXDATALANES: u16 = 0x1560;
    pub const PA_CONNECTEDTXDATALANES: u16 = 0x1561;
    pub const PA_TXGEAR: u16 = 0x1568;
    pub const PA_TXTERMINATION: u16 = 0x1569;
    pub const PA_HSSERIES: u16 = 0x156a;
    pub const PA_PWRMODE: u16 = 0x1571;
    pub const PA_ACTIVERXDATALANES: u16 = 0x1580;
    pub const PA_CONNECTEDRXDATALANES: u16 = 0x1581;
    pub const PA_RXGEAR: u16 = 0x1583;
    pub const PA_RXTERMINATION: u16 = 0x1584;
    pub const PA_MAXRXHSGEAR: u16 = 0x1587;
}

const LAYER_ERROR: u32 = 1 << 31;
const DL_PA_INIT: u32 = 0x2000;
const FAST_MODE: u32 = 1;
const UIC_MS: u64 = 500;
const ENABLE_MS: u64 = 100;
const ENABLE_DELAY_US: u32 = 1000;

/// One controller's registers and a clock. Anything needing more of the machine goes through `Platform`.
pub trait Hardware {
    fn read32(&self, offset: usize) -> u32;
    fn write32(&mut self, offset: usize, value: u32);
    /// An absolute time `ms` from now.
    fn deadline(&self, ms: u64) -> u64;
    fn expired(&self, deadline: u64) -> bool;
    /// Lets the device get on with it, between polls.
    fn pause(&mut self);
    fn delay_us(&mut self, us: u32);
}

/// What the controller is doing, read without changing anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub enabled: bool,
    pub status: u32,
    pub transfer_doorbell: u32,
    pub task_doorbell: u32,
}

impl State {
    /// A link up with a device on it and nothing in flight.
    pub fn running(&self) -> bool {
        self.enabled && self.status & hcs::READY == hcs::READY && self.transfer_doorbell == 0 && self.task_doorbell == 0
    }
}

/// A high-speed link: what `Hci::change_power_mode` asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerMode {
    pub gear: u32,
    pub lanes_rx: u32,
    pub lanes_tx: u32,
    /// HS series: 1 for rate A, 2 for rate B.
    pub series: u32,
}

pub struct Hci<H> {
    hardware: H,
}

impl<H: Hardware> Hci<H> {
    pub fn new(hardware: H) -> Hci<H> {
        Hci { hardware }
    }
    pub fn read(&self, offset: usize) -> u32 {
        self.hardware.read32(offset)
    }
    pub fn write(&mut self, offset: usize, value: u32) {
        self.hardware.write32(offset, value)
    }
    pub fn deadline(&self, ms: u64) -> u64 {
        self.hardware.deadline(ms)
    }
    pub fn expired(&self, deadline: u64) -> bool {
        self.hardware.expired(deadline)
    }
    pub fn pause(&mut self) {
        self.hardware.pause()
    }
    pub fn delay_us(&mut self, us: u32) {
        self.hardware.delay_us(us)
    }

    /// Waits until the register's bits under `mask` read `want`.
    pub fn wait(&mut self, offset: usize, mask: u32, want: u32, ms: u64) -> Result<()> {
        let end = self.deadline(ms);
        loop {
            if self.read(offset) & mask == want {
                return Ok(());
            }
            if self.expired(end) {
                return Err(Error::Timeout);
            }
            self.pause();
        }
    }

    pub fn state(&self) -> State {
        State {
            enabled: self.read(reg::HCE) & 1 != 0,
            status: self.read(reg::HCS),
            transfer_doorbell: self.read(reg::UTRLDBR),
            task_doorbell: self.read(reg::UTMRLDBR),
        }
    }

    /// Stops the controller: nothing it was given is in use once this returns Ok.
    pub fn disable(&mut self) -> Result<()> {
        self.write(reg::HCE, 0);
        self.wait(reg::HCE, 1, 0, ENABLE_MS)
    }

    /// Starts the controller's own initialization. It reads back 1 again when finished, and may pass through 0 first.
    pub fn enable(&mut self) -> Result<()> {
        self.write(reg::HCE, 1);
        self.delay_us(ENABLE_DELAY_US);
        self.wait(reg::HCE, 1, 1, ENABLE_MS)
    }

    /// One UIC command; ARG3 on success. On failure the command is over and only the attribute or link step failed.
    pub fn uic(&mut self, command: u32, arg1: u32, arg2: u32, arg3: u32) -> Result<u32> {
        self.wait(reg::HCS, hcs::UCRDY, hcs::UCRDY, UIC_MS)?;
        self.write(reg::IS, is::UCCS);
        self.write(reg::UCMDARG1, arg1);
        self.write(reg::UCMDARG2, arg2);
        self.write(reg::UCMDARG3, arg3);
        self.write(reg::UICCMD, command);
        self.wait(reg::IS, is::UCCS, is::UCCS, UIC_MS)?;
        self.write(reg::IS, is::UCCS);
        match self.read(reg::UCMDARG2) & 0xff {
            0 => Ok(self.read(reg::UCMDARG3)),
            result => Err(Error::Uic(result as u8)),
        }
    }

    pub fn dme_get(&mut self, attribute: u16, select: u16) -> Result<u32> {
        self.uic(uic::DME_GET, (attribute as u32) << 16 | select as u32, 0, 0)
    }
    pub fn dme_peer_get(&mut self, attribute: u16, select: u16) -> Result<u32> {
        self.uic(uic::DME_PEER_GET, (attribute as u32) << 16 | select as u32, 0, 0)
    }
    pub fn dme_set(&mut self, attribute: u16, select: u16, value: u32) -> Result<()> {
        self.uic(uic::DME_SET, (attribute as u32) << 16 | select as u32, 0, value).map(|_| ())
    }

    /// Reads the layers' error registers, which clears them, after a UIC error interrupt. True if the link can't be
    /// trusted to carry on: a data link reinitialization, or anything above it. Line resets and replays recover themselves.
    pub fn uic_error_is_fatal(&mut self) -> bool {
        let _ = self.read(reg::UECPA);
        let link = self.read(reg::UECDL);
        let (network, transport, dme) = (self.read(reg::UECN), self.read(reg::UECT), self.read(reg::UECDME));
        self.write(reg::IS, is::UE);
        (link & LAYER_ERROR != 0 && link & DL_PA_INIT != 0) || (network | transport | dme) & LAYER_ERROR != 0
    }

    /// The fastest symmetric high-speed mode both ends offer, up to `gear_limit`.
    pub fn negotiate(&mut self, gear_limit: u32, series: u32) -> Result<PowerMode> {
        let lanes_rx = self.dme_get(attr::PA_CONNECTEDRXDATALANES, 0)?;
        let lanes_tx = self.dme_get(attr::PA_CONNECTEDTXDATALANES, 0)?;
        let local = self.dme_get(attr::PA_MAXRXHSGEAR, 0)?;
        let peer = self.dme_peer_get(attr::PA_MAXRXHSGEAR, 0)?;
        let gear = local.min(peer).min(gear_limit);
        if gear == 0 || lanes_rx == 0 || lanes_tx == 0 {
            return Err(Error::Malformed);
        }
        Ok(PowerMode { gear, lanes_rx, lanes_tx, series })
    }

    /// Moves the link to a high-speed mode: the attributes, then PA_PWRMODE, whose real answer comes as the power mode
    /// status interrupt rather than the UIC result.
    pub fn change_power_mode(&mut self, mode: PowerMode) -> Result<()> {
        self.dme_set(attr::PA_RXGEAR, 0, mode.gear)?;
        self.dme_set(attr::PA_ACTIVERXDATALANES, 0, mode.lanes_rx)?;
        self.dme_set(attr::PA_RXTERMINATION, 0, 1)?;
        self.dme_set(attr::PA_TXGEAR, 0, mode.gear)?;
        self.dme_set(attr::PA_ACTIVETXDATALANES, 0, mode.lanes_tx)?;
        self.dme_set(attr::PA_TXTERMINATION, 0, 1)?;
        self.dme_set(attr::PA_HSSERIES, 0, mode.series)?;
        self.write(reg::IS, is::UPMS);
        self.dme_set(attr::PA_PWRMODE, 0, FAST_MODE << 4 | FAST_MODE)?;
        self.wait(reg::IS, is::UPMS, is::UPMS, UIC_MS)?;
        self.write(reg::IS, is::UPMS);
        match self.read(reg::HCS) >> hcs::UPMCRS_SHIFT & hcs::UPMCRS_MASK {
            hcs::PWR_LOCAL => Ok(()),
            result => Err(Error::Uic(result as u8)),
        }
    }
}
