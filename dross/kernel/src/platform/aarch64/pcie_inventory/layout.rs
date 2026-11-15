//! Passive J413/T8112 PCIe topology admission. No MMIO or power operations.
//! Primary definitions: pcid/apple/UPSTREAM.json; source/CPU gates in
//! results/apple-m2/20261110-preflight/wifi-hw/.
use fdt::{Fdt, node::FdtNode};

pub const PAGE: u64 = 4096;
/// J413's expected values (the board check); everything else reads the tree.
pub const ECAM: u64 = 0x690000000;
pub const PORT0: u64 = 0x681000000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotJ413,
    Host,
    Registers,
    Bus,
    Port,
    Wifi,
    Bluetooth,
    Power,
    Gpio,
    Dart,
    Msi,
    Ranges,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub name: &'static str,
    pub base: u64,
}
/// One `ranges` entry: PCI bus addresses `bus..bus + size` reach the CPU at `cpu`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciRange {
    pub bus: u64,
    pub cpu: u64,
    pub size: u64,
}
impl PciRange {
    /// The CPU address of `size` bytes at `offset` into the range, if they fit.
    pub fn cpu_at(&self, offset: u64, size: u64) -> Option<u64> {
        (offset.checked_add(size)? <= self.size).then_some(self.cpu + offset)
    }
}
/// The PCIe host's addresses and interrupts, read from the tree once the checks in `inspect` pin it to J413.
/// The kernel's PCIe DMA group, its interrupt reservation and the DART exclusion all use these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// The PMGR block holding the PCIe power-state words.
    pub pmgr: u64,
    /// Configuration space (`config`), the root complex (`rc`) and port 0's registers (`port0`).
    pub ecam: u64,
    pub rc: u64,
    pub port: u64,
    /// Port 0's DART (base, size) and its interrupt; port 0's own interrupt.
    pub dart: (u64, u64),
    pub dart_irq: u32,
    pub port_irq: u32,
    /// The first AIC source of `msi-ranges` and how many follow.
    pub msi: (u32, u32),
    /// Port 0's secondary bus, where the Wi-Fi and Bluetooth functions sit.
    pub bus: u8,
}
impl Geometry {
    pub fn is_msi(&self, source: u32) -> bool {
        source.checked_sub(self.msi.0).is_some_and(|i| i < self.msi.1)
    }
    pub fn owns_irq(&self, source: u32) -> bool {
        source == self.port_irq || source == self.dart_irq || self.is_msi(source)
    }
    /// Every AIC source the PCIe group reserves: port, DART, then the MSI vectors.
    pub fn sources(&self) -> impl Iterator<Item = u32> + Clone {
        [self.port_irq, self.dart_irq].into_iter().chain(self.msi.0..self.msi.0 + self.msi.1)
    }
    pub fn overlaps_dart(&self, base: u64, len: u64) -> bool {
        base < self.dart.0 + self.dart.1 && base.saturating_add(len) > self.dart.0
    }
    /// The secondary bus's configuration space: one MB per bus.
    pub fn bus_config(&self) -> (u64, u64) {
        (self.ecam + ((self.bus as u64) << 20), 1 << 20)
    }
    /// Bus/device/function numbers on the secondary bus.
    pub fn owns_bdf(&self, bdf: u16) -> bool {
        bdf >> 8 == self.bus as u16
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub geometry: Geometry,
    pub windows: [Window; 4],
    pub power_domain_count: u8,
    pub pwren_binding: bool,
    /// The host bridge's 32-bit memory range, from `ranges` (endpoint BARs live here).
    pub memory: PciRange,
    /// The first AIC source of `msi-ranges` and how many follow.
    pub msi_first: u32,
    pub msi_count: u32,
}
fn compatible(node: &FdtNode<'_, '_>, name: &str) -> bool {
    node.compatible()
        .is_some_and(|c| c.all().any(|s| s == name))
}
fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok")
}
fn word(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn cells(node: &FdtNode<'_, '_>, name: &str, expected: &[u32]) -> bool {
    node.property(name).is_some_and(|p| {
        p.value.len() == 4 * expected.len()
            && expected
                .iter()
                .enumerate()
                .all(|(i, v)| word(p.value, i * 4) == Some(*v))
    })
}
fn reg(node: &FdtNode<'_, '_>, base: u64, size: u64) -> bool {
    node.reg().is_some_and(|mut r| {
        r.next()
            .is_some_and(|v| v.starting_address as u64 == base && v.size == Some(size as usize))
            && r.next().is_none()
    })
}
fn domain(tree: &Fdt<'_>, handle: u32, offset: u64, label: &str) -> bool {
    tree.all_nodes()
        .filter(|n| compatible(n, "apple,t8112-pmgr"))
        .any(|pmgr| {
            reg(&pmgr, 0x23b700000, 0x14000)
                && pmgr.children().any(|node| {
                    node.property("phandle").and_then(|p| p.as_usize()) == Some(handle as usize)
                        && compatible(&node, "apple,t8112-pmgr-pwrstate")
                        && reg(&node, offset, 4)
                        && node.property("label").and_then(|p| p.as_str()) == Some(label)
                        && cells(&node, "#power-domain-cells", &[0])
                })
        })
}
pub fn inspect(tree: &Fdt<'_>) -> Result<Layout, Error> {
    let root = tree.find_node("/").ok_or(Error::NotJ413)?;
    if !compatible(&root, "apple,j413") || !compatible(&root, "apple,t8112") {
        return Err(Error::NotJ413);
    }
    let host = tree.find_node("/soc/pcie@690000000").ok_or(Error::Host)?;
    if !enabled(&host) || !compatible(&host, "apple,t8112-pcie") || !compatible(&host, "apple,pcie")
    {
        return Err(Error::Host);
    }
    if host.property("reg-names").map(|p| p.value)
        != Some(b"config\0rc\0port0\0port1\0port2\0port3\0".as_slice())
    {
        return Err(Error::Registers);
    }
    let expected = [
        (ECAM, 0x1000000),
        (0x680000000, 0x100000),
        (PORT0, 0x4000),
        (0x682000000, 0x4000),
        (0x683000000, 0x4000),
        (0x684000000, 0x4000),
    ];
    let mut regs = host.reg().ok_or(Error::Registers)?;
    for (base, size) in expected {
        let r = regs.next().ok_or(Error::Registers)?;
        if r.starting_address as u64 != base || r.size != Some(size as usize) {
            return Err(Error::Registers);
        }
    }
    if regs.next().is_some()
        || !cells(&host, "#address-cells", &[3])
        || !cells(&host, "#size-cells", &[2])
        || !cells(&host, "bus-range", &[0, 4])
    {
        return Err(Error::Bus);
    }
    let port = host
        .children()
        .find(|n| n.name == "pci@0,0")
        .ok_or(Error::Port)?;
    if !enabled(&port)
        || !cells(&port, "reg", &[0, 0, 0, 0, 0])
        || !cells(&port, "bus-range", &[1, 1])
        || !cells(&port, "#address-cells", &[3])
        || !cells(&port, "#size-cells", &[2])
    {
        return Err(Error::Port);
    }
    let wifi = port
        .children()
        .find(|n| n.name == "wifi@0,0")
        .ok_or(Error::Wifi)?;
    if !enabled(&wifi)
        || !compatible(&wifi, "pci14e4,4433")
        || !cells(&wifi, "reg", &[0x10000, 0, 0, 0, 0])
        || wifi.property("brcm,board-type").and_then(|p| p.as_str()) != Some("apple,hokkaido")
    {
        return Err(Error::Wifi);
    }
    let bt = port
        .children()
        .find(|n| n.name == "bluetooth@0,1")
        .ok_or(Error::Bluetooth)?;
    if !enabled(&bt)
        || !compatible(&bt, "pci14e4,5f71")
        || !cells(&bt, "reg", &[0x10100, 0, 0, 0, 0])
    {
        return Err(Error::Bluetooth);
    }
    let power = host.property("power-domains").ok_or(Error::Power)?.value;
    // The qualified 067c5c24 boot DTB names GP only; newer pinned Aurora adds
    // ST. Both retain the same passive pages; neither grants a power operation.
    if !matches!(power.len(), 4 | 8)
        || !domain(tree, word(power, 0).ok_or(Error::Power)?, 0x400, "apcie_gp")
        || (power.len() == 8
            && !domain(tree, word(power, 4).ok_or(Error::Power)?, 0x450, "apcie_st"))
    {
        return Err(Error::Power);
    }
    let reset = port.property("reset-gpios").ok_or(Error::Gpio)?.value;
    if reset.len() != 12 || word(reset, 4) != Some(166) || word(reset, 8) != Some(1) {
        return Err(Error::Gpio);
    }
    let reset_owner = tree
        .find_phandle(word(reset, 0).ok_or(Error::Gpio)?)
        .ok_or(Error::Gpio)?;
    if !compatible(&reset_owner, "apple,t8112-pinctrl")
        || !cells(&reset_owner, "#gpio-cells", &[2])
        || !reg(&reset_owner, 0x23c100000, 0x100000)
    {
        return Err(Error::Gpio);
    }
    // The 067c5c24 boot cohort has no PWREN binding. Inventory remains RO and
    // grants no power endpoint; do not silently synthesize the missing GPIO.
    let pwren_binding = if let Some(property) = port.property("pwren-gpios") {
        let pwren = property.value;
        if pwren.len() != 12 || word(pwren, 4) != Some(13) || word(pwren, 8) != Some(0) {
            return Err(Error::Gpio);
        }
        let owner = tree
            .find_phandle(word(pwren, 0).ok_or(Error::Gpio)?)
            .ok_or(Error::Gpio)?;
        if !compatible(&owner, "apple,smc-gpio") || !cells(&owner, "#gpio-cells", &[2]) {
            return Err(Error::Gpio);
        }
        true
    } else {
        false
    };
    let mapping = host.property("iommu-map").ok_or(Error::Dart)?.value;
    if mapping.len() != 64
        || word(mapping, 0) != Some(0x100)
        || word(mapping, 8) != Some(0)
        || word(mapping, 12) != Some(1)
        || !cells(&host, "iommu-map-mask", &[0xff00])
    {
        return Err(Error::Dart);
    }
    for index in 0..4 {
        let offset = index * 16;
        if word(mapping, offset) != Some((index as u32 + 1) * 0x100)
            || word(mapping, offset + 8) != Some(index as u32)
            || word(mapping, offset + 12) != Some(1)
        {
            return Err(Error::Dart);
        }
        let handle = word(mapping, offset + 4).ok_or(Error::Dart)?;
        if handle == 0 || (0..index).any(|other| word(mapping, other * 16 + 4) == Some(handle)) {
            return Err(Error::Dart);
        }
    }
    let dart = tree
        .find_phandle(word(mapping, 4).ok_or(Error::Dart)?)
        .ok_or(Error::Dart)?;
    if !compatible(&dart, "apple,t8110-dart")
        || !reg(&dart, 0x681008000, 0x4000)
        || !cells(&dart, "#iommu-cells", &[1])
        || !cells(&dart, "interrupts", &[0, 782, 4])
    {
        return Err(Error::Dart);
    }
    let aic = host.interrupt_parent().ok_or(Error::Msi)?;
    let aic_id = aic
        .property("phandle")
        .and_then(|p| p.as_usize())
        .ok_or(Error::Msi)? as u32;
    if !compatible(&aic, "apple,aic2")
        || !cells(
            &host,
            "interrupts",
            &[0, 781, 4, 0, 784, 4, 0, 787, 4, 0, 790, 4],
        )
        || !cells(&host, "msi-ranges", &[aic_id, 0, 793, 1, 32])
        || dart
            .interrupt_parent()
            .and_then(|n| n.property("phandle"))
            .and_then(|p| p.as_usize())
            != Some(aic_id as usize)
        || host.property("msi-controller").is_none()
    {
        return Err(Error::Msi);
    }
    let ranges = host.property("ranges").ok_or(Error::Ranges)?.value;
    let expected_ranges = [
        0x43000000, 6, 0xa0000000, 6, 0xa0000000, 0, 0x20000000, 0x02000000, 0, 0xc0000000, 6,
        0xc0000000, 0, 0x40000000,
    ];
    if ranges.len() != 56
        || !expected_ranges
            .iter()
            .enumerate()
            .all(|(i, v)| word(ranges, i * 4) == Some(*v))
    {
        return Err(Error::Ranges);
    }
    // The values below are read from the tree, which the checks above pin to J413 (the board check); every grant
    // and driver value derives from them, not from separate literals.
    let cells64 = |b: &[u8], at: usize| Some((word(b, at)? as u64) << 32 | word(b, at + 4)? as u64);
    let memory = PciRange {
        bus: cells64(ranges, 8 * 4).ok_or(Error::Ranges)?,
        cpu: cells64(ranges, 10 * 4).ok_or(Error::Ranges)?,
        size: cells64(ranges, 12 * 4).ok_or(Error::Ranges)?,
    };
    let msi = host.property("msi-ranges").ok_or(Error::Msi)?.value;
    let (msi_first, msi_count) = (word(msi, 2 * 4).ok_or(Error::Msi)?, word(msi, 4 * 4).ok_or(Error::Msi)?);
    let host_reg = |index: usize| host.reg().and_then(|mut r| r.nth(index)).map(|r| r.starting_address as u64);
    let dart_reg = dart.reg().and_then(|mut r| r.next()).ok_or(Error::Dart)?;
    // The PMGR block holding the host's first power domain (checked above to be apcie_gp at 0x23b700000).
    let gp = word(power, 0).ok_or(Error::Power)? as usize;
    let pmgr = tree
        .all_nodes()
        .find(|n| {
            compatible(n, "apple,t8112-pmgr")
                && n.children().any(|c| c.property("phandle").and_then(|p| p.as_usize()) == Some(gp))
        })
        .and_then(|n| n.reg()?.next())
        .ok_or(Error::Power)?;
    let geometry = Geometry {
        pmgr: pmgr.starting_address as u64,
        ecam: host_reg(0).ok_or(Error::Registers)?,
        rc: host_reg(1).ok_or(Error::Registers)?,
        port: host_reg(2).ok_or(Error::Registers)?,
        dart: (dart_reg.starting_address as u64, dart_reg.size.ok_or(Error::Dart)? as u64),
        dart_irq: word(dart.property("interrupts").ok_or(Error::Dart)?.value, 4).ok_or(Error::Dart)?,
        port_irq: word(host.property("interrupts").ok_or(Error::Msi)?.value, 4).ok_or(Error::Msi)?,
        msi: (msi_first, msi_count),
        bus: word(port.property("bus-range").ok_or(Error::Port)?.value, 0).ok_or(Error::Port)? as u8,
    };
    // Configuration pages: the root port's (bus 0) and the two functions' on the secondary bus.
    let (bus, _) = geometry.bus_config();
    Ok(Layout {
        geometry,
        windows: [
            Window {
                name: "port0",
                base: geometry.port,
            },
            Window {
                name: "root",
                base: geometry.ecam,
            },
            Window {
                name: "wifi",
                base: bus,
            },
            Window {
                name: "bluetooth",
                base: bus + PAGE,
            },
        ],
        power_domain_count: (power.len() / 4) as u8,
        pwren_binding,
        memory,
        msi_first,
        msi_count,
    })
}
