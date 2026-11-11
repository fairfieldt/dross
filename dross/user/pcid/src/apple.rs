//! Firmware-inherited T8112 ECAM inventory, separate from FU740 DesignWare.
//! These read routines never retarget iATU, size BARs, reset or program DMA/IRQs.
//! The `link` child is the separately scoped trusted cold-link gate.
//! Provenance/gates: results/apple-m2/20261110-preflight/wifi-hw/.
use alloc::vec::Vec;
pub mod link;
pub const PAGE: u64 = 4096;
pub const PORT_BASE: u64 = 0x681000000;
pub const ECAM_BASE: u64 = 0x690000000;
pub const ROOT_BDF: u16 = 0;
pub const WIFI_BDF: u16 = 0x100;
pub const BT_BDF: u16 = 0x101;
pub const PROFILE: u64 = 0x8112;
pub const VERSION: u64 = 1;
pub const LINKSTS: u16 = 0x208;
pub const APPCLK: u16 = 0x800;
pub const STATUS: u16 = 0x804;
pub const RESET: u16 = 0x814;
pub const RID2SID: u16 = 0x828;
pub const RID2SID_ENTRIES: usize = 64;
pub const MSICFG: u16 = 0x124;
pub const MSIADDR: u16 = 0x168;

/// OBJECT_INFO gates are checked before adopting or mapping a physical page.
pub const RESOURCE_RO_RIGHTS: u64 = 0x31;
pub fn readonly_resource(info: &[u64; 6], base: u64) -> bool {
    info[0] == 8
        && info[1] == RESOURCE_RO_RIGHTS
        && info[2] == PAGE
        && info[3] == 2
        && info[5] == base
}
pub fn readonly_memory(info: &[u64; 6]) -> bool {
    info[0] == 1 && info[2] == PAGE && info[1] & 9 == 9 && info[1] & 6 == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Scope,
    Read,
    CapabilityList,
    Identity,
    BridgeBus,
    Header,
    LinkChanged,
}
pub trait ReadHost {
    fn port32(&mut self, offset: u16) -> Result<u32, Error>;
    fn config32(&mut self, bdf: u16, offset: u16) -> Result<u32, Error>;
}
pub fn config_page(bdf: u16) -> Result<u64, Error> {
    if ![ROOT_BDF, WIFI_BDF, BT_BDF].contains(&bdf) {
        return Err(Error::Scope);
    }
    Ok(ECAM_BASE + ((bdf as u64) >> 8) * 0x100000 + ((bdf as u64) & 255) * PAGE)
}
pub fn config_offset(offset: u16) -> Result<u64, Error> {
    if offset & 3 != 0 || offset as u64 > PAGE - 4 {
        Err(Error::Scope)
    } else {
        Ok(offset as u64)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortState {
    pub link: u32,
    pub clock: u32,
    pub status: u32,
    pub reset: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkBlock {
    ClockOff,
    NotReady,
    ResetAsserted,
    Training,
    LinkDown,
}
impl PortState {
    pub fn read(host: &mut impl ReadHost) -> Result<Self, Error> {
        Ok(Self {
            clock: host.port32(APPCLK)?,
            status: host.port32(STATUS)?,
            reset: host.port32(RESET)?,
            link: host.port32(LINKSTS)?,
        })
    }
    pub fn block(self) -> Option<LinkBlock> {
        if self.clock & 1 == 0 {
            Some(LinkBlock::ClockOff)
        } else if self.status & 1 == 0 {
            Some(LinkBlock::NotReady)
        } else if self.reset & 1 == 0 {
            Some(LinkBlock::ResetAsserted)
        } else if self.link & 4 != 0 {
            Some(LinkBlock::Training)
        } else if self.link & 1 == 0 {
            Some(LinkBlock::LinkDown)
        } else {
            None
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub words: [u32; 16],
}
impl Header {
    pub fn read(host: &mut impl ReadHost, bdf: u16) -> Result<Self, Error> {
        config_page(bdf)?;
        let mut words = [0; 16];
        for (i, word) in words.iter_mut().enumerate() {
            *word = host.config32(bdf, (i * 4) as u16)?;
        }
        Ok(Self { words })
    }
    pub fn vendor(self) -> u16 {
        self.words[0] as u16
    }
    pub fn device(self) -> u16 {
        (self.words[0] >> 16) as u16
    }
    pub fn command(self) -> u16 {
        self.words[1] as u16
    }
    pub fn pci_revision(self) -> u8 {
        self.words[2] as u8
    }
    pub fn class(self) -> u32 {
        self.words[2] >> 8
    }
    pub fn header_type(self) -> u8 {
        (self.words[3] >> 16) as u8
    }
    pub fn absent(self) -> bool {
        matches!(self.vendor(), 0 | 0xffff)
    }
    pub fn bus_master_enabled(self) -> Option<bool> {
        (!self.absent()).then_some(self.command() & 4 != 0)
    }
    /// Values only. Determining a BAR's allocation size needs writes, which
    /// this owner does not perform; no BAR mapping is authorized by this data.
    pub fn raw_bars(self) -> [u32; 6] {
        self.words[4..10].try_into().unwrap()
    }
    pub fn validate_root(self) -> Result<(), Error> {
        if self.absent() || self.header_type() & 0x7f != 1 || self.class() >> 8 != 0x0604 {
            return Err(Error::Header);
        }
        let buses = self.words[6];
        if buses & 255 != 0
            || (buses >> 8) & 255 != 1
            || (buses >> 16) & 255 < 1
            || (buses >> 16) & 255 > 4
        {
            return Err(Error::BridgeBus);
        }
        Ok(())
    }
    pub fn validate_endpoint(self, bdf: u16) -> Result<(), Error> {
        let device = match bdf {
            WIFI_BDF => 0x4433,
            BT_BDF => 0x5f71,
            _ => return Err(Error::Scope),
        };
        if self.vendor() != 0x14e4 || self.device() != device || self.header_type() & 0x7f != 0 {
            return Err(Error::Identity);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capability {
    pub offset: u16,
    pub id: u8,
    pub next: u8,
    pub header: u32,
}
pub fn capabilities(
    host: &mut impl ReadHost,
    bdf: u16,
    header: Header,
) -> Result<Vec<Capability>, Error> {
    let mut result = Vec::new();
    if header.words[1] >> 16 & 0x10 == 0 {
        return Ok(result);
    }
    let mut at = (header.words[13] & 255) as u16;
    let mut seen = 0u64;
    while at != 0 {
        if at < 0x40 || at > 0xfc || at & 3 != 0 || result.len() >= 48 {
            return Err(Error::CapabilityList);
        }
        let bit = 1u64 << (at / 4);
        if seen & bit != 0 {
            return Err(Error::CapabilityList);
        }
        seen |= bit;
        let value = host.config32(bdf, at)?;
        let next = (value >> 8) as u8;
        result.push(Capability {
            offset: at,
            id: value as u8,
            next,
            header: value,
        });
        at = next as u16;
    }
    Ok(result)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inventory {
    pub port: PortState,
    pub blocked: Option<LinkBlock>,
    pub root: Option<Header>,
    pub wifi: Option<Header>,
    pub bluetooth: Option<Header>,
    pub wifi_caps: Vec<Capability>,
}
pub fn inventory(host: &mut impl ReadHost) -> Result<Inventory, Error> {
    let port = PortState::read(host)?;
    let blocked = port.block();
    let mut out = Inventory {
        port,
        blocked,
        root: None,
        wifi: None,
        bluetooth: None,
        wifi_caps: Vec::new(),
    };
    if blocked.is_some() {
        return Ok(out);
    }
    let root = Header::read(host, ROOT_BDF)?;
    out.root = Some(root);
    root.validate_root()?;
    // Recheck the port immediately before endpoint configuration reads. Link
    // loss never causes an attempt to train it or read a guessed downstream bus.
    let port = PortState::read(host)?;
    if let Some(reason) = port.block() {
        out.port = port;
        out.blocked = Some(reason);
        return Ok(out);
    }
    let wifi = Header::read(host, WIFI_BDF)?;
    out.wifi = Some(wifi);
    let bluetooth = Header::read(host, BT_BDF)?;
    out.bluetooth = Some(bluetooth);
    if !wifi.absent() {
        wifi.validate_endpoint(WIFI_BDF)?;
        out.wifi_caps = capabilities(host, WIFI_BDF, wifi)?;
    }
    if !bluetooth.absent() {
        bluetooth.validate_endpoint(BT_BDF)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_descriptors_keep_exact_readonly_scope() {
        let resource = [8, 0x31, PAGE, 2, 0, PORT_BASE];
        assert!(readonly_resource(&resource, PORT_BASE));
        for (word, value) in [
            (0, 1),
            (1, 0x33),
            (1, 0x35),
            (2, PAGE * 2),
            (3, 1),
            (5, PORT_BASE + PAGE),
        ] {
            let mut bad = resource;
            bad[word] = value;
            assert!(!readonly_resource(&bad, PORT_BASE));
        }
        let memory = [1, 0x39, PAGE, 0, 0, 0];
        assert!(readonly_memory(&memory));
        for (word, value) in [(0, 8), (1, 0x3b), (1, 0x3d), (1, 1), (2, PAGE * 2)] {
            let mut bad = memory;
            bad[word] = value;
            assert!(!readonly_memory(&bad));
        }
        assert_eq!(
            Header {
                words: [u32::MAX; 16]
            }
            .bus_master_enabled(),
            None
        );
    }
    struct Host {
        link: PortState,
        reads: Vec<(u16, u16)>,
        cycle: bool,
    }
    impl ReadHost for Host {
        fn port32(&mut self, o: u16) -> Result<u32, Error> {
            Ok(match o {
                APPCLK => self.link.clock,
                STATUS => self.link.status,
                RESET => self.link.reset,
                LINKSTS => self.link.link,
                _ => return Err(Error::Scope),
            })
        }
        fn config32(&mut self, bdf: u16, o: u16) -> Result<u32, Error> {
            self.reads.push((bdf, o));
            config_page(bdf)?;
            config_offset(o)?;
            Ok(match (bdf, o) {
                (ROOT_BDF, 0) => 0x1000106b,
                (ROOT_BDF, 8) => 0x06040001,
                (ROOT_BDF, 12) => 1 << 16,
                (ROOT_BDF, 24) => 0x00010100,
                (WIFI_BDF, 0) => 0x443314e4,
                (BT_BDF, 0) => 0x5f7114e4,
                (WIFI_BDF, 4) => 0x00100000,
                (WIFI_BDF, 0x34) => 0x40,
                (WIFI_BDF, 0x40) => {
                    if self.cycle {
                        0x4001
                    } else {
                        0x5001
                    }
                }
                (WIFI_BDF, 0x50) => 0x10,
                _ => 0,
            })
        }
    }
    fn ready() -> Host {
        Host {
            link: PortState {
                clock: 1,
                status: 1,
                reset: 1,
                link: 1,
            },
            reads: Vec::new(),
            cycle: false,
        }
    }
    #[test]
    fn blocked_link_never_reads_configuration_or_changes_any_register() {
        for (clock, status, reset, link) in [
            (0, 1, 1, 1),
            (1, 0, 1, 1),
            (1, 1, 0, 1),
            (1, 1, 1, 5),
            (1, 1, 1, 0),
        ] {
            let mut h = ready();
            h.link = PortState {
                clock,
                status,
                reset,
                link,
            };
            let result = inventory(&mut h).unwrap();
            assert!(result.blocked.is_some());
            assert!(h.reads.is_empty());
        }
        // L2 bit6 is recorded status/history, not a quiescence or current
        // low-power proof. Source config guard uses UP/BUSY bits.
        let mut h = ready();
        h.link.link = 0x41;
        assert!(inventory(&mut h).unwrap().blocked.is_none());
    }
    #[test]
    fn exact_ecam_pages_header_fields_and_bounded_capability_walk() {
        assert_eq!(config_page(WIFI_BDF), Ok(0x690100000));
        assert_eq!(config_page(BT_BDF), Ok(0x690101000));
        assert_eq!(config_page(0x108), Err(Error::Scope));
        assert!(config_offset(4096).is_err());
        assert!(config_offset(3).is_err());
        let mut h = ready();
        let result = inventory(&mut h).unwrap();
        let wifi = result.wifi.unwrap();
        assert_eq!(
            (wifi.vendor(), wifi.device(), wifi.pci_revision()),
            (0x14e4, 0x4433, 0)
        );
        assert_eq!(result.wifi_caps.len(), 2);
        assert!(
            h.reads
                .iter()
                .all(|(b, o)| [ROOT_BDF, WIFI_BDF, BT_BDF].contains(b) && *o <= 0xfc)
        );
        let mut h = ready();
        h.cycle = true;
        assert_eq!(inventory(&mut h), Err(Error::CapabilityList));
    }
}
