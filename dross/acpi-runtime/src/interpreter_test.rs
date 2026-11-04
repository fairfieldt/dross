//! Exercise the actual C interpreter through the Rust host ABI, using fake
//! physical memory and fixed registers. No machine IO or host MMIO is accessed.
extern crate std;
use super::*;
use alloc::{boxed::Box, vec, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use core::{cell::UnsafeCell, ptr};

struct FakeHost {
    tables: Vec<(u64, Box<[UnsafeCell<u8>]>)>,
    io: spin::Mutex<Box<[u8]>>,
    clock: AtomicU64,
    buttons: AtomicU64,
    sci: spin::Mutex<Option<(InterruptHandler, usize)>>,
}
// A single Runtime owns this fake physical memory, including writable FACS.
unsafe impl Sync for FakeHost {}
fn checksum(table: &mut [u8], at: usize) {
    table[at] = 0;
    table[at] = 0u8.wrapping_sub(table.iter().fold(0u8, |sum, &v| sum.wrapping_add(v)));
}
fn sdt(signature: &[u8; 4], size: usize) -> Vec<u8> {
    let mut out = vec![0; size];
    out[..4].copy_from_slice(signature);
    out[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    out[8] = 2;
    out[10..16].copy_from_slice(b"DROSS ");
    out[16..24].copy_from_slice(b"HOSTTEST");
    out
}
fn fake_host() -> &'static FakeHost {
    let mut aml = vec![
        0x5b, 0x80, b'T', b'R', b'E', b'G', 1, 0x0b, 0, 5, 1, 0x5b, 0x81, 0x0b, b'T', b'R', b'E',
        b'G', 1, b'T', b'F', b'0', b'0', 8, 0x08, b'_', b'S', b'3', b'_', 0x12, 0x08, 0x04, 0x0a,
        3, 0x0a, 3, 0, 0,
    ];
    for (name, hid) in [(b"PWRB", b"PNP0C0C"), (b"BATT", b"PNP0C0A")] {
        aml.extend_from_slice(&[0x5b, 0x82, 0x13]);
        aml.extend_from_slice(name);
        aml.extend_from_slice(&[0x08, b'_', b'H', b'I', b'D', 0x0d]);
        aml.extend_from_slice(hid);
        aml.push(0);
    }
    for (method, device, value) in [
        (b"PRSS", b"PWRB", 0x80),
        (b"WAKE", b"PWRB", 0x02),
        (b"BATS", b"BATT", 0x80),
    ] {
        aml.extend_from_slice(&[0x14, 0x0d]);
        aml.extend_from_slice(method);
        aml.extend_from_slice(&[0, 0x86]);
        aml.extend_from_slice(device);
        aml.extend_from_slice(&[0x0a, value]);
    }
    let mut dsdt = sdt(b"DSDT", 36 + aml.len());
    dsdt[36..].copy_from_slice(&aml);
    checksum(&mut dsdt, 9);
    let mut facs = vec![0; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4..8].copy_from_slice(&64u32.to_le_bytes());
    let mut fadt = sdt(b"FACP", 276);
    fadt[8] = 6;
    fadt[46..48].copy_from_slice(&9u16.to_le_bytes());
    fadt[56..60].copy_from_slice(&0x400u32.to_le_bytes());
    fadt[64..68].copy_from_slice(&0x404u32.to_le_bytes());
    fadt[88] = 4;
    fadt[89] = 2;
    fadt[132..140].copy_from_slice(&0x5000u64.to_le_bytes());
    fadt[140..148].copy_from_slice(&0x4000u64.to_le_bytes());
    checksum(&mut fadt, 9);
    let mut xsdt = sdt(b"XSDT", 44);
    xsdt[36..44].copy_from_slice(&0x3000u64.to_le_bytes());
    checksum(&mut xsdt, 9);
    let mut rsdp = vec![0; 36];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[15] = 2;
    rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
    rsdp[24..32].copy_from_slice(&0x2000u64.to_le_bytes());
    checksum(&mut rsdp[..20], 8);
    checksum(&mut rsdp, 32);
    let tables = vec![
        (0x1000, rsdp.into_boxed_slice()),
        (0x2000, xsdt.into_boxed_slice()),
        (0x3000, fadt.into_boxed_slice()),
        (0x4000, dsdt.into_boxed_slice()),
        (0x5000, facs.into_boxed_slice()),
    ];
    let tables = tables
        .into_iter()
        .map(|(base, bytes)| {
            (
                base,
                bytes
                    .iter()
                    .copied()
                    .map(UnsafeCell::new)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            )
        })
        .collect();
    let mut io = vec![0; 65536].into_boxed_slice();
    io[0x500] = 0xa5;
    Box::leak(Box::new(FakeHost {
        tables,
        io: spin::Mutex::new(io),
        clock: AtomicU64::new(0),
        buttons: AtomicU64::new(0),
        sci: spin::Mutex::new(None),
    }))
}
unsafe impl Host for FakeHost {
    fn flush_cpu_cache(&self) {} // Fake hardware test never enters sleep.
    fn rsdp(&self) -> u64 {
        0x1000
    }
    fn map(&self, address: u64, length: usize) -> *mut c_void {
        for (base, bytes) in &self.tables {
            if address >= *base
                && address
                    .checked_add(length as u64)
                    .is_some_and(|end| end <= *base + bytes.len() as u64)
            {
                return unsafe {
                    UnsafeCell::raw_get(bytes.as_ptr().add((address - *base) as usize)).cast()
                };
            }
        }
        ptr::null_mut()
    }
    unsafe fn unmap(&self, _address: *mut c_void, _length: usize) {}
    fn log(&self, level: u32, message: &str) {
        std::eprintln!("uACPI[{level}]: {message}");
    }
    fn io_read(&self, port: u16, width: u8) -> Result<u32> {
        let io = self.io.lock();
        let at = port as usize;
        let mut out = [0; 4];
        if width as usize > 4 || at + width as usize > 65536 {
            return Err(INVALID_ARGUMENT);
        }
        out[..width as usize].copy_from_slice(&io[at..at + width as usize]);
        Ok(u32::from_le_bytes(out))
    }
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()> {
        let at = port as usize;
        if width as usize > 4 || at + width as usize > 65536 {
            return Err(INVALID_ARGUMENT);
        }
        let mut io = self.io.lock();
        if at >= 0x400 && at + width as usize <= 0x402 {
            for (offset, byte) in value.to_le_bytes()[..width as usize].iter().enumerate() {
                io[at + offset] &= !*byte;
            }
        } else {
            io[at..at + width as usize].copy_from_slice(&value.to_le_bytes()[..width as usize]);
        }
        Ok(())
    }
    fn pci_read(&self, _address: PciAddress, _offset: usize, _width: u8) -> Result<u32> {
        Err(NOT_FOUND)
    }
    fn pci_write(
        &self,
        _address: PciAddress,
        _offset: usize,
        _width: u8,
        _value: u32,
    ) -> Result<()> {
        Err(NOT_FOUND)
    }
    fn ec_read(&self, _address: u8) -> Result<u8> {
        Err(UNIMPLEMENTED)
    }
    fn ec_write(&self, _address: u8, _value: u8) -> Result<()> {
        Err(UNIMPLEMENTED)
    }
    fn ec_query(&self) -> Result<Option<u8>> {
        Ok(None)
    }
    fn now_ns(&self) -> u64 {
        self.clock.fetch_add(1000, Ordering::Relaxed)
    }
    fn stall_us(&self, us: u8) {
        self.clock.fetch_add(us as u64 * 1000, Ordering::Relaxed);
    }
    fn sleep_ms(&self, ms: u64) {
        self.clock.fetch_add(ms * 1_000_000, Ordering::Relaxed);
    }
    fn relax(&self) {
        self.clock.fetch_add(1_000_000, Ordering::Relaxed);
    }
    fn thread_id(&self) -> usize {
        1
    }
    fn irq_save(&self) -> usize {
        0
    }
    fn irq_restore(&self, _state: usize) {}
    fn install_irq(
        &self,
        _irq: u32,
        handler: InterruptHandler,
        context: *mut c_void,
    ) -> Result<*mut c_void> {
        *self.sci.lock() = Some((handler, context as usize));
        Ok(1usize as *mut c_void)
    }
    unsafe fn uninstall_irq(&self, _handler: InterruptHandler, _handle: *mut c_void) -> Result<()> {
        *self.sci.lock() = None;
        Ok(())
    }
    fn wait_for_irqs(&self) -> Result<()> {
        Ok(())
    }
    fn power_button(&self) {
        self.buttons.fetch_add(1, Ordering::AcqRel);
    }
}
#[test]
fn interpreter_loads_real_aml_and_evaluates_sleep_package() {
    let _test = crate::TEST_QUEUE_LOCK.lock();
    let host = fake_host();
    let mut runtime = Runtime::new(host, false).expect("interpreter initialization");
    runtime.load_namespace().expect("load real AML interpreter");
    assert_eq!(runtime.sleep_types(3), Ok((3, 3)));
    assert_eq!(runtime.integer(c"\\TF00"), Ok(0xa5));
    assert_eq!(runtime.sleep_types(5), Err(NOT_FOUND));
    assert_eq!(runtime.sleep_types(6), Err(INVALID_ARGUMENT));
    runtime
        .initialize_namespace()
        .expect("initialize namespace");
    assert!(runtime.namespace_initialized());
    assert_eq!(runtime.drain_work(), 0);
    runtime
        .install_power_button()
        .expect("fixed and PNP power button handlers");
    unsafe extern "C" {
        fn uacpi_execute_simple(parent: *mut c_void, path: *const c_char) -> Status;
    }
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\PRSS".as_ptr()),
            OK
        );
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        0,
        "Notify must be deferred"
    );
    runtime.drain_work();
    assert_eq!(host.buttons.load(Ordering::Acquire), 1);
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\WAKE".as_ptr()),
            OK
        );
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\BATS".as_ptr()),
            OK
        );
    }
    runtime.drain_work();
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        1,
        "wake and battery notifications are not presses"
    );
    host.io.lock()[0x401] = 1; // PM1_STS.PWRBTN_STS, while handler enabled PM1_EN.
    let (handler, context) = host.sci.lock().expect("SCI installed");
    unsafe {
        assert_eq!(handler(context as *mut c_void), 1);
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        2,
        "fixed event must be delivered too"
    );
    unsafe {
        handler(context as *mut c_void);
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        2,
        "fixed status must be acknowledged"
    );
}
