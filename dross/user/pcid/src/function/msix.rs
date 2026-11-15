//! One MSI-X entry using a platform-provided inbound route.
use super::*;
use alloc::vec::Vec;
use dross_abi::{rights, vm};

struct Mapping { memory: Handle, base: u64, len: u64 }
impl Drop for Mapping {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.base, self.len);
        let _ = sys::close(self.memory);
    }
}
pub(super) struct Enabled {
    _mapping: Mapping,
    table: u64,
    saved: Vec<[u32; 4]>,
    cap: u16,
    control: u16,
    notification: Handle,
}
fn capability(config: &mut impl ConfigSpace, bdf: u16) -> Option<u16> {
    if config.read32(bdf, 4) & (1 << 20) == 0 { return None; }
    let mut at = config.read32(bdf, 0x34) & 0xff;
    let mut visited = [false; 256];
    while (0x40..=0xfc).contains(&at) && at & 3 == 0 && !visited[at as usize] {
        visited[at as usize] = true;
        let header = config.read32(bdf, at as u16);
        if header & 0xff == 0x11 { return Some(at as u16); }
        at = header >> 8 & 0xff;
    }
    None
}
/// Table restoration still needs MMIO decoding when the driver already turned
/// it off. Never enable bus mastering while temporarily restoring decoding.
fn memory_for_restore(config: &mut impl ConfigSpace, bdf: u16) -> Result<u16, Error> {
    let command = config.read32(bdf, COMMAND) as u16;
    if command == u16::MAX { return Err(Error::NoResources); }
    if command as u32 & COMMAND_MASTER != 0 { return Err(Error::Busy); }
    if command & 2 == 0 {
        config.write16(bdf, COMMAND, command | 2);
        if config.read32(bdf, COMMAND) as u16 != command | 2 {
            config.write16(bdf, COMMAND, command);
            return Err(Error::NoResources);
        }
    }
    Ok(command)
}

fn disabled_readback(header: u32) -> bool {
    header & 0xff == 0x11 && header >> 16 & 0xc000 == 0x4000
}

impl Enabled {
    pub(super) fn enable(config: &mut impl ConfigSpace, info: &Info, resource: Handle,
        notification: Handle, bits: u64, index: u64) -> Result<(Self, Handle), Error> {
        // nvmed uses one vector shared by its admin and I/O completion queues.
        if index != 0 || bits == 0 { return Err(Error::InvalidArgs); }
        let bdf = info.bdf;
        let cap = capability(config, bdf).ok_or(Error::NotFound)?;
        let control = (config.read32(bdf, cap) >> 16) as u16;
        if control & (1 << 15) != 0 { return Err(Error::Busy); }
        let location = config.read32(bdf, cap + 4);
        let count = (control & 0x7ff) as u64 + 1;
        // This broker delegates only BAR0. Refuse other table BARs.
        if location & 7 != 0 { return Err(Error::NotFound); }
        let offset = (location & !7) as u64;
        let bar = info.bars[0];
        if offset.checked_add(count * 16).is_none_or(|end| end > bar.size)
            || bar.phys & 4095 != 0 || bar.size < 4096 { return Err(Error::OutOfRange); }
        let command = config.read32(bdf, COMMAND) as u16;
        if command == u16::MAX { return Err(Error::NoResources); }
        if command & 2 == 0 { return Err(Error::Busy); }
        let len = bar.size.next_multiple_of(4096);
        let memory = sys::mem_physical(resource, bar.phys, len)?;
        let base = match sys::vm_map(memory, 0, len, 0, vm::READ | vm::WRITE) {
            Ok(base) => base,
            Err(error) => { let _ = sys::close(memory); return Err(error); }
        };
        let mapping = Mapping { memory, base, len };
        let table = base + offset;
        let mut saved = Vec::new();
        saved.try_reserve_exact(count as usize).map_err(|_| Error::NoMemory)?;
        designware::fence();
        for entry in 0..count {
            let p = (table + entry * 16) as *const u32;
            // SAFETY: the validated table lies within the mapped BAR.
            saved.push(unsafe { [p.read_volatile(), p.add(1).read_volatile(), p.add(2).read_volatile(), p.add(3).read_volatile()] });
        }
        let token = sys::dup(notification, rights::ALL)?;
        let (address, data) = match config.allocate_msi(notification, bits) {
            Ok(route) => route,
            Err(error) => { let _ = sys::close(token); return Err(error); }
        };
        // Mask the whole function before enabling it. Mask every other entry
        // too, so stale firmware entries cannot route unexpected messages.
        config.write16(bdf, cap + 2, control | (1 << 14));
        for entry in 0..count {
            unsafe { ((table + entry * 16 + 12) as *mut u32).write_volatile(1); }
        }
        let p = table as *mut u32;
        unsafe {
            p.write_volatile(address as u32);
            p.add(1).write_volatile((address >> 32) as u32);
            p.add(2).write_volatile(data as u32);
        }
        designware::fence();
        unsafe { p.add(3).write_volatile(0); }
        designware::fence();
        config.write16(bdf, cap + 2, (control | (1 << 15)) & !(1 << 14));
        let _ = config.read32(bdf, cap); // Complete posted configuration writes.
        println!("pci-function: {:04x} MSI-X entry0 address={address:#x} data={data}", bdf);
        Ok((Self { _mapping: mapping, table, saved, cap, control, notification }, token))
    }
    pub(super) fn disable(self, config: &mut impl ConfigSpace, bdf: u16) -> Result<(), Self> {
        // The shared receiver must not reuse a route while this function can
        // still issue DMA/MSI. A failed stop retains the route and notification.
        let command = match memory_for_restore(config, bdf) { Ok(command) => command, Err(_) => return Err(self) };
        config.write16(bdf, self.cap + 2, (self.control | (1 << 14)) & !(1 << 15));
        if !disabled_readback(config.read32(bdf, self.cap)) {
            config.write16(bdf, COMMAND, command);
            return Err(self);
        }
        // Keep the route and notification until both table and configuration
        // restoration are verified. Errors can then retry without stale handles.
        for (entry, old) in self.saved.iter().enumerate() {
            let p = (self.table + entry as u64 * 16) as *mut u32;
            for (word, value) in old.iter().enumerate() {
                unsafe { p.add(word).write_volatile(*value); }
            }
        }
        designware::fence();
        for (entry, old) in self.saved.iter().enumerate() {
            let p = (self.table + entry as u64 * 16) as *const u32;
            for (word, value) in old.iter().enumerate() {
                if unsafe { p.add(word).read_volatile() } != *value {
                    config.write16(bdf, COMMAND, command);
                    return Err(self);
                }
            }
        }
        config.write16(bdf, self.cap + 2, self.control);
        let header = config.read32(bdf, self.cap);
        if header & 0xff != 0x11 || (header >> 16) as u16 != self.control {
            config.write16(bdf, COMMAND, command);
            return Err(self);
        }
        config.write16(bdf, COMMAND, command);
        if config.read32(bdf, COMMAND) as u16 != command { return Err(self); }
        if config.release_msi().is_err() { return Err(self); }
        let _ = sys::close(self.notification);
        // Mapping stays alive through restoration, then Drop unmaps it.
        drop(self);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Config([u32; 64]);
    impl ConfigSpace for Config {
        fn read32(&mut self, _: u16, at: u16) -> u32 { self.0[at as usize / 4] }
        fn write32(&mut self, _: u16, _: u16, _: u32) { panic!("unexpected config write") }
        fn write8(&mut self, _: u16, _: u16, _: u8) { panic!("unexpected config write") }
        fn write16(&mut self, _: u16, at: u16, value: u16) {
            assert_eq!(at, COMMAND); self.0[1] = self.0[1] & 0xffff0000 | value as u32;
        }
    }
    fn config() -> Config {
        let mut c = Config([0; 64]);
        c.0[1] = 1 << 20;
        c.0[0x34 / 4] = 0x40;
        c.0[0x40 / 4] = (15 << 16) | 0x11;
        c.0[0x44 / 4] = 0x2000;
        c
    }
    fn info() -> Info {
        let mut info = Info { bdf: 0x600, vendor: 0x8086, device: 0xf1a5, class: 0x010802, bars: Default::default() };
        info.bars[0] = Bar { phys: 0x50000000, size: 0x2000, flags: 0 };
        info
    }
    #[test]
    fn capability_walk_rejects_cycles_and_unaligned_links() {
        let mut c = config();
        assert_eq!(capability(&mut c, 0x600), Some(0x40));
        c.0[0x40 / 4] = 0x4001;
        assert_eq!(capability(&mut c, 0x600), None);
        c.0[0x40 / 4] = 0x4301;
        assert_eq!(capability(&mut c, 0x600), None);
    }
    #[test]
    fn invalid_requests_and_tables_fail_before_mapping_or_route_allocation() {
        for (bits, index, wanted) in [(0, 0, Error::InvalidArgs), (1, 1, Error::InvalidArgs), (1, 0, Error::OutOfRange)] {
            let result = Enabled::enable(&mut config(), &info(), Handle(0), Handle(0), bits, index);
            assert!(matches!(result, Err(error) if error == wanted));
        }
        let mut c = config(); c.0[0x44 / 4] |= 1;
        assert!(matches!(Enabled::enable(&mut c, &info(), Handle(0), Handle(0), 1, 0), Err(Error::NotFound)));
    }
    #[test]
    fn restoration_can_enable_memory_decoding_but_never_bus_mastering() {
        let mut c = config();
        assert_eq!(memory_for_restore(&mut c, 0x600), Ok(0));
        assert_eq!(c.0[1] & 0xffff, 2);
        assert_eq!(memory_for_restore(&mut c, 0x600), Ok(2));
        c.0[1] |= COMMAND_MASTER;
        assert_eq!(memory_for_restore(&mut c, 0x600), Err(Error::Busy));
        assert_eq!(c.0[1] & 0xffff, 6);
    }

    #[test]
    fn a_failed_or_stale_disable_readback_cannot_release_the_route() {
        assert!(disabled_readback(0x400f0011));
        for header in [u32::MAX, 0x800f0011, 0xc00f0011, 0x000f0011, 0x400f0005] {
            assert!(!disabled_readback(header));
        }
    }

    #[test]
    fn temporary_decoding_rejects_gone_stale_and_bus_master_readback() {
        struct Readback { after: u32, reads: usize, writes: Vec<u16> }
        impl ConfigSpace for Readback {
            fn read32(&mut self, _: u16, at: u16) -> u32 {
                assert_eq!(at, COMMAND);
                self.reads += 1;
                if self.reads == 1 { 0 } else { self.after }
            }
            fn write16(&mut self, _: u16, at: u16, value: u16) {
                assert_eq!(at, COMMAND);
                self.writes.push(value);
            }
            fn write32(&mut self, _: u16, _: u16, _: u32) { unreachable!() }
            fn write8(&mut self, _: u16, _: u16, _: u8) { unreachable!() }
        }
        for after in [0, 6, u32::MAX, 0x102] {
            let mut c = Readback { after, reads: 0, writes: Vec::new() };
            assert_eq!(memory_for_restore(&mut c, 0x600), Err(Error::NoResources));
            assert_eq!(c.writes, [2, 0], "restore the original command on mismatch");
        }
        let mut c = Readback { after: 2, reads: 0, writes: Vec::new() };
        assert_eq!(memory_for_restore(&mut c, 0x600), Ok(0));
        assert_eq!(c.writes, [2]);
        let mut c = config(); c.0[1] = u32::MAX;
        assert_eq!(memory_for_restore(&mut c, 0x600), Err(Error::NoResources));
    }

}
