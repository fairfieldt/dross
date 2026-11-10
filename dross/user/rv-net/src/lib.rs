//! FU740 Cadence GEM: bounded Clause 22 MDIO and 32-bit DMA descriptors.
//! Register definitions and sequencing: Linux v6.12 macb.h/macb_main.c,
//! U-Boot v2025.01 drivers/net/macb.c; see PROVENANCE.md.
#![no_std]
pub mod diagnostic;
pub mod native;
use oscar_ethernet::Link;

pub mod reg {
    pub const NCR: u32 = 0;
    pub const NCFGR: u32 = 4;
    pub const NSR: u32 = 8;
    pub const DMACFG: u32 = 0x10;
    pub const TSR: u32 = 0x14;
    pub const RBQP: u32 = 0x18;
    pub const TBQP: u32 = 0x1c;
    pub const RSR: u32 = 0x20;
    pub const ISR: u32 = 0x24;
    pub const IER: u32 = 0x28;
    pub const IDR: u32 = 0x2c;
    pub const MAN: u32 = 0x34;
    pub const RXCUT: u32 = 0x44;
    pub const HASH_LOW: u32 = 0x80;
    pub const HASH_HIGH: u32 = 0x84;
    pub const SA1B: u32 = 0x88;
    pub const MID: u32 = 0xfc;
    /// Frames lost for want of a free descriptor, and to a full packet buffer.
    pub const RX_RESOURCE_ERRORS: u32 = 0x1a0;
    pub const RX_OVERRUNS: u32 = 0x1a4;
    pub const DCFG1: u32 = 0x280;
    pub const DCFG6: u32 = 0x294;
    pub const TBQPH: u32 = 0x4c8;
    pub const RBQPH: u32 = 0x4d4;
    pub const RE: u32 = 1 << 2;
    pub const TE: u32 = 1 << 3;
    pub const MPE: u32 = 1 << 4;
    pub const THALT: u32 = 1 << 10;
    pub const TSTART: u32 = 1 << 9;
    pub const TGO: u32 = 1 << 3;
    pub const USED: u32 = 1 << 31;
    pub const WRAP: u32 = 1 << 30;
    pub const LAST: u32 = 1 << 15;
    /// A frame received or sent, and a bus error. `reap` reads and clears them, before looking at the rings.
    pub const INTERRUPTS: u32 = 1 << 1 | 1 << 7 | 1 << 11;
}
/// Comfortably more than two TCP windows of full frames, which at 12 us each arrive faster than the driver can always
/// be looking: 16 lost more frames than it received, in results/rv64-net-20261106/logs/baseline.log.
pub const RX_COUNT: usize = 256;
pub const TX_COUNT: usize = 64;
pub const RX_DESC: usize = 0;
pub const TX_DESC: usize = 2048;
pub const RX_DATA: usize = 4096;
pub const BUFFER: usize = 2048;
pub const TX_DATA: usize = RX_DATA + RX_COUNT * BUFFER;
pub const DMA_BYTES: usize = TX_DATA + TX_COUNT * BUFFER;
const MDIO_TIMEOUT: u64 = 10_000_000;
const TX_TIMEOUT: u64 = 250_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Timeout,
    Identity,
    Address,
    InvalidFrame,
    QueueFull,
    DmaFault,
    TxFault,
    NotRunning,
    InvalidClock,
    LinkDown,
}
/// Implementations must synchronize DMA memory, including cache maintenance for
/// noncoherent masters, on release/acquire. Volatile access is not cache coherence.
pub trait Hardware {
    fn read(&self, register: u32) -> u32;
    fn write(&mut self, register: u32, value: u32);
    fn management(&mut self, value: u32);
    fn now(&self) -> u64;
    fn delay_us(&mut self, us: u32);
    fn physical(&self) -> u64;
    fn load(&self, offset: usize) -> u32;
    fn store(&mut self, offset: usize, value: u32);
    fn read_bytes(&self, offset: usize, out: &mut [u8]);
    fn write_bytes(&mut self, offset: usize, bytes: &[u8]);
    fn release(&mut self);
    fn acquire(&mut self);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub module: u32,
    pub design: u32,
    pub phy: u32,
    pub mac: [u8; 6],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Negotiated {
    pub link: Link,
    pub full_duplex: bool,
}
impl Negotiated {
    pub const DOWN: Self = Self {
        link: Link { up: false, mbps: 0 },
        full_duplex: false,
    };
}
pub fn valid_mac(mac: [u8; 6]) -> bool {
    mac[0] & 1 == 0 && mac != [0; 6] && mac != [255; 6]
}
pub fn mdc_divider(pclk: u64) -> Result<u32, Error> {
    if pclk == 0 || pclk > 560_000_000 {
        return Err(Error::InvalidClock);
    }
    let index = [
        20_000_000,
        40_000_000,
        80_000_000,
        120_000_000,
        160_000_000,
        240_000_000,
        320_000_000,
        560_000_000,
    ]
    .iter()
    .position(|&max| pclk <= max)
    .unwrap();
    Ok((index as u32) << 18)
}
pub fn maintenance(phy: u8, reg: u8, data: Option<u16>) -> Result<u32, Error> {
    if phy > 31 || reg > 31 {
        return Err(Error::Address);
    }
    Ok(1 << 30
        | (if data.is_some() { 1 } else { 2 }) << 28
        | (phy as u32) << 23
        | (reg as u32) << 18
        | 2 << 16
        | data.unwrap_or(0) as u32)
}
/// IEEE 802.3 Clause22 autonegotiation common ability priority; never guesses
/// speed from BMCR when autonegotiation has not completed.
pub fn resolve(
    bmcr: u16,
    bmsr: u16,
    advert: u16,
    partner: u16,
    gig_control: u16,
    gig_status: u16,
) -> Result<Negotiated, Error> {
    if bmsr & 4 == 0 {
        return Ok(Negotiated::DOWN);
    }
    if bmcr & ((1 << 15) | (1 << 11) | (1 << 10)) != 0 {
        return Ok(Negotiated::DOWN);
    }
    let (mbps, full) = if bmcr & (1 << 12) != 0 {
        if bmsr & (1 << 5) == 0 {
            return Ok(Negotiated::DOWN);
        }
        if gig_control & (1 << 9) != 0 && gig_status & (1 << 11) != 0 {
            (1000, true)
        } else if gig_control & (1 << 8) != 0 && gig_status & (1 << 10) != 0 {
            (1000, false)
        } else {
            let common = advert & partner;
            if common & (1 << 8) != 0 {
                (100, true)
            } else if common & (1 << 7) != 0 {
                (100, false)
            } else if common & (1 << 6) != 0 {
                (10, true)
            } else if common & (1 << 5) != 0 {
                (10, false)
            } else {
                return Err(Error::LinkDown);
            }
        }
    } else {
        (
            if bmcr & (1 << 6) != 0 {
                1000
            } else if bmcr & (1 << 13) != 0 {
                100
            } else {
                10
            },
            bmcr & (1 << 8) != 0,
        )
    };
    Ok(Negotiated {
        link: Link { up: true, mbps },
        full_duplex: full,
    })
}

pub struct Gem<H: Hardware> {
    hw: H,
    pub identity: Identity,
    pub negotiated: Negotiated,
    rx: usize,
    tx_head: usize,
    tx_tail: usize,
    tx_count: usize,
    tx_since: [u64; TX_COUNT],
    running: bool,
    pub received: u64,
    pub transmitted: u64,
    pub dropped: u64,
}
impl<H: Hardware> Gem<H> {
    /// Probe does not publish DMA addresses or enable packet reception.
    pub fn probe(mut hw: H, pclk: u64, fallback: Option<[u8; 6]>) -> Result<Self, Error> {
        let module = hw.read(reg::MID);
        let design = hw.read(reg::DCFG1);
        if (module >> 16) & 0xfff < 2 || module == u32::MAX {
            return Err(Error::Identity);
        }
        // Claim firmware's queues only after a bounded halt. No reset of the PHY.
        halt(&mut hw)?;
        let mut mac = [0; 6];
        for i in 0..4 {
            let lo = hw.read(reg::SA1B + i * 8);
            let hi = hw.read(reg::SA1B + i * 8 + 4);
            let b = lo.to_le_bytes();
            let candidate = [b[0], b[1], b[2], b[3], hi as u8, (hi >> 8) as u8];
            if valid_mac(candidate) {
                mac = candidate;
                break;
            }
        }
        if !valid_mac(mac) {
            mac = fallback.filter(|m| valid_mac(*m)).ok_or(Error::Identity)?;
        }
        let width = match (design >> 25) & 7 {
            4 => 2,
            2 => 1,
            _ => 0,
        };
        // OETH v1 has no multicast membership RPC. As with the USB ECM
        // adapter, accept multicast so the existing IPv6 stack can use NDP.
        hw.write(reg::HASH_LOW, u32::MAX);
        hw.write(reg::HASH_HIGH, u32::MAX);
        hw.write(
            reg::NCFGR,
            mdc_divider(pclk)? | width << 21 | 1 << 17 | 1 << 6,
        );
        hw.write(reg::NCR, reg::MPE);
        let mut result = Self {
            hw,
            identity: Identity {
                module,
                design,
                phy: 0,
                mac,
            },
            negotiated: Negotiated::DOWN,
            rx: 0,
            tx_head: 0,
            tx_tail: 0,
            tx_count: 0,
            tx_since: [0; TX_COUNT],
            running: false,
            received: 0,
            transmitted: 0,
            dropped: 0,
        };
        let phy = (result.mdio_read(2)? as u32) << 16 | result.mdio_read(3)? as u32;
        if phy == 0 || phy == u32::MAX {
            return Err(Error::Identity);
        }
        result.identity.phy = phy;
        Ok(result)
    }
    fn wait_mdio(&mut self) -> Result<(), Error> {
        let end = self.hw.now().saturating_add(MDIO_TIMEOUT);
        loop {
            if self.hw.read(reg::NSR) & 4 != 0 {
                return Ok(());
            }
            if self.hw.now() >= end {
                // A scheduling gap after the busy sample can outlast MDIO completion.
                // Idle on this final read succeeds even if completion was late; busy times out
                // without a delay or a renewed 10 ms budget.
                // Controlled hardware comparison: results/five-mdio-observer-repair-20261109/.
                return if self.hw.read(reg::NSR) & 4 != 0 {
                    Ok(())
                } else {
                    Err(Error::Timeout)
                };
            }
            self.hw.delay_us(10)
        }
    }
    pub fn mdio_read(&mut self, register: u8) -> Result<u16, Error> {
        self.wait_mdio()?;
        self.hw.write(reg::MAN, maintenance(0, register, None)?);
        self.wait_mdio()?;
        Ok(self.hw.read(reg::MAN) as u16)
    }
    pub fn mdio_write(&mut self, register: u8, value: u16) -> Result<(), Error> {
        self.wait_mdio()?;
        self.hw
            .write(reg::MAN, maintenance(0, register, Some(value))?);
        self.wait_mdio()
    }
    pub fn update_link(&mut self) -> Result<bool, Error> {
        let bmcr = self.mdio_read(0)?;
        let _latched = self.mdio_read(1)?;
        let bmsr = self.mdio_read(1)?;
        let advert = self.mdio_read(4)?;
        let partner = self.mdio_read(5)?;
        let (gc, gs) = if bmsr & (1 << 8) != 0 {
            (self.mdio_read(9)?, self.mdio_read(10)?)
        } else {
            (0, 0)
        };
        let next = resolve(bmcr, bmsr, advert, partner, gc, gs)?;
        if next == self.negotiated {
            return Ok(false);
        }
        // Never change active clocks while a DMA packet is in flight.
        if self.running {
            self.stop()?;
        }
        let mut cfg = self.hw.read(reg::NCFGR) & !((1 << 10) | 3);
        if next.full_duplex {
            cfg |= 2
        }
        if next.link.mbps == 100 {
            cfg |= 1
        }
        if next.link.mbps == 1000 {
            cfg |= 1 << 10
        }
        self.hw.management(u32::from(next.link.mbps != 1000));
        self.hw.write(reg::NCFGR, cfg);
        self.negotiated = next;
        Ok(true)
    }
    pub fn start(&mut self) -> Result<(), Error> {
        if self.running {
            return Ok(());
        }
        if !self.negotiated.link.up {
            return Err(Error::LinkDown);
        }
        let base = self.hw.physical();
        if base & 4095 != 0
            || base
                .checked_add(DMA_BYTES as u64)
                .is_none_or(|end| end > 1u64 << 32)
        {
            return Err(Error::Address);
        }
        self.hw.write(reg::IDR, u32::MAX);
        self.hw.write(reg::TSR, u32::MAX);
        self.hw.write(reg::RSR, u32::MAX);
        let _ = self.hw.read(reg::ISR);
        if self.identity.design & (1 << 23) == 0 {
            self.hw.write(reg::ISR, u32::MAX);
        }
        self.hw.write(reg::RXCUT, 0);
        for i in 0..RX_COUNT {
            self.hw.store(RX_DESC + i * 8 + 4, 0);
            self.hw.store(
                RX_DESC + i * 8,
                (base + (RX_DATA + i * BUFFER) as u64) as u32
                    | if i + 1 == RX_COUNT { 2 } else { 0 },
            );
        }
        for i in 0..TX_COUNT {
            self.hw.store(
                TX_DESC + i * 8,
                (base + (TX_DATA + i * BUFFER) as u64) as u32,
            );
            self.hw.store(
                TX_DESC + i * 8 + 4,
                reg::USED | if i + 1 == TX_COUNT { reg::WRAP } else { 0 },
            );
        }
        let b = self.identity.mac;
        self.hw
            .write(reg::SA1B, u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        self.hw
            .write(reg::SA1B + 4, u16::from_le_bytes([b[4], b[5]]) as u32);
        // Unused station filters must not retain firmware identities.
        for i in 1..4 {
            self.hw.write(reg::SA1B + i * 8, 0);
            self.hw.write(reg::SA1B + i * 8 + 4, 0);
        }
        // 32-bit address mode, 2048-byte buffers, full packet SRAM, no offloads.
        self.hw.write(
            reg::DMACFG,
            16 | 3 << 8 | 1 << 10 | (BUFFER as u32 / 64) << 16,
        );
        self.hw.release();
        self.hw.write(reg::RBQPH, 0);
        self.hw.write(reg::TBQPH, 0);
        self.hw.write(reg::RBQP, (base + RX_DESC as u64) as u32);
        self.hw.write(reg::TBQP, (base + TX_DESC as u64) as u32);
        self.rx = 0;
        self.tx_head = 0;
        self.tx_tail = 0;
        self.tx_count = 0;
        self.hw.write(reg::NCR, reg::MPE | reg::TE | reg::RE);
        self.hw.write(reg::IER, reg::INTERRUPTS);
        self.running = true;
        Ok(())
    }
    pub fn reap(&mut self) -> Result<usize, Error> {
        let status = self.hw.read(reg::ISR);
        if self.identity.design & (1 << 23) == 0 {
            self.hw.write(reg::ISR, status);
        }
        if status & (1 << 11) != 0 {
            return Err(Error::DmaFault);
        }
        let mut count = 0;
        while self.tx_count > 0 {
            let ctrl = self.hw.load(TX_DESC + self.tx_tail * 8 + 4);
            if ctrl & reg::USED == 0 {
                if self.hw.now().saturating_sub(self.tx_since[self.tx_tail]) > TX_TIMEOUT {
                    return Err(Error::Timeout);
                }
                break;
            }
            self.hw.acquire();
            if ctrl & (7 << 27) != 0 {
                return Err(Error::TxFault);
            }
            self.tx_tail = (self.tx_tail + 1) % TX_COUNT;
            self.tx_count -= 1;
            self.transmitted += 1;
            count += 1;
        }
        // TSTART does nothing while the transmitter is still running. If it was just then reading a used descriptor, a
        // frame queued in that moment sits until the next one is sent, which for TCP may be a retransmission. Linux
        // macb_tx_restart does the same.
        if self.tx_count > 0 && self.hw.read(reg::TSR) & reg::TGO == 0 {
            self.hw
                .write(reg::NCR, reg::MPE | reg::TE | reg::RE | reg::TSTART);
        }
        Ok(count)
    }
    pub fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        if !self.running {
            return Err(Error::NotRunning);
        }
        if !(14..=1514).contains(&frame.len()) {
            return Err(Error::InvalidFrame);
        }
        self.reap()?;
        if self.tx_count == TX_COUNT {
            return Err(Error::QueueFull);
        }
        let index = self.tx_head;
        self.hw.write_bytes(TX_DATA + index * BUFFER, frame);
        self.hw.release();
        self.hw.store(
            TX_DESC + index * 8 + 4,
            frame.len() as u32 | reg::LAST | if index + 1 == TX_COUNT { reg::WRAP } else { 0 },
        );
        self.hw.release();
        self.tx_since[index] = self.hw.now();
        self.tx_head = (index + 1) % TX_COUNT;
        self.tx_count += 1;
        self.hw
            .write(reg::NCR, reg::MPE | reg::TE | reg::RE | reg::TSTART);
        Ok(())
    }
    /// Copy at most one complete frame and return descriptor ownership immediately.
    pub fn receive(&mut self, out: &mut [u8; 1514]) -> Result<Option<usize>, Error> {
        if !self.running {
            return Err(Error::NotRunning);
        }
        let desc = RX_DESC + self.rx * 8;
        let addr = self.hw.load(desc);
        if addr & 1 == 0 {
            return Ok(None);
        }
        self.hw.acquire();
        let ctrl = self.hw.load(desc + 4);
        let len = (ctrl & 0xfff) as usize;
        let valid = ctrl & (3 << 14) == 3 << 14 && (14..=1514).contains(&len);
        if valid {
            self.hw
                .read_bytes(RX_DATA + self.rx * BUFFER, &mut out[..len]);
            self.received += 1;
        } else {
            self.dropped += 1;
        }
        self.hw.store(desc + 4, 0);
        self.hw.release();
        self.hw.store(desc, addr & !1);
        self.hw.release();
        self.rx = (self.rx + 1) % RX_COUNT;
        Ok(if valid { Some(len) } else { None })
    }
    /// Success is the only authority to reclaim backing. On timeout callers must
    /// retain the DMA pin; the kernel's ledger also survives process death.
    pub fn stop(&mut self) -> Result<(), Error> {
        halt(&mut self.hw)?;
        self.running = false;
        self.hw.write(reg::RBQP, 0);
        self.hw.write(reg::TBQP, 0);
        self.hw.acquire();
        Ok(())
    }
    pub fn hardware(&self) -> &H {
        &self.hw
    }
    pub fn hardware_mut(&mut self) -> &mut H {
        &mut self.hw
    }
    pub fn running(&self) -> bool {
        self.running
    }
    pub fn pending_transmit(&self) -> usize {
        self.tx_count
    }
}
fn halt<H: Hardware>(hw: &mut H) -> Result<(), Error> {
    hw.write(reg::IDR, u32::MAX);
    let ctrl = hw.read(reg::NCR);
    hw.write(reg::NCR, (ctrl & !reg::RE) | reg::THALT);
    let end = hw.now().saturating_add(TX_TIMEOUT);
    while hw.read(reg::TSR) & reg::TGO != 0 {
        if hw.now() >= end {
            return Err(Error::Timeout);
        }
        hw.delay_us(10)
    }
    hw.write(reg::NCR, reg::MPE);
    if hw.read(reg::NCR) & (reg::RE | reg::TE) != 0 {
        return Err(Error::DmaFault);
    }
    // Linux macb_reset_hw and U-Boot _macb_halt disable RE/TE before
    // reclaim. The bounded readback orders the disable before memory reuse.
    hw.delay_us(100);
    hw.acquire();
    Ok(())
}
#[cfg(test)]
mod tests;
