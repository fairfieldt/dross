use super::*;
use alloc::{
    alloc::{Layout, alloc, dealloc},
    boxed::Box,
};
use core::{
    ffi::{CStr, c_char, c_void},
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};

#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_get_rsdp(out: *mut u64) -> Status {
    unsafe {
        out.write(host().rsdp());
    }
    OK
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_map(address: u64, length: usize) -> *mut c_void {
    let at = host().map(address, length);
    if at.is_null() {
        usize::MAX as *mut c_void
    } else {
        at
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_unmap(address: *mut c_void, length: usize) {
    unsafe {
        host().unmap(address, length);
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_log(level: u32, message: *const c_char) {
    if !message.is_null() {
        host().log(
            level,
            unsafe { CStr::from_ptr(message) }
                .to_str()
                .unwrap_or("invalid ACPI log text"),
        );
    }
}

#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_alloc(size: usize) -> *mut c_void {
    let Some(total) = size.max(1).checked_add(16) else {
        return ptr::null_mut();
    };
    let Ok(layout) = Layout::from_size_align(total, 16) else {
        return ptr::null_mut();
    };
    let p = unsafe { alloc(layout) };
    if p.is_null() {
        return ptr::null_mut();
    }
    unsafe {
        p.cast::<usize>().write(total);
        p.add(16).cast()
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_free(value: *mut c_void) {
    if value.is_null() {
        return;
    }
    unsafe {
        let p = value.cast::<u8>().sub(16);
        let size = p.cast::<usize>().read();
        dealloc(p, Layout::from_size_align_unchecked(size, 16));
    }
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_get_nanoseconds_since_boot() -> u64 {
    host().now_ns()
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_operation_status() -> Status {
    host().cancellation_error().unwrap_or(OK)
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_stall(us: u8) {
    host().stall_us(us);
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_sleep(ms: u64) {
    host().sleep_ms(ms);
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_get_thread_id() -> *mut c_void {
    host().thread_id() as *mut c_void
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_disable_interrupts() -> usize {
    host().irq_save()
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_restore_interrupts(flags: usize) {
    host().irq_restore(flags);
}

#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_create_semaphore(units: u32) -> *mut AtomicU32 {
    Box::into_raw(Box::new(AtomicU32::new(units)))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_free_semaphore(semaphore: *mut AtomicU32) {
    unsafe {
        drop(Box::from_raw(semaphore));
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_wait_for_semaphore(
    semaphore: *mut AtomicU32,
    timeout: u16,
) -> Status {
    let semaphore = unsafe { &*semaphore };
    let start = host().now_ns();
    loop {
        if semaphore
            .try_update(Ordering::Acquire, Ordering::Relaxed, |v| v.checked_sub(1))
            .is_ok()
        {
            return OK;
        }
        if let Some(error) = host().cancellation_error() {
            return error;
        }
        if timeout == 0
            || (timeout != u16::MAX
                && host().now_ns().wrapping_sub(start) >= timeout as u64 * 1_000_000)
        {
            return TIMEOUT;
        }
        host().relax();
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_signal_semaphore(semaphore: *mut AtomicU32) {
    unsafe {
        (*semaphore)
            .try_update(Ordering::Release, Ordering::Relaxed, |v| v.checked_add(1))
            .expect("ACPI semaphore overflow");
    }
}
#[unsafe(no_mangle)]
extern "C" fn uacpi_kernel_create_spinlock() -> *mut AtomicBool {
    Box::into_raw(Box::new(AtomicBool::new(false)))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_free_spinlock(lock: *mut AtomicBool) {
    unsafe {
        drop(Box::from_raw(lock));
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_lock_spinlock(lock: *mut AtomicBool) -> usize {
    let flags = host().irq_save();
    while unsafe {
        (*lock).compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
    }
    .is_err()
    {
        core::hint::spin_loop();
    }
    flags
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_unlock_spinlock(lock: *mut AtomicBool, flags: usize) {
    unsafe {
        (*lock).store(false, Ordering::Release);
    }
    host().irq_restore(flags);
}

struct IoRange {
    base: u16,
    len: usize,
}
impl IoRange {
    fn port(&self, offset: usize, width: usize) -> Result<u16> {
        if width == 0 || offset.checked_add(width).is_none_or(|end| end > self.len) {
            return Err(INVALID_ARGUMENT);
        }
        Ok(self.base + offset as u16)
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_io_map(base: u64, len: usize, out: *mut *mut c_void) -> Status {
    if len == 0 || base >= 65536 || (len as u64) > 65536 - base {
        return INVALID_ARGUMENT;
    }
    unsafe {
        out.write(
            Box::into_raw(Box::new(IoRange {
                base: base as u16,
                len,
            }))
            .cast(),
        );
    }
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_io_unmap(range: *mut IoRange) {
    unsafe {
        drop(Box::from_raw(range));
    }
}
macro_rules! io_api {
    ($read:ident,$write:ident,$ty:ty) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $read(range: *mut IoRange, offset: usize, out: *mut $ty) -> Status {
            let range = unsafe { &*range };
            match range
                .port(offset, size_of::<$ty>())
                .and_then(|port| host().io_read(port, size_of::<$ty>() as u8))
            {
                Ok(value) => {
                    unsafe {
                        out.write(value as $ty);
                    }
                    OK
                }
                Err(e) => e,
            }
        }
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $write(range: *mut IoRange, offset: usize, value: $ty) -> Status {
            let range = unsafe { &*range };
            match range
                .port(offset, size_of::<$ty>())
                .and_then(|port| host().io_write(port, size_of::<$ty>() as u8, value as u32))
            {
                Ok(()) => OK,
                Err(e) => e,
            }
        }
    };
}
io_api!(uacpi_kernel_io_read8, uacpi_kernel_io_write8, u8);
io_api!(uacpi_kernel_io_read16, uacpi_kernel_io_write16, u16);
io_api!(uacpi_kernel_io_read32, uacpi_kernel_io_write32, u32);

#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_pci_device_open(
    address: PciAddress,
    out: *mut *mut c_void,
) -> Status {
    if address.device >= 32 || address.function >= 8 {
        return INVALID_ARGUMENT;
    }
    match host().pci_read(address, 0, 2) {
        Ok(vendor) if vendor as u16 == 0xffff => return NOT_FOUND,
        Ok(_) => {}
        Err(error) => return error,
    }
    unsafe {
        out.write(Box::into_raw(Box::new(address)).cast());
    }
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_pci_device_close(address: *mut PciAddress) {
    unsafe {
        drop(Box::from_raw(address));
    }
}
macro_rules! pci_api {
    ($read:ident,$write:ident,$ty:ty) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $read(
            device: *const PciAddress,
            offset: usize,
            out: *mut $ty,
        ) -> Status {
            if offset
                .checked_add(size_of::<$ty>())
                .is_none_or(|end| end > 4096)
            {
                return INVALID_ARGUMENT;
            }
            match host().pci_read(unsafe { *device }, offset, size_of::<$ty>() as u8) {
                Ok(value) => {
                    unsafe {
                        out.write(value as $ty);
                    }
                    OK
                }
                Err(e) => e,
            }
        }
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $write(
            device: *const PciAddress,
            offset: usize,
            value: $ty,
        ) -> Status {
            if offset
                .checked_add(size_of::<$ty>())
                .is_none_or(|end| end > 4096)
            {
                return INVALID_ARGUMENT;
            }
            match host().pci_write(
                unsafe { *device },
                offset,
                size_of::<$ty>() as u8,
                value as u32,
            ) {
                Ok(()) => OK,
                Err(e) => e,
            }
        }
    };
}
pci_api!(uacpi_kernel_pci_read8, uacpi_kernel_pci_write8, u8);
pci_api!(uacpi_kernel_pci_read16, uacpi_kernel_pci_write16, u16);
pci_api!(uacpi_kernel_pci_read32, uacpi_kernel_pci_write32, u32);

#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_install_interrupt_handler(
    irq: u32,
    handler: InterruptHandler,
    context: *mut c_void,
    out: *mut *mut c_void,
) -> Status {
    match host().install_irq(irq, handler, context) {
        Ok(handle) => {
            unsafe {
                out.write(handle);
            }
            OK
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_uninstall_interrupt_handler(
    handler: InterruptHandler,
    handle: *mut c_void,
) -> Status {
    match unsafe { host().uninstall_irq(handler, handle) } {
        Ok(()) => OK,
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn uacpi_kernel_handle_firmware_request(_request: *mut c_void) -> Status {
    host().log(1, "ACPI firmware requested Breakpoint or Fatal");
    DENIED
}

#[unsafe(no_mangle)]
unsafe extern "C" fn dross_acpi_ec_access(
    address: u64,
    width: u8,
    write: bool,
    value: *mut u64,
) -> Status {
    if width == 0
        || width > 8
        || address
            .checked_add(width as u64)
            .is_none_or(|end| end > 256)
    {
        return INVALID_ARGUMENT;
    }
    let mut result = 0u64;
    let input = unsafe { value.read() };
    for byte in 0..width {
        if write {
            if let Err(error) =
                host().ec_write((address + byte as u64) as u8, (input >> (byte * 8)) as u8)
            {
                return error;
            }
        } else {
            match host().ec_read((address + byte as u64) as u8) {
                Ok(v) => result |= (v as u64) << (byte * 8),
                Err(error) => return error,
            }
        }
    }
    if !write {
        unsafe {
            value.write(result);
        }
    }
    OK
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_acpi_ec_query(out: *mut u8) -> Status {
    match host().ec_query() {
        Ok(query) => {
            unsafe {
                out.write(query.unwrap_or(0));
            }
            OK
        }
        Err(error) => error,
    }
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_power_button() {
    host().power_button();
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_device_notify(token: u32, value: u64) {
    host().notify(token, value);
}
#[unsafe(no_mangle)]
extern "C" fn dross_acpi_flush_cpu_cache() {
    host().flush_cpu_cache();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn io_range_and_allocation_boundaries() {
        let range = IoRange {
            base: 0xfffc,
            len: 4,
        };
        assert_eq!(range.port(0, 4), Ok(0xfffc));
        assert_eq!(range.port(1, 4), Err(INVALID_ARGUMENT));
        assert_eq!(range.port(usize::MAX, 4), Err(INVALID_ARGUMENT));
        let p = uacpi_kernel_alloc(31);
        assert!(!p.is_null());
        assert_eq!(p as usize % 16, 0);
        unsafe {
            ptr::write_bytes(p, 0xa5, 31);
            uacpi_kernel_free(p);
        }
        assert!(uacpi_kernel_alloc(usize::MAX).is_null());
    }
}
