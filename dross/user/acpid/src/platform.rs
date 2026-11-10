/// Exact read-only grants are independent of interpreter state and hardware.
pub(crate) mod scoped_ro {
    pub const VM_FLAGS: u64 = 1;
    pub const WRITABLE: bool = false;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Grant {
        pub page: u64,
        pub size: u64,
        pub exact: u64,
        pub len: u64,
    }
    fn number(value: &str) -> Option<u64> {
        if value.is_empty() || value.starts_with('+') {
            return None;
        }
        match value.strip_prefix("0x") {
            Some(v) => u64::from_str_radix(v, 16).ok(),
            None => value.parse().ok(),
        }
    }
    impl Grant {
        pub fn parse(name: &str) -> Option<Self> {
            let mut fields = name.strip_prefix("region-ro/")?.split('/');
            let grant = Self {
                page: number(fields.next()?)?,
                size: number(fields.next()?)?,
                exact: number(fields.next()?)?,
                len: number(fields.next()?)?,
            };
            if fields.next().is_some()
                || grant.page % 4096 != 0
                || grant.size == 0
                || grant.size % 4096 != 0
                || grant.len == 0
                || grant.exact < grant.page
            {
                return None;
            }
            if grant.exact.checked_add(grant.len)? > grant.page.checked_add(grant.size)? {
                return None;
            }
            Some(grant)
        }
        #[allow(dead_code)] // Also used by the independent read-only NVS fixture.
        pub fn contains(self, address: u64, length: u64) -> bool {
            address >= self.exact
                && address
                    .checked_add(length)
                    .zip(self.exact.checked_add(self.len))
                    .is_some_and(|(end, limit)| end <= limit)
        }
        pub fn mapped_exact(self, mapped_page: u64) -> Option<u64> {
            mapped_page.checked_add(self.size)?;
            mapped_page.checked_add(self.exact.checked_sub(self.page)?)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn exact_read_only_view_excludes_other_bytes_in_the_mapped_page() {
            let g = Grant::parse("region-ro/0x7cf7a000/0x1000/0x7cf7a0f0/1").unwrap();
            assert!(g.contains(0x7cf7a0f0, 1));
            assert!(!g.contains(0x7cf7a0ef, 1));
            assert!(!g.contains(0x7cf7a0f0, 2));
            assert_eq!(g.mapped_exact(0x100000), Some(0x1000f0));
            assert_eq!(VM_FLAGS, 1);
            assert_eq!(VM_FLAGS & 2, 0);
            assert!(!WRITABLE);
        }
        #[test]
        fn decimal_and_multiple_pages_have_the_same_checked_contract() {
            let g = Grant::parse("region-ro/4096/8192/8192/4096").unwrap();
            assert_eq!((g.page, g.size, g.exact, g.len), (4096, 8192, 8192, 4096));
            assert!(g.contains(12287, 1));
            assert!(!g.contains(12288, 1));
        }
        #[test]
        fn malformed_arity_permissions_and_numbers_never_become_grants() {
            for name in [
                "region/4096/4096/4096/1",
                "region-ro/4096/4096/4096",
                "region-ro/4096/4096/4096/1/1",
                "region-ro//4096/4096/1",
                "region-ro/+4096/4096/4096/1",
                "region-ro/0x/4096/4096/1",
                "region-ro/4096/4096/no/1",
            ] {
                assert_eq!(Grant::parse(name), None, "{name}");
            }
        }
        #[test]
        fn alignment_empty_ranges_and_outside_exact_views_are_rejected() {
            for name in [
                "region-ro/4097/4096/4097/1",
                "region-ro/4096/4097/4096/1",
                "region-ro/4096/0/4096/1",
                "region-ro/4096/4096/4096/0",
                "region-ro/4096/4096/4095/1",
                "region-ro/4096/4096/8191/2",
            ] {
                assert_eq!(Grant::parse(name), None, "{name}");
            }
        }
        #[test]
        fn physical_and_virtual_wraparound_cannot_extend_a_grant() {
            assert!(
                Grant::parse("region-ro/0xfffffffffffff000/0x1000/0xfffffffffffff000/1").is_none()
            );
            assert!(Grant::parse("region-ro/0/4096/1/18446744073709551615").is_none());
            let g = Grant::parse("region-ro/4096/4096/4096/1").unwrap();
            assert_eq!(g.mapped_exact(u64::MAX - 4095), None);
            assert!(!g.contains(4096, u64::MAX));
        }
    }
}
// End of standalone scoped_ro parser/tests.

use acpi_runtime::{
    Host, INVALID_ARGUMENT, InterruptHandler, NOT_FOUND, PciAddress, Result, Status, TIMEOUT,
};
use alloc::{boxed::Box, vec::Vec};
use core::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use deck_power::{Ec, EcError, EcIo};
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};

struct Region {
    base: u64,
    len: u64,
    at: u64,
    writable: bool,
}
impl Region {
    fn contains(&self, address: u64, length: usize) -> bool {
        address >= self.base
            && address
                .checked_add(length as u64)
                .zip(self.base.checked_add(self.len))
                .is_some_and(|(end, limit)| end <= limit)
    }
    fn pointer(&self, address: u64) -> *mut c_void {
        self.at
            .checked_add(address.checked_sub(self.base).expect("ACPI physical view"))
            .expect("ACPI virtual view") as *mut c_void
    }
}
struct Irq {
    handler: InterruptHandler,
    context: usize,
}
pub struct Platform {
    rsdp: u64,
    ecam: u64,
    regions: Vec<Region>,
    ports: Vec<(u16, u32)>,
    ec: spin::Mutex<Ec<Ports>>,
    irqs: spin::Mutex<Vec<Box<Irq>>>,
    irq_masked: AtomicBool,
    polling: AtomicBool,
    irq_depth: AtomicUsize,
    missing: spin::Mutex<Vec<(u64, usize)>>,
    startup_deadline: AtomicU64,
    sleep_timer: Handle,
    events: Option<Handle>,
}
fn number(value: &str) -> Option<u64> {
    match value.strip_prefix("0x") {
        Some(v) => u64::from_str_radix(v, 16).ok(),
        None => value.parse().ok(),
    }
}
fn fields(value: &str) -> Vec<u64> {
    value.split_whitespace().filter_map(number).collect()
}
impl Platform {
    pub fn from_bootstrap(b: &Bootstrap) -> Self {
        let mut regions = Vec::new();
        let mut ports = Vec::new();
        for (name, handle) in &b.handles {
            if let Some(index) = name
                .strip_prefix("firmware/")
                .or_else(|| name.strip_prefix("acpi/"))
            {
                let (page, size, writable, exacts) =
                    if let Some(info) = b.value(&alloc::format!("acpi-map/{index}")) {
                        let f = fields(info);
                        assert_eq!(f.len(), 3, "ACPI mapping metadata fields");
                        assert!(f[2] <= 1, "ACPI mapping permissions");
                        let index = number(index).expect("ACPI mapping index");
                        let mut exacts = Vec::new();
                        for (_, info) in b
                            .values
                            .iter()
                            .filter(|(name, _)| name.starts_with("acpi-region/"))
                        {
                            let r = fields(info);
                            assert_eq!(r.len(), 3, "ACPI exact-region metadata fields");
                            if r[0] == index {
                                exacts.push((r[1], r[2]));
                            }
                        }
                        assert!(!exacts.is_empty(), "ACPI mapping has no exact regions");
                        (f[0], f[1], f[2] != 0, exacts)
                    } else {
                        let info = b
                            .value(&alloc::format!("firmware-range/{index}"))
                            .or_else(|| b.value(&alloc::format!("acpi-range/{index}")))
                            .expect("ACPI range metadata");
                        let f = fields(info);
                        assert_eq!(f.len(), 5, "ACPI range metadata fields");
                        (f[0], f[1], f[4] != 0, alloc::vec![(f[2], f[3])])
                    };
                let end = page.checked_add(size).expect("ACPI mapping overflow");
                assert!(page % 4096 == 0 && size != 0 && size % 4096 == 0);
                assert!(exacts.iter().all(|&(exact, len)| len != 0
                    && exact >= page
                    && exact.checked_add(len).is_some_and(|e| e <= end)));
                let at = sys::vm_map(*handle, 0, size, 0, if writable { 3 } else { 1 })
                    .expect("ACPI firmware mapping");
                let _ = sys::close(*handle);
                for (exact, len) in exacts {
                    regions.push(Region {
                        base: exact,
                        len,
                        at: at + exact - page,
                        writable,
                    });
                }
            } else if name.starts_with("region-ro/") {
                let grant = scoped_ro::Grant::parse(name).expect("ACPI exact read-only grant");
                let memory = sys::mem_physical(*handle, grant.page, grant.size)
                    .expect("ACPI scoped read-only memory");
                let at = sys::vm_map(memory, 0, grant.size, 0, scoped_ro::VM_FLAGS)
                    .expect("ACPI read-only mapping");
                let _ = sys::close(memory);
                let _ = sys::close(*handle);
                regions.push(Region {
                    base: grant.exact,
                    len: grant.len,
                    at: grant.mapped_exact(at).expect("ACPI exact virtual range"),
                    writable: scoped_ro::WRITABLE,
                });
            } else if let Some(info) = name.strip_prefix("region/") {
                let (base, size) = info.split_once('/').expect("MMIO range name");
                let base = number(base).expect("MMIO base");
                let size = number(size).expect("MMIO length");
                // Pages the kernel keeps (the AMD IOMMU function's configuration space) stay unmapped, and AML
                // that reaches them is reported as a missing mapping. The Deck's LPC page stays mappable for AML.
                let runs = sys::map_physical_runs(*handle, base, size, 3).expect("ACPI scoped MMIO");
                let _ = sys::close(*handle);
                if runs.iter().map(|r| r.1).sum::<u64>() != size {
                    println!("acpid: {base:#x}+{size:#x} mapped around kernel-kept pages");
                }
                for (base, len, at) in runs {
                    regions.push(Region {
                        base,
                        len,
                        at,
                        writable: true,
                    });
                }
            } else if let Some(info) = name.strip_prefix("ports/") {
                let (base, size) = info.split_once('/').expect("IO range name");
                let base = number(base).expect("IO base");
                let size = number(size).expect("IO length");
                assert!(base < 65536 && size <= 65536 - base);
                sys::ioport_enable(*handle, base as u16, size as u32)
                    .expect("ACPI scoped IO ports");
                let _ = sys::close(*handle);
                ports.push((base as u16, size as u32));
            }
        }
        println!(
            "acpid: {} firmware/MMIO mappings, {} IO ranges",
            regions.len(),
            ports.len()
        );
        Self {
            rsdp: b.value_u64("rsdp").expect("RSDP physical address"),
            ecam: b.value_u64("ecam").unwrap_or(0),
            regions,
            ports,
            ec: spin::Mutex::new(Ec::new(Ports, 50_000)),
            irqs: spin::Mutex::new(Vec::new()),
            irq_masked: AtomicBool::new(false),
            polling: AtomicBool::new(false),
            irq_depth: AtomicUsize::new(0),
            missing: spin::Mutex::new(Vec::new()),
            startup_deadline: AtomicU64::new(sys::after_ms(10_000)),
            sleep_timer: sys::notify_create().expect("ACPI sleep timer"),
            events: b.handle("events"),
        }
    }
    pub fn startup_budget(&self) -> Result<()> {
        let deadline = self.startup_deadline.load(Ordering::Acquire);
        if deadline != 0 && sys::clock() >= deadline {
            Err(TIMEOUT)
        } else {
            Ok(())
        }
    }
    pub fn startup_complete(&self) {
        self.startup_deadline.store(0, Ordering::Release);
    }
    pub fn enable_polling(&self) {
        self.polling.store(true, Ordering::Release);
    }
    pub fn pause_polling(&self) {
        self.polling.store(false, Ordering::Release);
    }
    pub fn begin_operation(&self) {
        self.startup_deadline
            .store(sys::after_ms(5_000), Ordering::Release);
    }
    pub fn has_rtc_ports(&self) -> bool {
        self.io_allowed(0x70, 1) && self.io_allowed(0x71, 1)
    }
    fn io_allowed(&self, port: u16, width: u8) -> bool {
        self.ports
            .iter()
            .any(|&(base, len)| port >= base && port as u32 + width as u32 <= base as u32 + len)
    }
    fn pci_pointer(
        &self,
        address: PciAddress,
        offset: usize,
        width: u8,
        write: bool,
    ) -> Result<*mut c_void> {
        if !matches!(width, 1 | 2 | 4)
            || address.segment != 0
            || self.ecam == 0
            || offset % width as usize != 0
        {
            return Err(INVALID_ARGUMENT);
        }
        let at = self.ecam
            + ((address.bus as u64) << 20)
            + ((address.device as u64) << 15)
            + ((address.function as u64) << 12)
            + offset as u64;
        self.regions
            .iter()
            .find(|r| r.contains(at, width as usize) && (!write || r.writable))
            .map(|r| r.pointer(at))
            .ok_or_else(|| {
                println!(
                    "acpid: PCI config mapping denied {:02x}:{:02x}.{} {at:#x}/{width}",
                    address.bus, address.device, address.function
                );
                acpi_runtime::DENIED
            })
    }
    /// Poll only after EC ownership/_REG is established. IOAPIC stays masked;
    /// these callbacks execute in this service's serialized interrupt domain.
    pub fn poll_irqs(&self) {
        if !self.polling.load(Ordering::Acquire)
            || self.irq_masked.load(Ordering::Acquire)
            || self.irq_depth.load(Ordering::Acquire) != 0
        {
            return;
        }
        let mut callbacks = [None; 8];
        for (out, irq) in callbacks.iter_mut().zip(self.irqs.lock().iter()) {
            *out = Some((irq.handler, irq.context));
        }
        self.irq_depth.fetch_add(1, Ordering::AcqRel);
        for (handler, context) in callbacks.into_iter().flatten() {
            unsafe {
                handler(context as *mut c_void);
            }
        }
        self.irq_depth.fetch_sub(1, Ordering::AcqRel);
    }
}
fn ec_status(error: EcError) -> Status {
    match error {
        EcError::InputBusy | EcError::OutputEmpty => TIMEOUT,
        EcError::StaleOutput => acpi_runtime::DENIED,
        EcError::AddressRange => INVALID_ARGUMENT,
    }
}

unsafe impl Host for Platform {
    fn flush_cpu_cache(&self) {
        panic!("final ACPI sleep entry belongs to the kernel");
    }
    fn rsdp(&self) -> u64 {
        self.rsdp
    }
    fn map(&self, address: u64, length: usize) -> *mut c_void {
        if self.startup_budget().is_err() {
            return ptr::null_mut();
        }
        if let Some(region) = self.regions.iter().find(|r| r.contains(address, length)) {
            return region.pointer(address);
        }
        let mut missing = self.missing.lock();
        if missing.len() < 32 && !missing.contains(&(address, length)) {
            println!("acpid: missing scoped mapping {address:#x}+{length:#x}");
            missing.push((address, length));
        }
        ptr::null_mut()
    }
    unsafe fn unmap(&self, _address: *mut c_void, _length: usize) {} // All explicit grant mappings live with the service.
    fn log(&self, level: u32, message: &str) {
        println!("acpid: uACPI[{level}] {}", message.trim_end());
    }
    fn io_read(&self, port: u16, width: u8) -> Result<u32> {
        self.startup_budget()?;
        if !self.io_allowed(port, width) {
            println!("acpid: IO read denied {port:#x}/{width}");
            return Err(acpi_runtime::DENIED);
        }
        unsafe {
            match width {
                1 => {
                    let v: u8;
                    core::arch::asm!("in al, dx",in("dx")port,out("al")v,options(nomem,nostack,preserves_flags));
                    Ok(v as u32)
                }
                2 => {
                    let v: u16;
                    core::arch::asm!("in ax, dx",in("dx")port,out("ax")v,options(nomem,nostack,preserves_flags));
                    Ok(v as u32)
                }
                4 => {
                    let v: u32;
                    core::arch::asm!("in eax, dx",in("dx")port,out("eax")v,options(nomem,nostack,preserves_flags));
                    Ok(v)
                }
                _ => Err(INVALID_ARGUMENT),
            }
        }
    }
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()> {
        self.startup_budget()?;
        if !self.io_allowed(port, width) {
            println!("acpid: IO write denied {port:#x}/{width}");
            return Err(acpi_runtime::DENIED);
        }
        unsafe {
            match width {
                1 => {
                    core::arch::asm!("out dx, al",in("dx")port,in("al")value as u8,options(nomem,nostack,preserves_flags))
                }
                2 => {
                    core::arch::asm!("out dx, ax",in("dx")port,in("ax")value as u16,options(nomem,nostack,preserves_flags))
                }
                4 => {
                    core::arch::asm!("out dx, eax",in("dx")port,in("eax")value,options(nomem,nostack,preserves_flags))
                }
                _ => return Err(INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
    fn pci_read(&self, address: PciAddress, offset: usize, width: u8) -> Result<u32> {
        self.startup_budget()?;
        let at = self.pci_pointer(address, offset, width, false)?;
        unsafe {
            match width {
                1 => Ok(at.cast::<u8>().read_volatile() as u32),
                2 => Ok(at.cast::<u16>().read_volatile() as u32),
                4 => Ok(at.cast::<u32>().read_volatile()),
                _ => Err(INVALID_ARGUMENT),
            }
        }
    }
    fn pci_write(&self, address: PciAddress, offset: usize, width: u8, value: u32) -> Result<()> {
        self.startup_budget()?;
        let at = self.pci_pointer(address, offset, width, true)?;
        unsafe {
            match width {
                1 => at.cast::<u8>().write_volatile(value as u8),
                2 => at.cast::<u16>().write_volatile(value as u16),
                4 => at.cast::<u32>().write_volatile(value),
                _ => return Err(INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
    fn ec_read(&self, address: u8) -> Result<u8> {
        self.startup_budget()?;
        if !self.io_allowed(0x62, 1) || !self.io_allowed(0x66, 1) {
            return Err(acpi_runtime::DENIED);
        }
        self.ec.lock().read(address).map_err(ec_status)
    }
    fn ec_write(&self, address: u8, value: u8) -> Result<()> {
        self.startup_budget()?;
        if !self.io_allowed(0x62, 1) || !self.io_allowed(0x66, 1) {
            return Err(acpi_runtime::DENIED);
        }
        self.ec.lock().write(address, value).map_err(ec_status)
    }
    fn ec_query(&self) -> Result<Option<u8>> {
        self.startup_budget()?;
        if !self.io_allowed(0x62, 1) || !self.io_allowed(0x66, 1) {
            return Err(acpi_runtime::DENIED);
        }
        self.ec.lock().query().map_err(ec_status)
    }
    fn now_ns(&self) -> u64 {
        sys::clock()
    }
    fn stall_us(&self, us: u8) {
        let start = sys::clock();
        while sys::clock().wrapping_sub(start) < us as u64 * 1000 {
            core::hint::spin_loop();
        }
    }
    fn sleep_ms(&self, ms: u64) {
        let end = sys::after_ms(ms);
        let budget = self.startup_deadline.load(Ordering::Acquire);
        let end = if budget == 0 { end } else { end.min(budget) };
        while sys::clock() < end {
            self.poll_irqs();
            let _ = sys::notify_wait(self.sleep_timer, end.min(sys::after_ms(1)));
        }
    }
    fn relax(&self) {
        self.poll_irqs();
        sys::yield_now();
    }
    fn thread_id(&self) -> usize {
        1
    } // One interpreter owner, with IRQ work deferred to that thread.
    fn irq_save(&self) -> usize {
        usize::from(self.irq_masked.swap(true, Ordering::AcqRel))
    }
    fn irq_restore(&self, state: usize) {
        self.irq_masked.store(state != 0, Ordering::Release);
    }
    fn install_irq(
        &self,
        irq: u32,
        handler: InterruptHandler,
        context: *mut c_void,
    ) -> Result<*mut c_void> {
        if irq != 9 {
            return Err(acpi_runtime::UNIMPLEMENTED);
        }
        let mut irqs = self.irqs.lock();
        if irqs.len() >= 8 {
            return Err(acpi_runtime::OUT_OF_MEMORY);
        }
        let mut item = Box::new(Irq {
            handler,
            context: context as usize,
        });
        let handle = (&mut *item as *mut Irq).cast();
        irqs.push(item);
        println!("acpid: SCI {irq} retained for serialized polling; IOAPIC masked");
        Ok(handle)
    }
    unsafe fn uninstall_irq(&self, handler: InterruptHandler, handle: *mut c_void) -> Result<()> {
        let mut irqs = self.irqs.lock();
        let index = irqs
            .iter()
            .position(|i| {
                ptr::eq(&**i, handle.cast::<Irq>()) && core::ptr::fn_addr_eq(i.handler, handler)
            })
            .ok_or(NOT_FOUND)?;
        irqs.remove(index);
        Ok(())
    }
    fn wait_for_irqs(&self) -> Result<()> {
        if self.irq_depth.load(Ordering::Acquire) == 0 {
            Ok(())
        } else {
            Err(acpi_runtime::DENIED)
        }
    }
    fn cancellation_error(&self) -> Option<Status> {
        self.startup_budget().err()
    }
    fn power_button(&self) {
        println!("acpid: power button");
        if let Some(events) = self.events {
            for pressed in [1, 0] {
                let mut packet = [0u8; 16];
                packet[..4].copy_from_slice(b"DPW1");
                packet[4] = 1;
                packet[5] = pressed;
                packet[8..].copy_from_slice(&sys::clock().to_le_bytes());
                if let Err(error) = sys::channel_write(events, &packet, &[]) {
                    println!("acpid: power event delivery failed {error:?}");
                }
            }
        }
    }
}

struct Ports;
unsafe fn in8(port: u16) -> u8 {
    let v: u8;
    unsafe {
        core::arch::asm!("in al, dx",in("dx")port,out("al")v,options(nomem,nostack,preserves_flags));
    }
    v
}
unsafe fn out8(port: u16, value: u8) {
    unsafe {
        core::arch::asm!("out dx, al",in("dx")port,in("al")value,options(nomem,nostack,preserves_flags));
    }
}
impl EcIo for Ports {
    fn status(&mut self) -> u8 {
        unsafe { in8(0x66) }
    }
    fn read_data(&mut self) -> u8 {
        unsafe { in8(0x62) }
    }
    fn write_command(&mut self, value: u8) {
        unsafe {
            out8(0x66, value);
        }
    }
    fn write_data(&mut self, value: u8) {
        unsafe {
            out8(0x62, value);
        }
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn relax(&mut self) {
        sys::yield_now();
    }
}
