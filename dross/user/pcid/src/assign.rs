//! Memory BAR and bridge window assignment over firmware's bus numbers.
//! Firmware can leave part of the tree unconfigured (U-Boot's `pci enum` did
//! with an Intel 600p beside Cedar: results/rv64-no-monitor-a4d9e4a/uboot-pci.log).
//! A complete firmware assignment is left untouched; otherwise the whole tree
//! is reassigned, before any driver has started a device.
use alloc::vec::Vec;

pub trait Config {
    fn read32(&mut self, bdf: u16, offset: u16) -> Option<u32>;
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) -> Option<()>;
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) -> Option<()>;
}
impl Config for super::designware::Host {
    fn read32(&mut self, bdf: u16, offset: u16) -> Option<u32> {
        super::designware::Host::read32(self, bdf, offset).ok()
    }
    fn write32(&mut self, bdf: u16, offset: u16, value: u32) -> Option<()> {
        super::designware::Host::write32(self, bdf, offset, value).ok()
    }
    fn write16(&mut self, bdf: u16, offset: u16, value: u16) -> Option<()> {
        super::designware::Host::write16(self, bdf, offset, value).ok()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A configuration access failed.
    Access,
    /// The delegated windows cannot hold this BAR.
    Exhausted,
    /// A BAR did not read back what was written.
    Readback,
}
const COMMAND: u16 = 4;
const MEMORY: u32 = 2;
const ROM: u16 = 0x30;
const BRIDGE_ALIGN: u64 = 1 << 20;
/// One bump allocator per delegated bus window.
struct Pool {
    next: u64,
    end: u64,
}
struct Pools {
    memory: Pool,
    prefetch: Option<Pool>,
}
fn align(value: u64, to: u64) -> u64 {
    (value + to - 1) & !(to - 1)
}
impl Pool {
    fn take(&mut self, size: u64) -> Option<u64> {
        let at = align(self.next, size);
        let end = at.checked_add(size)?;
        if end > self.end {
            return None;
        }
        self.next = end;
        Some(at)
    }
}
/// Bridges below `bus`, then this bus's non-bridge functions, in config order.
fn functions(config: &mut impl Config, bus: u16) -> Result<Vec<(u16, bool)>, Error> {
    let mut found = Vec::new();
    for device in 0..32u16 {
        for function in 0..8u16 {
            let bdf = bus << 8 | device << 3 | function;
            let id = config.read32(bdf, 0).ok_or(Error::Access)?;
            if id & 0xffff == 0xffff {
                if function == 0 {
                    break;
                }
                continue;
            }
            let class = config.read32(bdf, 8).ok_or(Error::Access)? >> 16;
            found.push((bdf, class == 0x0604));
            if function == 0 && config.read32(bdf, 12).ok_or(Error::Access)? >> 16 & 0x80 == 0 {
                break;
            }
        }
    }
    Ok(found)
}
fn secondary(config: &mut impl Config, bdf: u16) -> Result<Option<u16>, Error> {
    let route = config.read32(bdf, 0x18).ok_or(Error::Access)?;
    let (primary, secondary, subordinate) = ((bdf >> 8) as u32, route >> 8 & 255, route >> 16 & 255);
    Ok((secondary > primary && secondary <= subordinate).then_some(secondary as u16))
}
/// Sized memory BARs of one endpoint: (offset, size, 64-bit, prefetchable).
/// Decoding is off during sizing, and each BAR holds its size mask afterwards.
fn memory_bars(config: &mut impl Config, bdf: u16) -> Result<Vec<(u16, u64, bool, bool)>, Error> {
    let command = config.read32(bdf, COMMAND).ok_or(Error::Access)?;
    config.write16(bdf, COMMAND, (command & !MEMORY) as u16).ok_or(Error::Access)?;
    let mut bars = Vec::new();
    let mut offset = 0x10;
    while offset < 0x28 {
        config.write32(bdf, offset, u32::MAX).ok_or(Error::Access)?;
        let low = config.read32(bdf, offset).ok_or(Error::Access)?;
        if low & 1 != 0 || low == 0 {
            offset += 4;
            continue;
        }
        let wide = low & 6 == 4;
        let mut mask = (low & !15) as u64;
        if wide {
            config.write32(bdf, offset + 4, u32::MAX).ok_or(Error::Access)?;
            mask |= (config.read32(bdf, offset + 4).ok_or(Error::Access)? as u64) << 32;
        } else {
            mask |= 0xffff_ffff << 32;
        }
        if mask != 0 {
            bars.push((offset, (!mask).wrapping_add(1), wide, low & 8 != 0));
        }
        offset += if wide { 8 } else { 4 };
    }
    config.write32(bdf, ROM, !1).ok_or(Error::Access)?;
    let rom = config.read32(bdf, ROM).ok_or(Error::Access)? & !0x7ff;
    if rom != 0 {
        bars.push((ROM, (!rom as u64 & 0xffff_ffff) + 1, false, false));
    }
    Ok(bars)
}
fn assigned(config: &mut impl Config, bdf: u16, bridge: bool) -> Result<bool, Error> {
    if bridge {
        return Ok(true);
    }
    let command = config.read32(bdf, COMMAND).ok_or(Error::Access)?;
    let bar = config.read32(bdf, 0x10).ok_or(Error::Access)?;
    let high = config.read32(bdf, 0x14).ok_or(Error::Access)?;
    // A wide BAR's address may sit in its upper half.
    let address = (bar & !15) as u64 | if bar & 6 == 4 { (high as u64) << 32 } else { 0 };
    Ok(command & MEMORY != 0 && (bar & 1 != 0 || (address != 0 && bar != u32::MAX)))
}
fn complete(config: &mut impl Config, bus: u16) -> Result<bool, Error> {
    for (bdf, bridge) in functions(config, bus)? {
        if !assigned(config, bdf, bridge)? {
            return Ok(false);
        }
        if bridge {
            if let Some(next) = secondary(config, bdf)? {
                if !complete(config, next)? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}
fn endpoint(config: &mut impl Config, bdf: u16, pools: &mut Pools) -> Result<(), Error> {
    let mut bars = memory_bars(config, bdf)?;
    bars.sort_by(|a, b| b.1.cmp(&a.1));
    for (offset, size, wide, prefetch) in bars {
        let address = match (&mut pools.prefetch, wide && prefetch) {
            (Some(pool), true) => pool.take(size),
            _ => pools.memory.take(size),
        }
        .ok_or(Error::Exhausted)?;
        config.write32(bdf, offset, address as u32).ok_or(Error::Access)?;
        if wide {
            config.write32(bdf, offset + 4, (address >> 32) as u32).ok_or(Error::Access)?;
        }
        let low = config.read32(bdf, offset).ok_or(Error::Access)?;
        if low & !0x7ff != address as u32 & !0x7ff && offset == ROM {
            return Err(Error::Readback);
        }
        if offset != ROM && low & !15 != address as u32 {
            return Err(Error::Readback);
        }
    }
    let command = config.read32(bdf, COMMAND).ok_or(Error::Access)?;
    config.write16(bdf, COMMAND, (command | MEMORY) as u16).ok_or(Error::Access)
}
fn walk(config: &mut impl Config, bus: u16, pools: &mut Pools) -> Result<(), Error> {
    for (bdf, bridge) in functions(config, bus)? {
        if !bridge {
            endpoint(config, bdf, pools)?;
            continue;
        }
        let Some(next) = secondary(config, bdf)? else { continue };
        let memory = align(pools.memory.next, BRIDGE_ALIGN);
        pools.memory.next = memory;
        let prefetch = pools.prefetch.as_mut().map(|pool| {
            pool.next = align(pool.next, BRIDGE_ALIGN);
            pool.next
        });
        walk(config, next, pools)?;
        pools.memory.next = align(pools.memory.next, BRIDGE_ALIGN);
        if pools.memory.next > pools.memory.end {
            return Err(Error::Exhausted);
        }
        let end = pools.memory.next;
        let window = if end > memory {
            (memory >> 16) as u32 & 0xfff0 | ((((end - 1) >> 16) as u32 & 0xfff0) << 16)
        } else {
            0xfff0
        };
        config.write32(bdf, 0x20, window).ok_or(Error::Access)?;
        let (mut low, mut base, mut limit) = (0x0001_fff1, 0, 0);
        if let (Some(pool), Some(start)) = (pools.prefetch.as_mut(), prefetch) {
            pool.next = align(pool.next, BRIDGE_ALIGN);
            if pool.next > pool.end {
                return Err(Error::Exhausted);
            }
            if pool.next > start {
                let last = pool.next - 1;
                low = (start >> 16) as u32 & 0xfff0 | 1 | ((last >> 16) as u32 & 0xfff0 | 1) << 16;
                base = (start >> 32) as u32;
                limit = (last >> 32) as u32;
            }
        }
        // The upper halves change while the low window is empty.
        config.write32(bdf, 0x24, 0x0001_fff1).ok_or(Error::Access)?;
        config.write32(bdf, 0x28, base).ok_or(Error::Access)?;
        config.write32(bdf, 0x2c, limit).ok_or(Error::Access)?;
        config.write32(bdf, 0x24, low).ok_or(Error::Access)?;
        let command = config.read32(bdf, COMMAND).ok_or(Error::Access)?;
        config.write16(bdf, COMMAND, (command | MEMORY) as u16).ok_or(Error::Access)?;
    }
    Ok(())
}
/// Give every memory BAR an address if firmware left any function unassigned.
/// `windows` lists delegated (bus address, size) memory windows: the one below
/// 4 GiB takes 32-bit and non-prefetchable BARs, one above takes wide
/// prefetchable BARs. Returns whether anything was reassigned.
pub fn assign_missing(config: &mut impl Config, windows: &[(u64, u64)]) -> Result<bool, Error> {
    if complete(config, 0)? {
        return Ok(false);
    }
    let low = windows.iter().find(|w| w.0 >> 32 == 0).ok_or(Error::Exhausted)?;
    let high = windows.iter().find(|w| w.0 >> 32 != 0);
    let mut pools = Pools {
        memory: Pool { next: low.0, end: low.0 + low.1 },
        prefetch: high.map(|w| Pool { next: w.0, end: w.0 + w.1 }),
    };
    walk(config, 0, &mut pools)?;
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;
    #[derive(Default)]
    struct Fake {
        space: BTreeMap<(u16, u16), u32>,
        // Writable BAR bits: offset -> mask.
        masks: BTreeMap<(u16, u16), u32>,
    }
    impl Fake {
        fn function(&mut self, bdf: u16, id: u32, class: u32, header: u32) {
            self.space.insert((bdf, 0), id);
            self.space.insert((bdf, 8), class << 16);
            self.space.insert((bdf, 12), header << 16);
        }
        fn bridge(&mut self, bdf: u16, secondary: u32, subordinate: u32) {
            self.function(bdf, 0x2824_1b21, 0x0604, 1);
            self.space.insert((bdf, 0x18), (bdf as u32 >> 8) | secondary << 8 | subordinate << 16);
        }
        fn bar(&mut self, bdf: u16, offset: u16, mask: u32, flags: u32) {
            self.masks.insert((bdf, offset), mask);
            self.space.insert((bdf, offset), flags);
        }
        fn wide(&self, bdf: u16, offset: u16) -> u64 {
            (self.space[&(bdf, offset)] & !15) as u64 | (self.space[&(bdf, offset + 4)] as u64) << 32
        }
    }
    impl Config for Fake {
        fn read32(&mut self, bdf: u16, offset: u16) -> Option<u32> {
            Some(self.space.get(&(bdf, offset)).copied().unwrap_or(if offset == 0 { u32::MAX } else { 0 }))
        }
        fn write32(&mut self, bdf: u16, offset: u16, value: u32) -> Option<()> {
            if let Some(mask) = self.masks.get(&(bdf, offset)) {
                let flags = self.space[&(bdf, offset)] & !mask;
                self.space.insert((bdf, offset), value & mask | flags);
            } else {
                self.space.insert((bdf, offset), value);
            }
            Some(())
        }
        fn write16(&mut self, bdf: u16, offset: u16, value: u16) -> Option<()> {
            self.write32(bdf, offset, value as u32)
        }
    }
    const WINDOWS: [(u64, u64); 2] = [(0x6008_0000, 0x1ff8_0000), (0x20_0000_0000, 0x20_0000_0000)];
    // Root port, switch, xHCI on one branch, Cedar on the other.
    fn tree() -> Fake {
        let mut f = Fake::default();
        f.bridge(0, 1, 7);
        f.bridge(0x100, 2, 7);
        f.bridge(0x220, 4, 4);
        f.bridge(0x240, 7, 7);
        f.function(0x400, 0x1142_1b21, 0x0c03, 0);
        f.bar(0x400, 0x10, 0xffff_0000, 4);
        f.bar(0x400, 0x14, u32::MAX, 0);
        f.function(0x700, 0x68f9_1002, 0x0300, 0x80);
        f.bar(0x700, 0x10, 0xf000_0000, 0xc);
        f.bar(0x700, 0x14, u32::MAX, 0);
        f.bar(0x700, 0x18, 0xfffe_0000, 4);
        f.bar(0x700, 0x1c, u32::MAX, 0);
        f.bar(0x700, 0x30, 0xfffe_0000, 0);
        f.function(0x701, 0xaa68_1002, 0x0403, 0);
        f.bar(0x701, 0x10, 0xffff_c000, 4);
        f.bar(0x701, 0x14, u32::MAX, 0);
        f
    }
    #[test]
    fn complete_firmware_assignment_is_left_alone() {
        let mut f = tree();
        for (bdf, offset, address) in [(0x400, 0x10, 0x7020_0004), (0x700, 0x10, 0xc), (0x701, 0x10, 0x7040_0004)] {
            f.space.insert((bdf, offset), address);
            f.space.insert((bdf, COMMAND), 2);
        }
        f.space.insert((0x700, 0x14), 0x20);
        let before = f.space.clone();
        assert_eq!(assign_missing(&mut f, &WINDOWS), Ok(false));
        assert_eq!(f.space, before);
    }
    #[test]
    fn unassigned_cedar_gets_bars_and_each_ancestor_routes_them() {
        let mut f = tree();
        assert_eq!(assign_missing(&mut f, &WINDOWS), Ok(true));
        let vram = f.wide(0x700, 0x10);
        assert_eq!(vram, 0x20_0000_0000);
        assert_eq!(f.space[&(0x700, COMMAND)] & 2, 2);
        let registers = f.wide(0x700, 0x18);
        assert_eq!(registers & 0x1_ffff, 0);
        let rom = f.space[&(0x700, 0x30)] as u64;
        assert_eq!(rom & 1, 0);
        let audio = f.wide(0x701, 0x10);
        let xhci = f.wide(0x400, 0x10);
        assert!(f.space[&(0x701, COMMAND)] & 2 != 0 && audio != 0 && xhci != 0);
        let mut ranges = vec![(xhci, 1u64 << 16), (registers, 1 << 17), (rom, 1 << 17), (audio, 1 << 14)];
        ranges.sort();
        assert!(ranges.windows(2).all(|r| r[0].0 + r[0].1 <= r[1].0), "{ranges:x?}");
        for bridge in [0, 0x100, 0x240] {
            let window = f.space[&(bridge, 0x20)];
            let (base, limit) = (((window & 0xfff0) as u64) << 16, ((window >> 16 & 0xfff0) as u64) << 16 | 0xf_ffff);
            assert!(base <= registers && registers + (1 << 17) - 1 <= limit, "bridge {bridge:x}");
            assert!(base <= audio && audio + (1 << 14) - 1 <= limit, "bridge {bridge:x}");
            let pref = f.space[&(bridge, 0x24)];
            let pbase = ((pref & 0xfff0) as u64) << 16 | (f.space[&(bridge, 0x28)] as u64) << 32;
            let plimit = ((pref >> 16 & 0xfff0) as u64) << 16 | 0xf_ffff | (f.space[&(bridge, 0x2c)] as u64) << 32;
            assert!(pbase <= vram && vram + (1 << 28) - 1 <= plimit, "bridge {bridge:x}");
            assert_eq!(f.space[&(bridge, COMMAND)] & 2, 2);
        }
        // The xHCI branch has no prefetchable BARs, so its window stays empty.
        assert_eq!(f.space[&(0x220, 0x24)], 0x0001_fff1);
    }
    #[test]
    fn exhausted_windows_fail_rather_than_overlap() {
        let mut f = tree();
        assert_eq!(assign_missing(&mut f, &[(0x6000_0000, 0x1_0000), (0x20_0000_0000, 1 << 20)]), Err(Error::Exhausted));
    }
}
