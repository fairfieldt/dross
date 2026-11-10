//! Exact Deck LPC fabric policy, independent of kernel/MMIO implementation.
//! Master-clear establishes unused-controller reset state, not a claim that an
//! arbitrary active fabric transaction has been drained. No ISA clients exist.
pub const LPC_BDF: u16 = 0x00a3;
pub const LPC_ID: u32 = 0x790e1022;
pub const LPC_CLASS_REV: u32 = 0x06010051;
pub const LPC_SUBSYSTEM: u32 = 0x17761e44;
pub const SPI_BASE: u32 = 0xfec10000;
pub const ESPI_MASTER_CAP: u32 = 0xe649e91f;
pub const ESPI_SLAVE_GENERAL: u32 = 0x9b2c000f;
pub const ESPI_SLAVE_PERIPHERAL: u32 = 0x1113;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlaveConfig {
    pub general: u32,
    pub peripheral: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Identity,
    Layout,
    Decode,
    No8237,
    RomActive,
    EspiUnknown,
    EspiReset,
    EspiPermission,
    EspiQuery,
    GateReadback,
    MaskReadback,
    Changed,
}
pub trait Io {
    fn cfg8(&mut self, offset: u16) -> u8;
    fn cfg32(&mut self, offset: u16) -> u32;
    fn write_cfg8(&mut self, offset: u16, value: u8);
    fn pm8(&mut self, offset: u16) -> u8;
    fn espi32(&mut self, offset: u16) -> u32;
    fn in8(&mut self, port: u16) -> u8;
    fn out8(&mut self, port: u16, value: u8);
    /// A new bounded query through the retained, exclusive command owner.
    /// Historical/cached data is not an implementation of this operation.
    fn fresh_slave_configuration(&mut self) -> Result<SlaveConfig, Error>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub command: u8,
    pub control40: u8,
    pub control78: u8,
    pub spi: u32,
    pub rom_control: u32,
    pub pm_decode: u8,
    pub pm_isa: u8,
    pub page87: u8,
    pub espi_cap: u32,
    pub espi_control: u32,
    pub mask1: u8,
    pub mask2: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proof {
    pub spi: u32,
    pub espi_cap: u32,
    pub slave: SlaveConfig,
}
pub fn observe(io: &mut impl Io) -> Snapshot {
    Snapshot {
        command: io.cfg8(4),
        control40: io.cfg8(0x40),
        control78: io.cfg8(0x78),
        spi: io.cfg32(0xa0),
        rom_control: io.cfg32(0xb8),
        pm_decode: io.pm8(0),
        pm_isa: io.pm8(4),
        page87: io.in8(0x87),
        espi_cap: io.espi32(0x2c),
        espi_control: io.espi32(0x34),
        mask1: io.in8(0x0f),
        mask2: io.in8(0xde),
    }
}
fn identity(io: &mut impl Io) -> Result<(), Error> {
    if io.cfg32(0) != LPC_ID || io.cfg32(8) != LPC_CLASS_REV || io.cfg32(0x2c) != LPC_SUBSYSTEM {
        return Err(Error::Identity);
    }
    // No standard capability list, and BAR0 is a write-only IOAPIC base: never
    // probe, save, clear or restore it as a normal PCI endpoint BAR.
    if io.cfg8(0x0e) != 0x80
        || io.cfg8(0x34) != 0
        || io.cfg8(6) & 0x10 != 0
        || io.cfg8(4) & 0xf != 0xf
    {
        return Err(Error::Layout);
    }
    Ok(())
}
fn prerequisites(io: &mut impl Io, s: Snapshot) -> Result<Proof, Error> {
    if s.spi & 0xffffff00 != SPI_BASE {
        return Err(Error::Layout);
    }
    // Decode must be proved, never enabled speculatively merely to make an
    // absent/clock-gated controller look idle through open-bus reads.
    if s.pm_decode & 4 == 0 || s.pm_isa & 2 == 0 {
        return Err(Error::Decode);
    }
    // Linux uses this non-POST DMA page register to detect removed i8237 IP.
    if s.page87 == 0xff {
        return Err(Error::No8237);
    }
    if s.rom_control & 3 != 0 {
        return Err(Error::RomActive);
    }
    if s.espi_cap != ESPI_MASTER_CAP {
        return Err(Error::EspiUnknown);
    }
    // Do not disable an unknown owner or reset the EC/eSPI virtual-wire state.
    if s.espi_control & 1 != 0 {
        return Err(Error::EspiReset);
    }
    let slave = io.fresh_slave_configuration()?;
    if slave.general != ESPI_SLAVE_GENERAL
        || slave.peripheral != ESPI_SLAVE_PERIPHERAL
        || slave.peripheral & 4 != 0
        || slave.peripheral & 3 != 3
    {
        return Err(Error::EspiPermission);
    }
    Ok(Proof {
        spi: s.spi,
        espi_cap: s.espi_cap,
        slave,
    })
}
pub fn probe(io: &mut impl Io) -> Result<(Snapshot, Proof), Error> {
    identity(io)?;
    let snapshot = observe(io);
    let proof = prerequisites(io, snapshot)?;
    Ok((snapshot, proof))
}
pub fn check(io: &mut impl Io, proof: Proof) -> Result<(), Error> {
    identity(io)?;
    let s = observe(io);
    let actual = prerequisites(io, s)?;
    if actual != proof {
        return Err(Error::Changed);
    }
    if s.control40 & 4 != 0 || s.control78 & 4 != 0 {
        return Err(Error::GateReadback);
    }
    // AMD documents these as RW general mask registers. Only the four channel
    // mask bits are relevant; status/TC registers are never read as idle proof.
    if s.mask1 & 15 != 15 || s.mask2 & 15 != 15 {
        return Err(Error::MaskReadback);
    }
    Ok(())
}
pub fn park(io: &mut impl Io, previous: Option<Proof>) -> Result<Proof, Error> {
    identity(io)?;
    let initial = observe(io);
    let proof = prerequisites(io, initial)?;
    if previous.is_some_and(|p| p != proof) {
        return Err(Error::Changed);
    }
    for (offset, old) in [(0x40, initial.control40), (0x78, initial.control78)] {
        if old & 4 != 0 {
            io.write_cfg8(offset, old & !4);
        }
        let got = io.cfg8(offset);
        // Preserve ROM sharing, semaphore, pin pull and other unrelated
        // controls. Config40 bit6 is an asynchronous read-only EC semaphore.
        let mask = if offset == 0x40 { 0x3f } else { 0xff };
        if got & 4 != 0 || (got ^ (old & !4)) & mask != 0 {
            return Err(Error::GateReadback);
        }
    }
    // Stop external requests at the fabric before resetting both unused
    // legacy controllers. Mask the master/cascade first; clear software
    // requests with master-clear, then leave every channel/cascade masked.
    io.out8(0xde, 15);
    io.out8(0x0f, 15);
    io.out8(0xda, 0);
    io.out8(0x0d, 0);
    io.out8(0xde, 15);
    io.out8(0x0f, 15);
    check(io, proof)?;
    Ok(proof)
}
/// Once the owner exists, no userspace driver can program command/request/
/// mask/address/count registers behind it. POST/debug80..83 remains available.
pub fn controller_ports_overlap(base: u64, size: u64) -> bool {
    let Some(end) = base.checked_add(size) else {
        return true;
    };
    size != 0
        && [(0, 0x10), (0xc0, 0xe0)]
            .iter()
            .any(|&(start, limit)| base < limit && end > start)
}
pub fn configuration_page_overlaps(base: u64, size: u64) -> bool {
    let Some(end) = base.checked_add(size) else {
        return true;
    };
    size != 0 && base < 0xfec21000 && end > 0xfec20000
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Write {
        Cfg(u16, u8),
        Port(u16, u8),
    }
    struct Fake {
        cfg: [u8; 256],
        pm: [u8; 8],
        cap: u32,
        control: u32,
        ports: [u8; 256],
        writes: Vec<Write>,
        stuck_gate: bool,
        stuck_mask: bool,
        slave: SlaveConfig,
        query_failed: bool,
        query_count: usize,
    }
    impl Fake {
        fn new() -> Self {
            let mut f = Self {
                cfg: [0; 256],
                pm: [0; 8],
                cap: ESPI_MASTER_CAP,
                control: 0x2ff00,
                ports: [0; 256],
                writes: Vec::new(),
                stuck_gate: false,
                stuck_mask: false,
                slave: SlaveConfig {
                    general: ESPI_SLAVE_GENERAL,
                    peripheral: ESPI_SLAVE_PERIPHERAL,
                },
                query_failed: false,
                query_count: 0,
            };
            for (at, value) in [
                (0, LPC_ID),
                (8, LPC_CLASS_REV),
                (0x2c, LPC_SUBSYSTEM),
                (0xa0, SPI_BASE | 2),
                (0xb8, 0x336d0004),
            ] {
                f.cfg[at..at + 4].copy_from_slice(&value.to_le_bytes());
            }
            f.cfg[4] = 15;
            f.cfg[14] = 0x80;
            f.cfg[0x40] = 0x1c;
            f.cfg[0x78] = 0x94;
            f.pm[0] = 0xf7;
            f.pm[4] = 2;
            f
        }
    }
    impl Io for Fake {
        fn cfg8(&mut self, o: u16) -> u8 {
            self.cfg[o as usize]
        }
        fn cfg32(&mut self, o: u16) -> u32 {
            u32::from_le_bytes(self.cfg[o as usize..o as usize + 4].try_into().unwrap())
        }
        fn write_cfg8(&mut self, o: u16, v: u8) {
            self.writes.push(Write::Cfg(o, v));
            if !self.stuck_gate {
                self.cfg[o as usize] = v;
            }
        }
        fn pm8(&mut self, o: u16) -> u8 {
            self.pm[o as usize]
        }
        fn espi32(&mut self, o: u16) -> u32 {
            match o {
                0x2c => self.cap,
                0x34 => self.control,
                _ => panic!("unexpected eSPI access"),
            }
        }
        fn in8(&mut self, p: u16) -> u8 {
            self.ports[p as usize]
        }
        fn out8(&mut self, p: u16, v: u8) {
            self.writes.push(Write::Port(p, v));
            if !self.stuck_mask {
                self.ports[p as usize] = v;
            }
        }
        fn fresh_slave_configuration(&mut self) -> Result<SlaveConfig, Error> {
            self.query_count += 1;
            if self.query_failed {
                Err(Error::EspiQuery)
            } else {
                Ok(self.slave)
            }
        }
    }
    #[test]
    fn exact_park_closes_request_gates_before_reset_and_preserves_other_controls() {
        let mut f = Fake::new();
        let proof = park(&mut f, None).unwrap();
        assert_eq!(
            f.writes,
            vec![
                Write::Cfg(0x40, 0x18),
                Write::Cfg(0x78, 0x90),
                Write::Port(0xde, 15),
                Write::Port(0x0f, 15),
                Write::Port(0xda, 0),
                Write::Port(0x0d, 0),
                Write::Port(0xde, 15),
                Write::Port(0x0f, 15)
            ]
        );
        assert_eq!(f.cfg32(0xb8), 0x336d0004);
        assert_eq!(f.control, 0x2ff00);
        assert_eq!(check(&mut f, proof), Ok(()));
        let n = f.writes.len();
        check(&mut f, proof).unwrap();
        assert_eq!(
            f.writes.len(),
            n,
            "validation does not change DMA or power controls"
        );
    }
    #[test]
    fn unknown_and_active_independent_paths_refuse_before_any_write() {
        for (cap, control, rom, error) in [
            (0, 0, 4, Error::EspiUnknown),
            (u32::MAX, 0, 4, Error::EspiUnknown),
            (ESPI_MASTER_CAP, 1, 4, Error::EspiReset),
            (ESPI_MASTER_CAP, 0, 5, Error::RomActive),
            (ESPI_MASTER_CAP, 0, 6, Error::RomActive),
        ] {
            let mut f = Fake::new();
            f.cap = cap;
            f.control = control;
            f.cfg[0xb8..0xbc].copy_from_slice(&(rom as u32).to_le_bytes());
            assert_eq!(park(&mut f, None), Err(error));
            assert!(f.writes.is_empty());
        }
    }
    #[test]
    fn absent_decode_or_wrong_identity_is_not_idle() {
        let mut f = Fake::new();
        f.pm[0] &= !4;
        assert_eq!(park(&mut f, None), Err(Error::Decode));
        assert!(f.writes.is_empty());
        let mut f = Fake::new();
        f.ports[0x87] = 0xff;
        assert_eq!(park(&mut f, None), Err(Error::No8237));
        assert!(f.writes.is_empty());
        let mut f = Fake::new();
        f.cfg[8] = 0x50;
        assert_eq!(park(&mut f, None), Err(Error::Identity));
        assert!(f.writes.is_empty());
        let mut f = Fake::new();
        f.cfg[0xa0..0xa4].copy_from_slice(&0x10000002u32.to_le_bytes());
        assert_eq!(park(&mut f, None), Err(Error::Layout));
        assert!(f.writes.is_empty());
    }
    #[test]
    fn failed_gate_or_mask_readback_never_publishes_proof() {
        let mut f = Fake::new();
        f.stuck_gate = true;
        assert_eq!(park(&mut f, None), Err(Error::GateReadback));
        assert!(!f.writes.iter().any(|w| matches!(w, Write::Port(..))));
        let mut f = Fake::new();
        f.stuck_mask = true;
        assert_eq!(park(&mut f, None), Err(Error::MaskReadback));
    }
    #[test]
    fn changed_state_requires_fresh_explicit_wake_park_not_preflight_repair() {
        let mut f = Fake::new();
        let proof = park(&mut f, None).unwrap();
        f.cfg[0x40] |= 4;
        f.ports[0x0f] = 0;
        let n = f.writes.len();
        assert_eq!(check(&mut f, proof), Err(Error::GateReadback));
        assert_eq!(f.writes.len(), n);
        park(&mut f, Some(proof)).unwrap();
        check(&mut f, proof).unwrap();
        f.cfg[0xa0] ^= 0x10;
        let n = f.writes.len();
        assert_eq!(park(&mut f, Some(proof)), Err(Error::Changed));
        assert_eq!(f.writes.len(), n);
    }
    #[test]
    fn kernel_ownership_blocks_controller_programming_but_not_post_or_ec() {
        for (base, size) in [(0, 1), (15, 1), (14, 4), (0xc0, 1), (0xdf, 1), (0xbe, 4)] {
            assert!(controller_ports_overlap(base, size));
        }
        for (base, size) in [(0x10, 1), (0x60, 5), (0x80, 4), (0xe0, 1), (0x400, 0x80)] {
            assert!(!controller_ports_overlap(base, size));
        }
    }
    #[test]
    fn host_permission_requires_fresh_exact_slave_bme_zero_each_time() {
        let mut f = Fake::new();
        f.control = 0x12ff02;
        let proof = park(&mut f, None).unwrap();
        let count = f.query_count;
        let writes = f.writes.len();
        check(&mut f, proof).unwrap();
        assert_eq!(f.query_count, count + 1);
        assert_eq!(f.writes.len(), writes);
        f.slave.peripheral |= 4;
        assert_eq!(check(&mut f, proof), Err(Error::EspiPermission));
        for (general, peripheral) in [
            (0, 0),
            (u32::MAX, u32::MAX),
            (ESPI_SLAVE_GENERAL, 0x1117),
            (ESPI_SLAVE_GENERAL, 0x1111),
            (ESPI_SLAVE_GENERAL ^ 0x100, ESPI_SLAVE_PERIPHERAL),
        ] {
            let mut f = Fake::new();
            f.control = 0x12ff02;
            f.slave = SlaveConfig {
                general,
                peripheral,
            };
            assert_eq!(park(&mut f, None), Err(Error::EspiPermission));
            assert!(f.writes.is_empty());
        }
        let mut f = Fake::new();
        f.query_failed = true;
        assert_eq!(park(&mut f, None), Err(Error::EspiQuery));
        assert!(f.writes.is_empty());
    }
    #[test]
    fn espi_physical_reservation_covers_partial_overlaps_and_keeps_other_devices_available() {
        for (base, size) in [
            (0xfec20000, 0x1000),
            (0xfec1f000, 0x2000),
            (0xfec20800, 1),
            (0xfec20fff, 1),
        ] {
            assert!(configuration_page_overlaps(base, size));
        }
        for (base, size) in [
            (0xfec10000, 0x10000),
            (0xfec21000, 0x1000),
            (0xf8000000, 0x700000),
            (0xfed80000, 0x2000),
        ] {
            assert!(!configuration_page_overlaps(base, size));
        }
    }
}
