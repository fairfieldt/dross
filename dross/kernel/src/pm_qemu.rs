//! Explicit QEMU S3 acceptance test, before DMA drivers or user processes.
//! This privileged Host is linked only by pm-s3-test; production AML lives in
//! the separately scoped native acpid service.
use crate::{cpu, mem, pm, smp, time};
use acpi_runtime::{
    Host, INVALID_ARGUMENT, InterruptHandler, NOT_FOUND, PciAddress, Result, Runtime, Status,
};
use alloc::{boxed::Box, vec::Vec};
use bootinfo::{BootInfo, RegionKind};
use core::{arch::asm, ffi::c_void, ptr};
use x86_64::instructions::port::Port;

struct Irq {
    handler: InterruptHandler,
    _context: usize,
}
struct Platform {
    info: &'static BootInfo,
    ecam: u64,
    irqs: spin::Mutex<Vec<Box<Irq>>>,
}
unsafe impl Host for Platform {
    fn rsdp(&self) -> u64 {
        self.info.rsdp
    }
    fn map(&self, address: u64, length: usize) -> *mut c_void {
        let Some(end) = address.checked_add(length as u64) else {
            return ptr::null_mut();
        };
        if length == 0 || end > self.info.phys_limit {
            return ptr::null_mut();
        }
        if self.info.regions().iter().any(|r| {
            address >= r.start
                && end <= r.end()
                && matches!(
                    r.kind,
                    RegionKind::Usable
                        | RegionKind::Kernel
                        | RegionKind::AcpiTables
                        | RegionKind::AcpiNvs
                )
        }) {
            mem::virt(address) as *mut c_void
        } else {
            mem::map_mmio(address, length as u64) as *mut c_void
        }
    }
    unsafe fn unmap(&self, _address: *mut c_void, _length: usize) {} // Boot-lifetime mappings.
    fn log(&self, level: u32, message: &str) {
        crate::println!("pm-s3: uACPI[{level}] {}", message.trim_end());
    }
    fn io_read(&self, port: u16, width: u8) -> Result<u32> {
        unsafe {
            match width {
                1 => Ok(Port::<u8>::new(port).read() as u32),
                2 => Ok(Port::<u16>::new(port).read() as u32),
                4 => Ok(Port::<u32>::new(port).read()),
                _ => Err(INVALID_ARGUMENT),
            }
        }
    }
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()> {
        unsafe {
            match width {
                1 => Port::<u8>::new(port).write(value as u8),
                2 => Port::<u16>::new(port).write(value as u16),
                4 => Port::<u32>::new(port).write(value),
                _ => return Err(INVALID_ARGUMENT),
            }
        }
        Ok(())
    }
    fn pci_read(&self, address: PciAddress, offset: usize, width: u8) -> Result<u32> {
        let at = self.pci_pointer(address, offset, width)?;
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
        let at = self.pci_pointer(address, offset, width)?;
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
    fn ec_read(&self, _address: u8) -> Result<u8> {
        Err(acpi_runtime::UNIMPLEMENTED)
    }
    fn ec_write(&self, _address: u8, _value: u8) -> Result<()> {
        Err(acpi_runtime::UNIMPLEMENTED)
    }
    fn ec_query(&self) -> Result<Option<u8>> {
        Ok(None)
    }
    fn now_ns(&self) -> u64 {
        time::now_ns()
    }
    fn stall_us(&self, us: u8) {
        time::delay_us(us as u64);
    }
    fn sleep_ms(&self, ms: u64) {
        assert!(ms <= 10_000, "QEMU AML sleep exceeds test budget");
        time::delay_us(ms * 1000);
    }
    fn relax(&self) {
        core::hint::spin_loop();
    }
    fn thread_id(&self) -> usize {
        cpu::index() as usize + 1
    }
    fn irq_save(&self) -> usize {
        let flags: usize;
        unsafe {
            asm!("pushfq","pop {}","cli",out(reg)flags);
        }
        flags
    }
    fn irq_restore(&self, flags: usize) {
        if flags & (1 << 9) != 0 {
            unsafe {
                asm!("sti");
            }
        }
    }
    fn install_irq(
        &self,
        _irq: u32,
        handler: InterruptHandler,
        context: *mut c_void,
    ) -> Result<*mut c_void> {
        // Test executes no SCI callbacks and leaves hardware routing masked.
        // There is no EC, and QMP wakes S3 independently of SCI delivery.
        let mut irq = Box::new(Irq {
            handler,
            _context: context as usize,
        });
        let out = (&mut *irq as *mut Irq).cast();
        self.irqs.lock().push(irq);
        Ok(out)
    }
    unsafe fn uninstall_irq(&self, handler: InterruptHandler, handle: *mut c_void) -> Result<()> {
        let mut irqs = self.irqs.lock();
        let index = irqs
            .iter()
            .position(|irq| ptr::eq(&**irq, handle.cast()) && ptr::fn_addr_eq(irq.handler, handler))
            .ok_or(NOT_FOUND)?;
        irqs.remove(index);
        Ok(())
    }
    fn wait_for_irqs(&self) -> Result<()> {
        Ok(())
    }
    fn flush_cpu_cache(&self) {
        unsafe {
            asm!("wbinvd", options(nostack));
        }
    }
}
impl Platform {
    fn pci_pointer(&self, address: PciAddress, offset: usize, width: u8) -> Result<*mut c_void> {
        if address.segment != 0
            || address.device >= 32
            || address.function >= 8
            || !matches!(width, 1 | 2 | 4)
            || offset % width as usize != 0
            || offset + width as usize > 4096
        {
            return Err(INVALID_ARGUMENT);
        }
        let physical = self.ecam
            + ((address.bus as u64) << 20)
            + ((address.device as u64) << 15)
            + ((address.function as u64) << 12)
            + offset as u64;
        Ok(mem::map_mmio(physical, width as u64) as *mut c_void)
    }
}
unsafe extern "C" {
    fn uacpi_set_waking_vector(address32: u64, address64: u64) -> Status;
    fn uacpi_prepare_for_sleep_state(state: u32) -> Status;
    fn uacpi_enter_sleep_state(state: u32) -> Status;
    fn uacpi_prepare_for_wake_from_sleep_state(state: u32) -> Status;
    fn uacpi_wake_from_sleep_state(state: u32) -> Status;
}
fn check(status: Status) {
    assert_eq!(status, 0, "QEMU ACPI sleep/wake phase failed");
}
unsafe extern "C" fn enter_s3(_arg: u64) -> u64 {
    let result = unsafe { uacpi_enter_sleep_state(3) };
    crate::println!("pm-s3: sleep entry returned without firmware wake: {result}");
    0
}

pub fn s3_test(info: &'static BootInfo, acpi: &crate::firmware::Acpi) {
    assert!(
        cpu::Features::detect().hypervisor && cpu::index() == 0,
        "pm-s3-test requires QEMU BSP"
    );
    let ecam = acpi
        .mcfg
        .as_ref()
        .and_then(|t| ::acpi::mcfg::ranges(t).ok())
        .and_then(|mut r| r.next())
        .expect("QEMU ECAM")
        .base;
    let host = Box::leak(Box::new(Platform {
        info,
        ecam,
        irqs: spin::Mutex::new(Vec::new()),
    }));
    let mut runtime = Runtime::new(host, true).expect("QEMU ACPI runtime");
    runtime.load_namespace().expect("QEMU AML namespace");
    runtime.set_ioapic_interrupt_model().expect("QEMU _PIC");
    runtime.initialize_namespace().expect("QEMU _INI");
    crate::println!(
        "pm-s3: firmware S3 sleep types {:?}",
        runtime.sleep_types(3).expect("QEMU must advertise S3")
    );
    // Nonzero TLS and recognizable live FP/vector state distinguish a real
    // restore from merely returning with reset defaults. Both Rust's kernel
    // target and the uACPI C build disable compiler-generated SSE/AVX.
    let original_fs = cpu::rdmsr(0xc0000100);
    let original_kernel_gs = cpu::rdmsr(0xc0000102);
    let original_xsave = mem::alloc_zeroed(1, 4096);
    let mask = cpu::xsave_mask();
    let pattern = [
        0x01u8, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10, 0x55, 0xaa, 0x33, 0xcc, 0x0f, 0xf0, 0x5a, 0xa5, 0x69, 0x96, 0x3c, 0xc3, 0x87, 0x78,
        0x12, 0x21,
    ];
    let control = 0x077fu16;
    let mxcsr = 0x3f80u32;
    unsafe {
        asm!("xsave64 [{}]",in(reg)original_xsave,in("eax")mask as u32,in("edx")(mask>>32) as u32);
        asm!("fldcw [{cw}]","ldmxcsr [{mx}]",cw=in(reg)&control,mx=in(reg)&mxcsr,options(nostack));
        if mask & 4 != 0 {
            asm!("vmovdqu ymm0, [{}]",in(reg)pattern.as_ptr(),options(nostack));
        } else {
            asm!("movdqu xmm0, [{}]",in(reg)pattern.as_ptr(),options(nostack));
        }
        cpu::wrmsr(0xc0000100, 0x12345678000);
        cpu::wrmsr(0xc0000102, 0x23456789000);
    }
    unsafe {
        check(uacpi_prepare_for_sleep_state(3));
    }
    pm::park_aps(time::now_ns() + 2_000_000_000).expect("park APs before S3");
    let vector = pm::prepare_wake_vector().expect("QEMU FACS wake vector");
    unsafe {
        check(uacpi_set_waking_vector(vector, 0));
    }
    crate::println!("pm-s3: entering firmware S3, wake vector {vector:#x}");
    assert_eq!(
        unsafe { pm::checkpoint_bsp(enter_s3, 0) },
        Ok(true),
        "QEMU S3 did not return through firmware wake vector"
    );
    crate::println!("pm-s3: BSP resumed through firmware wake vector");
    let mut actual_control = 0u16;
    let mut actual_mxcsr = 0u32;
    let mut actual_pattern = [0u8; 32];
    unsafe {
        asm!("fnstcw [{cw}]","stmxcsr [{mx}]",cw=in(reg)&mut actual_control,mx=in(reg)&mut actual_mxcsr,options(nostack));
        if mask & 4 != 0 {
            asm!("vmovdqu [{}], ymm0",in(reg)actual_pattern.as_mut_ptr(),options(nostack));
        } else {
            asm!("movdqu [{}], xmm0",in(reg)actual_pattern.as_mut_ptr(),options(nostack));
        }
    }
    assert_eq!(
        (actual_control, actual_mxcsr),
        (control, mxcsr),
        "S3 live FP controls lost"
    );
    assert_eq!(
        &actual_pattern[..if mask & 4 != 0 { 32 } else { 16 }],
        &pattern[..if mask & 4 != 0 { 32 } else { 16 }],
        "S3 live vector state lost"
    );
    assert_eq!(cpu::rdmsr(0xc0000100), 0x12345678000, "S3 FS base lost");
    assert_eq!(
        cpu::rdmsr(0xc0000102),
        0x23456789000,
        "S3 user GS base lost"
    );
    crate::println!("pm-s3: live TLS, x87, MXCSR and vector state preserved");
    unsafe {
        check(uacpi_prepare_for_wake_from_sleep_state(3));
        check(uacpi_wake_from_sleep_state(3));
    }
    unsafe {
        pm::resume_aps(time::now_ns() + 5_000_000_000).expect("QEMU S3 retained AP resume");
    }
    pm::release_aps();
    unsafe {
        asm!("xrstor64 [{}]",in(reg)original_xsave,in("eax")mask as u32,in("edx")(mask>>32) as u32);
        cpu::wrmsr(0xc0000100, original_fs);
        cpu::wrmsr(0xc0000102, original_kernel_gs);
    }
    mem::free_virt(original_xsave, 1);
    runtime.drain_work();
    smp::ipi_check();
    crate::println!(
        "pm-s3: firmware S3/wake passed with {} retained CPU contexts",
        smp::online()
    );
}
