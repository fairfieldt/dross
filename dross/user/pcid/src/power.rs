//! Private PCI suspend boundary. Linux pci.c save/restore is the ordering
//! reference; configuration status and unknown vendor registers are never replayed.
use alloc::vec::Vec;

pub const REQUEST_LEN: usize = 16;
pub const REPLY_LEN: usize = 32;
/// On the private coordinator channel, attest that the kernel did not enter
/// the DMA/CPU boundary. Restore configuration with BME off; Thaw is separate.
pub const CANCEL_RESTORE: u8 = 5;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Running,
    Frozen,
    Restored,
    Quarantined,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Stage {
    None,
    Preflight,
    Mask,
    BusMasterOff,
    Identity,
    D0,
    Bars,
    Controls,
    Interrupts,
    Thaw,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Request,
    State,
    Topology,
    Capability,
    Unsupported,
    Identity,
    Readback,
    Mapping,
    Retention,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub error: Error,
    pub bdf: u16,
    pub offset: u16,
}
type Result<T> = core::result::Result<T, Fault>;
fn fault(error: Error, bdf: u16, offset: u16) -> Fault {
    Fault { error, bdf, offset }
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub opcode: u8,
    pub iommu_ready: bool,
    pub epoch: u64,
}
impl Request {
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != REQUEST_LEN
            || &bytes[..4] != b"PPM1"
            || bytes[5] & !1 != 0
            || bytes[6..8] != [0, 0]
            || !(1..=CANCEL_RESTORE).contains(&bytes[4])
            || (bytes[4] == CANCEL_RESTORE && bytes[5] != 0)
        {
            return None;
        }
        Some(Self {
            opcode: bytes[4],
            iommu_ready: bytes[5] & 1 != 0,
            epoch: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
        })
    }
}
#[cfg(test)]
mod tests;
/// Resource identities are copied for verification, never closed or reallocated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retention {
    pub owner: Option<usize>,
    pub domain: Option<u32>,
    pub irqs: Vec<u32>,
}
#[derive(Clone, Debug)]
pub struct Function {
    pub bdf: u16,
    pub kernel_owned: bool,
    pub retention: Retention,
}
pub trait Host {
    fn root_bus(&self) -> u8 {
        0
    }
    fn read(&mut self, bdf: u16, offset: u16, width: u8) -> u32;
    fn write(&mut self, bdf: u16, offset: u16, width: u8, value: u32);
    fn table_read(&mut self, bdf: u16, entry: u16, word: u8) -> Option<u32>;
    fn table_write(&mut self, bdf: u16, entry: u16, word: u8, value: u32) -> bool;
    fn delay_ms(&mut self, ms: u32);
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Register {
    offset: u16,
    width: u8,
    value: u32,
    mask: u32,
    w1c: u32,
}
fn reg(host: &mut impl Host, bdf: u16, offset: u16, width: u8, mask: u32) -> Register {
    Register {
        offset,
        width,
        value: host.read(bdf, offset, width),
        mask,
        w1c: 0,
    }
}
fn restore(host: &mut impl Host, bdf: u16, r: &Register) -> Result<()> {
    let current = host.read(bdf, r.offset, r.width);
    // Status in a mixed control word must be written as zero, never replayed.
    let value = (current & !r.mask & !r.w1c) | (r.value & r.mask);
    host.write(bdf, r.offset, r.width, value);
    if host.read(bdf, r.offset, r.width) & r.mask != r.value & r.mask {
        return Err(fault(Error::Readback, bdf, r.offset));
    }
    Ok(())
}
fn write_check(
    host: &mut impl Host,
    bdf: u16,
    offset: u16,
    width: u8,
    value: u32,
    mask: u32,
) -> Result<()> {
    host.write(bdf, offset, width, value);
    if host.read(bdf, offset, width) & mask != value & mask {
        return Err(fault(Error::Readback, bdf, offset));
    }
    Ok(())
}
/// Strict conventional-capability traversal, including cycles and overlaps.
pub fn capabilities(host: &mut impl Host, bdf: u16) -> Result<Vec<(u16, u8)>> {
    let mut out = Vec::new();
    if host.read(bdf, 6, 2) & 0x10 == 0 {
        return Ok(out);
    }
    let mut at = host.read(bdf, 0x34, 1) as u16;
    while at != 0 {
        if !(0x40..=0xfc).contains(&at) || at & 3 != 0 || out.iter().any(|&(p, _)| p == at) {
            return Err(fault(Error::Capability, bdf, at));
        }
        let id = host.read(bdf, at, 1) as u8;
        if id == 0 || id == 255 {
            return Err(fault(Error::Capability, bdf, at));
        }
        out.push((at, id));
        if out.len() > 48 {
            return Err(fault(Error::Capability, bdf, at));
        }
        at = host.read(bdf, at + 1, 1) as u16;
    }
    Ok(out)
}
fn extended(host: &mut impl Host, bdf: u16) -> Result<Vec<(u16, u16)>> {
    let mut out = Vec::new();
    let mut at = 0x100;
    loop {
        let header = host.read(bdf, at, 4);
        if at == 0x100 && header == 0 {
            return Ok(out);
        }
        if header == 0 || header == u32::MAX || (header >> 16) & 15 == 0 {
            return Err(fault(Error::Capability, bdf, at));
        }
        if out.iter().any(|&(p, _)| p == at) {
            return Err(fault(Error::Capability, bdf, at));
        }
        out.push((at, header as u16));
        let next = (header >> 20) as u16;
        if next == 0 {
            return Ok(out);
        }
        if !(0x100..=0xffc).contains(&next) || next & 3 != 0 || out.len() > 960 {
            return Err(fault(Error::Capability, bdf, next));
        }
        at = next;
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Msi {
    at: u16,
    control: u16,
    address: u64,
    data: u16,
    mask: Option<u32>,
}
impl Msi {
    fn valid_mask(&self) -> u32 {
        u32::MAX >> (32 - (1u32 << ((self.control >> 1) & 7)))
    }
    fn data_at(&self) -> u16 {
        self.at + if self.control & 0x80 != 0 { 12 } else { 8 }
    }
    fn mask_at(&self) -> u16 {
        self.at + if self.control & 0x80 != 0 { 16 } else { 12 }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Msix {
    at: u16,
    control: u16,
    table: u32,
    pba: u32,
    entries: Vec<[u32; 4]>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Saved {
    bdf: u16,
    retention: Retention,
    identity: [u32; 3],
    raw_header: u8,
    command: u16,
    caps: Vec<(u16, u8)>,
    ext: Vec<(u16, u16)>,
    pm: Option<(u16, u16)>,
    bars: Vec<Register>,
    controls: Vec<Register>,
    pcie: Vec<Register>,
    invariants: Vec<Register>,
    msi: Option<Msi>,
    msix: Option<Msix>,
    l1ss: Option<(Register, Register)>,
    link_companion: bool,
    default_vc0: Option<u16>,
}
fn identity(host: &mut impl Host, bdf: u16) -> [u32; 3] {
    [
        host.read(bdf, 0, 4),
        host.read(bdf, 8, 4),
        host.read(bdf, 0xe, 1) & 0x7f,
    ]
}
fn parent(saved: &[Saved], bdf: u16) -> Option<&Saved> {
    let bus = bdf >> 8;
    saved
        .iter()
        .filter(|s| s.identity[2] == 1 && s.bdf >> 8 < bus)
        .filter_map(|s| {
            let buses = s.bars.iter().find(|r| r.offset == 0x18)?.value;
            let (secondary, subordinate) = ((buses >> 8) & 255, (buses >> 16) & 255);
            (secondary != 0 && secondary <= bus as u32 && bus as u32 <= subordinate)
                .then_some((s, subordinate - secondary))
        })
        .min_by_key(|(_, span)| *span)
        .map(|(s, _)| s)
}
fn link_control(s: &Saved) -> Option<&Register> {
    let at = s.caps.iter().find(|&&(_, id)| id == 0x10)?.0;
    s.pcie.iter().find(|r| r.offset == at + 0x10)
}
fn capture(host: &mut impl Host, f: &Function) -> Result<Saved> {
    let bdf = f.bdf;
    let identity = identity(host, bdf);
    if identity[0] as u16 == 0xffff || identity[0] as u16 == 0 || identity[2] > 1 {
        return Err(fault(Error::Identity, bdf, 0));
    }
    let bridge = identity[2] == 1;
    let mut s = Saved {
        bdf,
        retention: f.retention.clone(),
        identity,
        raw_header: host.read(bdf, 0xe, 1) as u8,
        command: host.read(bdf, 4, 2) as u16,
        caps: capabilities(host, bdf)?,
        ext: Vec::new(),
        pm: None,
        bars: Vec::new(),
        controls: Vec::new(),
        pcie: Vec::new(),
        invariants: Vec::new(),
        msi: None,
        msix: None,
        l1ss: None,
        link_companion: false,
        default_vc0: None,
    };
    for off in (0x10..if bridge { 0x18 } else { 0x28 }).step_by(4) {
        s.bars.push(reg(host, bdf, off, 4, u32::MAX));
    }
    s.controls.push(reg(host, bdf, 0xc, 1, 255));
    s.controls.push(reg(host, bdf, 0xd, 1, 255));
    s.controls.push(reg(host, bdf, 0x3c, 1, 255));
    if bridge {
        // Secondary status at1e and bridge interrupt pin at3d are untouched.
        for (off, width) in [
            (0x18, 4),
            (0x1c, 2),
            (0x20, 4),
            (0x24, 4),
            (0x28, 4),
            (0x2c, 4),
            (0x30, 4),
            (0x38, 4),
            (0x3e, 2),
        ] {
            let mut r = reg(
                host,
                bdf,
                off,
                width,
                if width == 2 { 65535 } else { u32::MAX },
            );
            if off == 0x3e && r.value & 0x40 != 0 {
                return Err(fault(Error::Unsupported, bdf, off));
            }
            if off == 0x3e {
                r.mask = 0xbff;
                r.w1c = 0x400;
            }
            s.bars.push(r);
        }
    } else {
        s.bars.push(reg(host, bdf, 0x30, 4, u32::MAX));
    }
    for &(at, id) in &s.caps {
        if [1, 5, 0x10, 0x11].contains(&id)
            && s.caps.iter().filter(|&&(_, other)| other == id).count() != 1
        {
            return Err(fault(Error::Capability, bdf, at));
        }
        let length = match id {
            1 => 8,
            3 => 8,
            8 => 4,
            9 => host.read(bdf, at + 2, 1) as u16,
            5 => {
                let ctl = host.read(bdf, at + 2, 2);
                (if ctl & 0x80 != 0 { 14 } else { 10 }) + (if ctl & 0x100 != 0 { 10 } else { 0 })
            }
            0xd => 8,
            0x10 => {
                if host.read(bdf, at + 2, 2) & 15 >= 2 {
                    0x3c
                } else {
                    0x24
                }
            }
            0x11 => 12,
            0x12 => 8,
            _ => 2,
        };
        if length < 2
            || at + length > 0x100
            || s.caps
                .iter()
                .any(|&(other, _)| other > at && other < at + length)
        {
            return Err(fault(Error::Capability, bdf, at));
        }
        match id {
            1 => {
                if at > 0xf8 {
                    return Err(fault(Error::Capability, bdf, at));
                }
                let pmcsr = host.read(bdf, at + 4, 2) as u16;
                if pmcsr & 3 != 0 {
                    return Err(fault(Error::Unsupported, bdf, at + 4));
                }
                s.invariants.push(reg(host, bdf, at + 2, 2, 65535));
                s.pm = Some((at, pmcsr));
            }
            5 => {
                let control = host.read(bdf, at + 2, 2) as u16;
                if (control >> 1) & 7 > 5 || (control >> 4) & 7 > (control >> 1) & 7 {
                    return Err(fault(Error::Capability, bdf, at + 2));
                }
                s.invariants.push(reg(host, bdf, at + 2, 2, 0x18e));
                let is64 = control & 0x80 != 0;
                let end =
                    at + if is64 { 14 } else { 10 } + if control & 0x100 != 0 { 10 } else { 0 };
                if end > 0x100 {
                    return Err(fault(Error::Capability, bdf, at));
                }
                let address = host.read(bdf, at + 4, 4) as u64
                    | if is64 {
                        (host.read(bdf, at + 8, 4) as u64) << 32
                    } else {
                        0
                    };
                let data = host.read(bdf, at + if is64 { 12 } else { 8 }, 2) as u16;
                let mask = if control & 0x100 != 0 {
                    Some(host.read(bdf, at + if is64 { 16 } else { 12 }, 4))
                } else {
                    None
                };
                s.msi = Some(Msi {
                    at,
                    control,
                    address,
                    data,
                    mask,
                });
            }
            0x11 => {
                if at > 0xf4 {
                    return Err(fault(Error::Capability, bdf, at));
                }
                let control = host.read(bdf, at + 2, 2) as u16;
                s.invariants.push(reg(host, bdf, at + 2, 2, 0x7ff));
                let mut x = Msix {
                    at,
                    control,
                    table: host.read(bdf, at + 4, 4),
                    pba: host.read(bdf, at + 8, 4),
                    entries: Vec::new(),
                };
                // Even disabled tables are saved when pcid owns a mapping;
                // active MSI-X may never be restored from invented zeroes.
                for entry in 0..=(control & 0x7ff) {
                    let first = host.table_read(bdf, entry, 0);
                    if first.is_none() {
                        if control & 0x8000 != 0 {
                            return Err(fault(Error::Mapping, bdf, at));
                        }
                        break;
                    }
                    let mut words = [first.unwrap(), 0, 0, 0];
                    for word in 1..4 {
                        words[word] = host.table_read(bdf, entry, word as u8).ok_or(fault(
                            Error::Mapping,
                            bdf,
                            at,
                        ))?;
                    }
                    if words[3] & !1 != 0 {
                        return Err(fault(Error::Mapping, bdf, at));
                    }
                    x.entries.push(words);
                }
                s.msix = Some(x);
            }
            0x10 => {
                let flags = host.read(bdf, at + 2, 2);
                s.invariants.push(reg(host, bdf, at + 2, 2, 65535));
                let version = flags & 15;
                let kind = (flags >> 4) & 15;
                if !(1..=2).contains(&version)
                    || at + if version == 2 { 0x3c } else { 0x24 } > 0x100
                {
                    return Err(fault(Error::Capability, bdf, at));
                }
                let mut offsets = alloc::vec![8];
                if ![9, 10].contains(&kind) {
                    offsets.push(0x10);
                }
                if flags & 0x100 != 0 && [4, 6].contains(&kind) {
                    offsets.push(0x18);
                }
                if [4, 10].contains(&kind) {
                    offsets.push(0x1c);
                }
                if version == 2 {
                    offsets.push(0x28);
                    if ![9, 10].contains(&kind) {
                        offsets.push(0x30);
                    }
                    if flags & 0x100 != 0 && [4, 6].contains(&kind) {
                        offsets.push(0x38);
                    }
                }
                for offset in offsets {
                    let r = reg(host, bdf, at + offset, 2, 65535);
                    if (offset == 8 && r.value & 0x8000 != 0)
                        || (offset == 0x10 && r.value & 0x20 != 0)
                    {
                        return Err(fault(Error::Unsupported, bdf, at + offset));
                    }
                    s.pcie.push(r);
                }
                s.ext = extended(host, bdf)?;
            }
            // VPD is an address/data transaction interface; SSVID is read-only.
            3 | 0xd => (),
            8 => {
                // Only the documented fixed HT MSI mapping form.
                let control = host.read(bdf, at + 2, 2);
                if control & 0xff02 != 0xa802 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.invariants.push(reg(host, bdf, at + 2, 2, 0xfffe));
                s.controls.push(reg(host, bdf, at + 2, 1, 1));
            }
            9 => {
                // Observed AMD eight-byte subsystem-identification capability.
                if length != 8 || ![0x1002, 0x1022].contains(&(s.identity[0] as u16)) {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.invariants.push(reg(host, bdf, at + 2, 2, 65535));
                s.invariants.push(reg(host, bdf, at + 4, 4, u32::MAX));
            }
            0x12 => {
                s.invariants.push(reg(host, bdf, at + 4, 4, u32::MAX));
            } // SATA BAR location, read-only.
            _ => return Err(fault(Error::Unsupported, bdf, at)),
        }
    }
    let pcie_kind = s
        .caps
        .iter()
        .find(|&&(_, id)| id == 0x10)
        .map(|&(at, _)| (host.read(bdf, at + 2, 2) >> 4) & 15);
    let aer_root = matches!(pcie_kind, Some(4) | Some(10));
    for &(at, id) in &s.ext {
        let length = match id {
            2 => 0x1c,
            1 => {
                if aer_root {
                    0x38
                } else {
                    0x1c
                }
            }
            3 => 12,
            0xf | 0x1b | 0x18 => 8,
            0x13 => 16,
            0x10 => 12,
            0x1e => 16,
            0xb => 16,
            0xd | 0x19 | 0x1d | 0x25 | 0x26 => 12,
            0x27 => 8,
            _ => 4,
        };
        if at + length > 0x1000
            || s.ext
                .iter()
                .any(|&(other, _)| other > at && other < at + length)
        {
            return Err(fault(Error::Capability, bdf, at));
        }
        match id {
            2 => {
                check_default_vc0(host, &s, at)?;
                for &(offset, width, _) in &DEFAULT_VC0 {
                    s.invariants.push(reg(host, bdf, at + offset, width,
                        if width == 2 { 65535 } else { u32::MAX }));
                }
                s.default_vc0 = Some(at);
            }
            1 => {
                // AER control/masks only; never error status or header log.
                for offset in [8, 12, 20] {
                    s.controls.push(reg(host, bdf, at + offset, 4, u32::MAX));
                }
                s.controls.push(reg(host, bdf, at + 24, 4, 0x540));
                if aer_root {
                    s.controls.push(reg(host, bdf, at + 44, 4, 7));
                }
            }
            3 => (), // Device serial number, read-only.
            0xb => {
                // Linux's generic restore does not write VSEC payloads. The
                // observed AMD ID1/rev1 descriptor has no opaque control data;
                // require exact retention instead of guessing vendor writes.
                if ![0x1002, 0x1022].contains(&(s.identity[0] as u16))
                    || host.read(bdf, at + 4, 4) != 0x0101_0001
                    || host.read(bdf, at + 8, 4) != 0
                    || host.read(bdf, at + 12, 4) != 0
                {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                for offset in [4, 8, 12] {
                    s.invariants.push(reg(host, bdf, at + offset, 4, u32::MAX));
                }
            }
            0xd => {
                // ACS basic controls; egress-vector filtering needs more state.
                let supported = host.read(bdf, at + 4, 2) & 0x7f;
                let control = host.read(bdf, at + 6, 2);
                if control & !supported != 0 || control & 0x20 != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.controls.push(reg(host, bdf, at + 6, 2, supported));
            }
            0x19 => {
                // Link Control3 equalization is a command, never replayed.
                if host.read(bdf, at + 4, 4) & !2 != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.controls.push(reg(host, bdf, at + 4, 4, 2));
            }
            0x1d => {
                if host.read(bdf, at + 6, 2) & 0x40 != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.controls.push(reg(host, bdf, at + 6, 2, 65535)); // Same control word as Linux dpc.c.
            }
            0x25 => {
                s.controls.push(reg(host, bdf, at + 4, 4, 0x8000_0000));
            }
            0x26 => {
                // No physical-layer maintenance is requested by pcid. Linux
                // generic save/restore also leaves equalization to the link.
                if host.read(bdf, at + 8, 4) != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.invariants.push(reg(host, bdf, at + 8, 4, u32::MAX));
            }
            0x27 => (), // Lane-margining diagnostics; no maintenance command replay.
            0x18 => {
                for offset in [4, 6] {
                    s.controls.push(reg(host, bdf, at + offset, 2, 65535));
                }
            }
            0xf | 0x13 | 0x1b => {
                let (offset, enable) = if id == 0x13 {
                    (4, 1)
                } else {
                    (6, if id == 0xf { 0x8000 } else { 1 })
                };
                if host.read(bdf, at + offset, 2) & enable != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.invariants.push(reg(host, bdf, at + offset, 2, enable));
                // Disabled address translation is an invariant, not enabled on restore.
            }
            0x10 => {
                if host.read(bdf, at + 8, 2) != 0 {
                    return Err(fault(Error::Unsupported, bdf, at));
                }
                s.invariants.push(reg(host, bdf, at + 8, 2, 65535));
            }
            0x1e => {
                s.l1ss = Some((
                    reg(host, bdf, at + 8, 4, u32::MAX),
                    reg(host, bdf, at + 12, 4, u32::MAX),
                ));
            }
            // Unknown extended state cannot safely be guessed or blindly replayed.
            _ => return Err(fault(Error::Unsupported, bdf, at)),
        }
    }
    Ok(s)
}

// Only the observed O2Micro single-default-VC0 layout is retained. Linux vc.c
// documents VC0 as hardwired enabled; there are no extended VCs or arbitration
// tables here. Require its complete default state to survive; never write a
// VC enable, table-load/selection command, or status register.
const DEFAULT_VC0: [(u16, u8, u32); 8] = [
    (0, 4, 0x2001_0002), // VC v1, next AER at200.
    (4, 4, 0),          // EVCC/LPEVCC0; no port arbitration table.
    (8, 4, 0),
    (12, 2, 0),         // Fixed arbitration, no table-load command.
    (14, 2, 0),         // No table operation pending.
    (16, 4, 0),         // VC0 resource has no arbitration table.
    (20, 4, 0x8000_00ff), // VC0 enabled, ID0, all traffic classes mapped.
    (24, 2, 0),         // No negotiation or table operation pending.
];
fn check_default_vc0(host: &mut impl Host, s: &Saved, at: u16) -> Result<()> {
    if s.identity[0] != 0x8621_1217 || s.identity[1] != 0x0805_0101
        || at != 0x100 || host.read(s.bdf, 0xe, 1) != 0
    {
        return Err(fault(Error::Unsupported, s.bdf, at));
    }
    for &(offset, width, expected) in &DEFAULT_VC0 {
        if host.read(s.bdf, at + offset, width) != expected {
            return Err(fault(Error::Unsupported, s.bdf, at + offset));
        }
    }
    Ok(())
}

/// Linux pci_pm_suspend_noirq saves even unbound devices; aspm.c restores
/// L1SS as a pair from the endpoint. Retaining this exact configuration does
/// not grant a driver lease, IRQ or DMA domain. See POWER.md and
/// results/deck-20261104/pci-link-companion-1/ for sources and validation.
fn capture_link_companion(host: &mut impl Host, f: &Function) -> Result<Saved> {
    if f.kernel_owned || f.retention.owner.is_some()
        || f.retention.domain.is_some() || !f.retention.irqs.is_empty()
    {
        return Err(fault(Error::Retention, f.bdf, 0));
    }
    let mut s = capture(host, f)?;
    if s.raw_header != 0 || s.identity[1] >> 24 == 6 || s.command & 4 != 0 {
        return Err(fault(Error::Retention, f.bdf, 4));
    }
    let at = s.caps.iter().find(|&&(_, id)| id == 0x10)
        .map(|&(at, _)| at).ok_or(fault(Error::Capability, f.bdf, 0x34))?;
    let kind = (host.read(f.bdf, at + 2, 2) >> 4) & 15;
    if ![0, 1].contains(&kind) || s.l1ss.is_none() {
        return Err(fault(Error::Unsupported, f.bdf, at));
    }
    if s.msi.as_ref().is_some_and(|m| m.control & 1 != 0)
        || s.msix.as_ref().is_some_and(|m| m.control & 0x8000 != 0)
        || host.read(f.bdf, 6, 2) & 8 != 0
        || host.read(f.bdf, at + 10, 2) & 0x20 != 0
        || host.read(f.bdf, at + 18, 2) & 0x800 != 0
    {
        return Err(fault(Error::Retention, f.bdf, at));
    }
    s.link_companion = true;
    Ok(s)
}

fn missing_link_partner(saved: &[Saved], bdf: u16) -> Result<bool> {
    // A downstream PCIe port's immediate partner is device0/function0 on
    // its secondary bus. Do not adopt unrelated leaves in its bus interval.
    if bdf & 255 != 0 { return Ok(false); }
    let Some(p) = parent(saved, bdf) else { return Ok(false); };
    let Some((at, _)) = p.caps.iter().find(|&&(_, id)| id == 0x10) else { return Ok(false); };
    let Some(flags) = p.invariants.iter().find(|r| r.offset == at + 2) else { return Ok(false); };
    if ![4, 6].contains(&((flags.value >> 4) & 15)) { return Ok(false); }
    let Some((control, _)) = &p.l1ss else { return Ok(false); };
    let Some(buses) = p.bars.iter().find(|r| r.offset == 0x18) else { return Ok(false); };
    if control.value & 15 == 0 || (buses.value >> 8) & 255 != u32::from(bdf >> 8) {
        return Ok(false);
    }
    if saved.iter().filter(|s| s.identity[2] == 1).filter(|s| {
        s.bars.iter().any(|r| r.offset == 0x18
            && (r.value >> 8) & 255 == u32::from(bdf >> 8)
            && (r.value >> 16) & 255 >= u32::from(bdf >> 8))
    }).count() != 1 {
        return Err(fault(Error::Topology, bdf, 0x18));
    }
    Ok(!saved.iter().any(|child| child.l1ss.is_some()
        && parent(saved, child.bdf).is_some_and(|up| up.bdf == p.bdf)))
}

#[derive(Debug)]
pub struct Session {
    state: State,
    stage: Stage,
    epoch: u64,
    saved: Vec<Saved>,
    last: Option<Fault>,
}
impl Default for Session {
    fn default() -> Self {
        Self {
            state: State::Running,
            stage: Stage::None,
            epoch: 0,
            saved: Vec::new(),
            last: None,
        }
    }
}
impl Session {
    pub fn state(&self) -> State {
        self.state
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn stage(&self) -> Stage {
        self.stage
    }
    pub fn count(&self) -> usize {
        self.saved.len()
    }
    pub fn fault(&self) -> Option<Fault> {
        self.last
    }
    pub fn running(&self) -> bool {
        self.state == State::Running
    }
    pub fn disconnected(&mut self) {
        if !self.running() {
            self.state = State::Quarantined;
            self.last = Some(fault(Error::Retention, 0xffff, 0));
        }
    }
    pub fn reply(&self, status: i64) -> [u8; REPLY_LEN] {
        let mut out = [0; REPLY_LEN];
        out[..4].copy_from_slice(b"PPM1");
        out[4] = self.state as u8;
        out[5] = self.stage as u8;
        out[8..16].copy_from_slice(&status.to_le_bytes());
        out[16..24].copy_from_slice(&self.epoch.to_le_bytes());
        out[24..28].copy_from_slice(&(self.saved.len() as u32).to_le_bytes());
        out[28..30].copy_from_slice(&self.last.map_or(0xffff, |e| e.bdf).to_le_bytes());
        out
    }
    pub fn command(
        &mut self,
        host: &mut impl Host,
        functions: &[Function],
        r: Request,
    ) -> Result<()> {
        if r.opcode == 4 {
            return Ok(());
        }
        if self.state == State::Quarantined {
            return Err(fault(Error::State, 0xffff, 0));
        }
        let result = match r.opcode {
            1 if self.running() && r.epoch > self.epoch => self.freeze(host, functions, r.epoch),
            2 if self.state == State::Frozen && r.epoch == self.epoch && r.iommu_ready => {
                self.restore(host, functions)
            }
            CANCEL_RESTORE
                if self.state == State::Frozen && r.epoch == self.epoch && !r.iommu_ready =>
            {
                self.restore(host, functions)
            }
            3 if self.state == State::Restored && r.epoch == self.epoch => {
                self.thaw(host, functions)
            }
            _ => return Err(fault(Error::State, 0xffff, 0)),
        };
        if let Err(error) = result {
            self.last = Some(error);
            // Preflight errors perform no hardware writes. After the first
            // write, failure preserves every snapshot/resource and quarantines.
            if self.stage != Stage::Preflight {
                self.state = State::Quarantined;
                for s in &self.saved {
                    let command = host.read(s.bdf, 4, 2);
                    if command != 65535 {
                        host.write(s.bdf, 4, 2, command & !4);
                    }
                    // A replacement or corrupt capability chain must never
                    // receive writes using the old device's capability offsets.
                    if identity(host, s.bdf) == s.identity
                        && capabilities(host, s.bdf).ok().as_ref() == Some(&s.caps)
                    {
                        if let Some(m) = &s.msi {
                            host.write(s.bdf, m.at + 2, 2, m.control as u32 & !1);
                        }
                        if let Some(m) = &s.msix {
                            host.write(s.bdf, m.at + 2, 2, (m.control as u32 | 0x4000) & !0x8000);
                        }
                    }
                }
            }
        }
        result
    }
    fn freeze(&mut self, host: &mut impl Host, functions: &[Function], epoch: u64) -> Result<()> {
        self.stage = Stage::Preflight;
        self.last = None;
        let mut selected = Vec::new();
        for f in functions {
            if functions.iter().filter(|x| x.bdf == f.bdf).count() != 1 {
                return Err(fault(Error::Topology, f.bdf, 0));
            }
            if f.kernel_owned {
                if f.retention.owner.is_some() {
                    return Err(fault(Error::Retention, f.bdf, 0));
                }
                continue;
            }
            let standard_bridge =
                host.read(f.bdf, 0xe, 1) & 0x7f == 1 && host.read(f.bdf, 8, 4) >> 16 == 0x0604;
            if f.retention.owner.is_some() || standard_bridge {
                selected.push(f.bdf);
            } else if host.read(f.bdf, 4, 2) & 4 != 0 && host.read(f.bdf, 0xe, 1) & 0x7f != 1 {
                return Err(fault(Error::Retention, f.bdf, 4));
            }
        }
        // Each ancestor bridge's bus interval must contain the descendant bus.
        // Strictly narrowing intervals detect malformed/cyclic topologies.
        for f in functions.iter().filter(|f| f.retention.owner.is_some()) {
            let mut bus = (f.bdf >> 8) as u8;
            let mut seen = Vec::new();
            while bus != host.root_bus() {
                let mut parent = None;
                for candidate in functions {
                    if candidate.kernel_owned {
                        continue;
                    }
                    if host.read(candidate.bdf, 0xe, 1) & 0x7f != 1
                        || host.read(candidate.bdf, 8, 4) >> 16 != 0x0604
                    {
                        continue;
                    }
                    let buses = host.read(candidate.bdf, 0x18, 4);
                    let secondary = (buses >> 8) as u8;
                    let subordinate = (buses >> 16) as u8;
                    if secondary <= bus && bus <= subordinate && secondary != 0 {
                        let span = subordinate - secondary;
                        if parent.is_none_or(|(_, best)| span < best) {
                            parent = Some((candidate.bdf, span));
                        }
                    }
                }
                let Some((bdf, _)) = parent else {
                    return Err(fault(Error::Topology, f.bdf, 0x18));
                };
                if seen.contains(&bdf) || bdf >> 8 >= bus as u16 {
                    return Err(fault(Error::Topology, bdf, 0x18));
                }
                seen.push(bdf);
                if !selected.contains(&bdf) {
                    selected.push(bdf);
                }
                bus = (bdf >> 8) as u8;
            }
        }
        // A bridge with active unmanaged DMA is also an unknown owner.
        for f in functions {
            if !f.kernel_owned && !selected.contains(&f.bdf) && host.read(f.bdf, 4, 2) & 4 != 0 {
                return Err(fault(Error::Retention, f.bdf, 4));
            }
        }
        selected.sort_unstable();
        let mut saved = Vec::new();
        for bdf in selected {
            saved.push(capture(
                host,
                functions.iter().find(|f| f.bdf == bdf).unwrap(),
            )?);
        }
        // Unknown bus masters were rejected above. Add only inactive standard
        // link partners needed by the selected port's paired L1SS restore.
        let mut companions = Vec::new();
        for f in functions {
            if !f.kernel_owned && !saved.iter().any(|s| s.bdf == f.bdf)
                && missing_link_partner(&saved, f.bdf)?
            {
                companions.push(capture_link_companion(host, f)?);
            }
        }
        saved.extend(companions);
        saved.sort_unstable_by_key(|s| s.bdf);
        for s in &saved {
            if s.identity[2] == 1 && s.identity[1] >> 16 != 0x0604 {
                return Err(fault(Error::Unsupported, s.bdf, 0xe));
            }
            if s.l1ss.as_ref().is_some_and(|(r, _)| r.value & 15 != 0) {
                let upstream = parent(&saved, s.bdf);
                let child = saved.iter().any(|other| {
                    parent(&saved, other.bdf).is_some_and(|p| p.bdf == s.bdf)
                        && other.l1ss.is_some()
                });
                if !upstream.is_some_and(|p| p.l1ss.is_some()) && !child {
                    return Err(fault(
                        Error::Unsupported,
                        s.bdf,
                        s.l1ss.as_ref().unwrap().0.offset,
                    ));
                }
            }
        }
        // No public lease mutation can run concurrently in pcid. Refuse any
        // firmware/config change observed while building the snapshot too.
        for s in saved.iter().filter(|s| s.link_companion) {
            let f = functions.iter().find(|f| f.bdf == s.bdf).unwrap();
            if capture_link_companion(host, f)? != *s {
                return Err(fault(Error::Readback, s.bdf, 4));
            }
        }
        self.saved = saved;
        self.epoch = epoch;
        self.stage = Stage::Mask;
        for s in &self.saved {
            if let Some(m) = &s.msi {
                if m.mask.is_some() {
                    write_check(
                        host,
                        s.bdf,
                        m.mask_at(),
                        4,
                        m.mask.unwrap() | m.valid_mask(),
                        m.valid_mask(),
                    )?;
                }
                write_check(host, s.bdf, m.at + 2, 2, m.control as u32 & !1, 1)?;
            }
            if let Some(m) = &s.msix {
                write_check(
                    host,
                    s.bdf,
                    m.at + 2,
                    2,
                    (m.control as u32 | 0x4000) & !0x8000,
                    0xc000,
                )?;
            }
        }
        self.stage = Stage::BusMasterOff;
        for s in self.saved.iter().rev() {
            write_check(host, s.bdf, 4, 2, s.command as u32 & !4, 4)?;
        }
        self.state = State::Frozen;
        Ok(())
    }
    fn retained(&self, functions: &[Function]) -> Result<()> {
        for s in &self.saved {
            if functions
                .iter()
                .find(|f| f.bdf == s.bdf)
                .map(|f| &f.retention)
                != Some(&s.retention)
            {
                return Err(fault(Error::Retention, s.bdf, 0));
            }
        }
        Ok(())
    }
    fn restore(&mut self, host: &mut impl Host, functions: &[Function]) -> Result<()> {
        self.stage = Stage::Identity;
        self.retained(functions)?;
        for s in &self.saved {
            if identity(host, s.bdf) != s.identity
                || (s.link_companion && host.read(s.bdf, 0xe, 1) != u32::from(s.raw_header))
            {
                return Err(fault(Error::Identity, s.bdf, 0));
            }
            if capabilities(host, s.bdf)? != s.caps
                || (!s.ext.is_empty() && extended(host, s.bdf)? != s.ext)
            {
                return Err(fault(Error::Capability, s.bdf, 0x34));
            }
            for r in &s.invariants {
                if host.read(s.bdf, r.offset, r.width) & r.mask != r.value & r.mask {
                    return Err(fault(Error::Capability, s.bdf, r.offset));
                }
            }
            self.stage = Stage::D0;
            if let Some((at, pmcsr)) = s.pm {
                let before = host.read(s.bdf, at + 4, 2);
                if before == 65535 {
                    return Err(fault(Error::Identity, s.bdf, at + 4));
                }
                // Zero is Linux pci_power_up's D0 write: PME_Status is W1C,
                // so writing zero preserves pending wake status.
                write_check(host, s.bdf, at + 4, 2, 0, 3)?;
                if before & 3 == 3 {
                    host.delay_ms(10);
                } else if before & 3 == 2 {
                    host.delay_ms(1);
                }
                write_check(host, s.bdf, at + 4, 2, pmcsr as u32 & 0x1f00, 0x1f03)?;
            }
            let command = host.read(s.bdf, 4, 2);
            write_check(host, s.bdf, 4, 2, command & !7, 7)?;
            self.stage = Stage::Bars;
            for r in &s.bars {
                restore(host, s.bdf, r)?;
            }
            self.stage = Stage::Controls;
            // LTR max-latencies precede the Device Control2 LTR enable bit.
            for r in &s.controls {
                restore(host, s.bdf, r)?;
            }
            for r in &s.pcie {
                let mut safe = r.clone();
                if link_control(s).is_some_and(|l| l.offset == r.offset) {
                    safe.value &= !3;
                }
                restore(host, s.bdf, &safe)?;
            }
            write_check(host, s.bdf, 4, 2, s.command as u32 & !4, 65535)?;
        }
        self.restore_l1ss(host)?;
        for s in &self.saved {
            if let Some(r) = link_control(s) {
                restore(host, s.bdf, r)?;
            }
        }
        self.stage = Stage::Interrupts;
        for s in &self.saved {
            if let Some(m) = &s.msi {
                write_check(host, s.bdf, m.at + 2, 2, m.control as u32 & !1, 0x71)?;
                write_check(host, s.bdf, m.at + 4, 4, m.address as u32, u32::MAX)?;
                if m.control & 0x80 != 0 {
                    write_check(host, s.bdf, m.at + 8, 4, (m.address >> 32) as u32, u32::MAX)?;
                }
                write_check(host, s.bdf, m.data_at(), 2, m.data as u32, 65535)?;
                if let Some(mask) = m.mask {
                    write_check(host, s.bdf, m.mask_at(), 4, mask, m.valid_mask())?;
                }
                write_check(host, s.bdf, m.at + 2, 2, m.control as u32, 0x71)?;
            }
            if let Some(m) = &s.msix {
                if host.read(s.bdf, m.at + 4, 4) != m.table
                    || host.read(s.bdf, m.at + 8, 4) != m.pba
                {
                    return Err(fault(Error::Identity, s.bdf, m.at + 4));
                }
                write_check(
                    host,
                    s.bdf,
                    m.at + 2,
                    2,
                    (m.control as u32 | 0x4000) & !0x8000,
                    0xc000,
                )?;
                for (entry, words) in m.entries.iter().enumerate() {
                    if !host.table_write(s.bdf, entry as u16, 3, 1) {
                        return Err(fault(Error::Mapping, s.bdf, m.at));
                    }
                    for (word, &value) in words.iter().enumerate().take(3) {
                        if !host.table_write(s.bdf, entry as u16, word as u8, value)
                            || host.table_read(s.bdf, entry as u16, word as u8) != Some(value)
                        {
                            return Err(fault(Error::Readback, s.bdf, m.at));
                        }
                    }
                    if !host.table_write(s.bdf, entry as u16, 3, words[3])
                        || host.table_read(s.bdf, entry as u16, 3) != Some(words[3])
                    {
                        return Err(fault(Error::Readback, s.bdf, m.at));
                    }
                }
                write_check(host, s.bdf, m.at + 2, 2, m.control as u32, 0xc000)?;
            }
        }
        self.state = State::Restored;
        Ok(())
    }
    fn restore_l1ss(&self, host: &mut impl Host) -> Result<()> {
        let mut paired = Vec::new();
        for child in &self.saved {
            let Some((c1, c2)) = &child.l1ss else {
                continue;
            };
            let Some(parent) = parent(&self.saved, child.bdf) else {
                continue;
            };
            let Some((p1, p2)) = &parent.l1ss else {
                continue;
            };
            let (Some(cl), Some(pl)) = (link_control(child), link_control(parent)) else {
                return Err(fault(Error::Capability, child.bdf, c1.offset));
            };
            // Linux aspm.c: child ASPM/L1.2 off before parent; program timing
            // before enables; parent enables before child. Never replay status.
            for (s, r, mask) in [
                (child, cl, 3),
                (parent, pl, 3),
                (child, c1, 5),
                (parent, p1, 5),
            ] {
                let now = host.read(s.bdf, r.offset, r.width);
                write_check(host, s.bdf, r.offset, r.width, now & !mask, mask)?;
            }
            restore(host, parent.bdf, p2)?;
            restore(host, child.bdf, c2)?;
            let mut timing = p1.clone();
            timing.value &= !5;
            restore(host, parent.bdf, &timing)?;
            let mut timing = c1.clone();
            timing.value &= !5;
            restore(host, child.bdf, &timing)?;
            restore(host, parent.bdf, p1)?;
            restore(host, child.bdf, c1)?;
            paired.push(parent.bdf);
            paired.push(child.bdf);
        }
        for s in &self.saved {
            if !paired.contains(&s.bdf) {
                if let Some((r, timing)) = &s.l1ss {
                    // Unsupported active unpaired state was rejected before
                    // freeze. Clear any firmware-created enables explicitly.
                    let now = host.read(s.bdf, r.offset, 4);
                    write_check(host, s.bdf, r.offset, 4, now & !15, 15)?;
                    restore(host, s.bdf, timing)?;
                    restore(host, s.bdf, r)?;
                }
            }
        }
        Ok(())
    }
    fn thaw(&mut self, host: &mut impl Host, functions: &[Function]) -> Result<()> {
        self.stage = Stage::Thaw;
        self.retained(functions)?;
        for s in &self.saved {
            if identity(host, s.bdf) != s.identity
                || (s.link_companion && host.read(s.bdf, 0xe, 1) != u32::from(s.raw_header))
            {
                return Err(fault(Error::Identity, s.bdf, 0));
            }
            if host.read(s.bdf, 4, 2) & 4 != 0 {
                return Err(fault(Error::Readback, s.bdf, 4));
            }
            if let Some(at) = s.default_vc0 {
                check_default_vc0(host, s, at)?;
            }
        }
        for s in &self.saved {
            write_check(host, s.bdf, 4, 2, s.command as u32, 65535)?;
        }
        self.state = State::Running;
        self.stage = Stage::None;
        self.saved.clear();
        Ok(())
    }
}
