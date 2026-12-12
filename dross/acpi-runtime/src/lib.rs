//! Complete AML interpreter with explicit kernel/service host policy. A host
//! must serialize Runtime calls and drain work on CPU 0 outside IRQ context.
#![no_std]
extern crate alloc;

use core::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
};

mod callbacks;
pub mod control;
pub mod links;
pub mod resources;
mod value;
mod work;
pub use value::{Arg, Value};
#[cfg(test)]
static TEST_QUEUE_LOCK: spin::Mutex<()> = spin::Mutex::new(());

pub type Status = i32;
pub const OK: Status = 0;
pub const MAPPING_FAILED: Status = 1;
pub const OUT_OF_MEMORY: Status = 2;
pub const NOT_FOUND: Status = 6;
pub const INVALID_ARGUMENT: Status = 7;
pub const UNIMPLEMENTED: Status = 8;
pub const ALREADY_EXISTS: Status = 9;
pub const TYPE_MISMATCH: Status = 11;
pub const TIMEOUT: Status = 18;
pub const DENIED: Status = 20;
pub type Result<T> = core::result::Result<T, Status>;
pub type InterruptHandler = unsafe extern "C" fn(*mut c_void) -> u32;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PciAddress {
    pub segment: u16,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
}

/// # Safety
/// Successful mappings must cover the entire requested range with correct
/// device memory attributes and remain valid until unmap. IRQ callbacks must
/// not outlive uninstall_irq. Every method must be usable during the specified
/// uACPI callback context; irq_save/restore and IO may run with IRQs disabled.
pub unsafe trait Host: Sync {
    fn rsdp(&self) -> u64;
    fn map(&self, address: u64, length: usize) -> *mut c_void;
    unsafe fn unmap(&self, address: *mut c_void, length: usize);
    fn log(&self, level: u32, message: &str);
    fn io_read(&self, port: u16, width: u8) -> Result<u32>;
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()>;
    fn pci_read(&self, address: PciAddress, offset: usize, width: u8) -> Result<u32>;
    fn pci_write(&self, address: PciAddress, offset: usize, width: u8, value: u32) -> Result<()>;
    fn ec_read(&self, address: u8) -> Result<u8>;
    fn ec_write(&self, address: u8, value: u8) -> Result<()>;
    /// Return None when SCI_EVT is clear or the EC returns query code zero.
    fn ec_query(&self) -> Result<Option<u8>>;
    fn now_ns(&self) -> u64;
    fn stall_us(&self, us: u8);
    fn sleep_ms(&self, ms: u64);
    fn relax(&self);
    fn thread_id(&self) -> usize;
    fn irq_save(&self) -> usize;
    fn irq_restore(&self, state: usize);
    fn install_irq(
        &self,
        irq: u32,
        handler: InterruptHandler,
        context: *mut c_void,
    ) -> Result<*mut c_void>;
    unsafe fn uninstall_irq(&self, handler: InterruptHandler, handle: *mut c_void) -> Result<()>;
    fn wait_for_irqs(&self) -> Result<()>;
    /// Bound a startup/operation even when AML waits forever on a semaphore.
    fn cancellation_error(&self) -> Option<Status> {
        None
    }
    fn power_button(&self) {}
    /// A Notify on a device the host watches (Runtime::watch), with its token.
    /// Runs from drain_work, like every other Notify.
    fn notify(&self, _token: u32, _value: u64) {}
    fn flush_cpu_cache(&self);
}

static HOST: spin::Once<&'static dyn Host> = spin::Once::new();
static CLAIMED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
fn host() -> &'static dyn Host {
    *HOST
        .get()
        .expect("uACPI host is installed before interpreter entry")
}

unsafe extern "C" {
    fn uacpi_initialize(flags: u64) -> Status;
    fn uacpi_namespace_load() -> Status;
    fn uacpi_namespace_initialize() -> Status;
    fn dross_acpi_read_integer(path: *const c_char, out: *mut u64) -> Status;
    fn uacpi_context_set_loop_timeout(seconds: u32);
    fn uacpi_context_set_max_call_stack_depth(depth: u32);
    fn uacpi_state_reset();
    fn dross_acpi_install_ec(path: *const c_char, gpe: u16) -> Status;
    fn dross_acpi_sleep_types(state: u8, a: *mut u8, b: *mut u8) -> Status;
    fn dross_acpi_install_power_button() -> Status;
    fn dross_acpi_remove_handlers();
    fn uacpi_set_interrupt_model(model: u32) -> Status;
    fn dross_acpi_s3_prepare(vector: u32) -> Status;
    fn dross_acpi_s3_arm(values: *mut SleepValues) -> Status;
    fn dross_acpi_s3_rtc_enable() -> Status;
    fn dross_acpi_s3_restore_enable() -> Status;
    fn dross_acpi_s3_finish() -> Status;
    fn dross_acpi_rtc_alarm_fields() -> u16;
    fn uacpi_enter_acpi_mode() -> Status;
    fn dross_acpi_watch(path: *const c_char, token: u32) -> Status;
    fn dross_acpi_find_devices(hid: *const c_char, user: *mut c_void) -> Status;
    fn dross_acpi_absolute_path(path: *const c_char, user: *mut c_void) -> Status;
    fn dross_acpi_pci_routing(bridge: *const c_char, user: *mut c_void) -> Status;
    fn dross_acpi_sci_interrupt(out: *mut u16) -> Status;
    fn dross_acpi_quiesce() -> Status;
    fn dross_acpi_sci_enabled() -> bool;
    fn uacpi_acquire_global_lock(timeout: u16, seq: *mut u32) -> Status;
    fn uacpi_release_global_lock(seq: u32) -> Status;
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepValues {
    pub a: u64,
    pub b: u64,
}
fn check(status: Status) -> Result<()> {
    if status == OK { Ok(()) } else { Err(status) }
}
fn operation_status(status: Status) -> Result<()> {
    check(status)?;
    host().cancellation_error().map_or(Ok(()), Err)
}

/// A single global interpreter. The token cannot be moved between threads and
/// has no public sleep-enter operation: that belongs to the CPU/device owner.
pub struct Runtime {
    loaded: bool,
    initialized: bool,
    _single_owner: PhantomData<*mut ()>,
}
impl Runtime {
    /// Initialize tables/register access. With enter_acpi_mode=false this does
    /// not request the firmware's legacy-to-ACPI SMI mode transition.
    pub fn new(host: &'static dyn Host, enter_acpi_mode: bool) -> Result<Self> {
        if CLAIMED.swap(true, core::sync::atomic::Ordering::AcqRel) {
            return Err(ALREADY_EXISTS);
        }
        HOST.call_once(|| host);
        unsafe {
            uacpi_context_set_loop_timeout(1);
            uacpi_context_set_max_call_stack_depth(64);
            check(uacpi_initialize(
                (if enter_acpi_mode { 0 } else { 1 << 3 }) | 1 | (1 << 5),
            ))?;
        }
        Ok(Self {
            loaded: false,
            initialized: false,
            _single_owner: PhantomData,
        })
    }
    /// Loads DSDT and every SSDT, and establishes the host's SCI handler. The
    /// host may retain it masked and poll it while firmware support is staged.
    pub fn load_namespace(&mut self) -> Result<()> {
        unsafe {
            check(uacpi_namespace_load())?;
        }
        self.loaded = true;
        Ok(())
    }
    /// Runs _STA/_INI/_REG. Install the EC OpRegion owner before this call.
    pub fn initialize_namespace(&mut self) -> Result<()> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        unsafe {
            check(uacpi_namespace_initialize())?;
        }
        self.initialized = true;
        Ok(())
    }
    pub fn integer(&mut self, path: &CStr) -> Result<u64> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let mut value = 0;
        unsafe {
            check(dross_acpi_read_integer(path.as_ptr(), &mut value))?;
        }
        Ok(value)
    }
    /// Transfer EC ownership before _REG/_INI. The prior EC owner must stop
    /// issuing transactions; the Host serializes all later read/write/query IO.
    pub fn install_ec(&mut self, path: &CStr, gpe: u16) -> Result<()> {
        if !self.loaded || self.initialized {
            return Err(INVALID_ARGUMENT);
        }
        unsafe { check(dross_acpi_install_ec(path.as_ptr(), gpe)) }
    }
    pub fn set_ioapic_interrupt_model(&mut self) -> Result<()> {
        if !self.loaded || self.initialized {
            return Err(INVALID_ARGUMENT);
        }
        unsafe { check(uacpi_set_interrupt_model(1)) }
    }
    pub fn install_power_button(&mut self) -> Result<()> {
        if !self.initialized {
            return Err(INVALID_ARGUMENT);
        }
        unsafe { check(dross_acpi_install_power_button()) }
    }
    /// Evaluate the actual AML sleep package, including SSDT namespace rules.
    pub fn sleep_types(&mut self, state: u8) -> Result<(u8, u8)> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let (mut a, mut b) = (0, 0);
        unsafe {
            check(dross_acpi_sleep_types(state, &mut a, &mut b))?;
        }
        Ok((a, b))
    }
    /// Execute queued GPE/Notify callbacks outside interrupt context on CPU 0.
    pub fn drain_work(&mut self) -> usize {
        work::drain()
    }
    /// Pause the host's SCI source before draining. Check the host deadline
    /// between batches as well as in interpreter and synchronization callbacks.
    pub fn drain_work_bounded(&mut self) -> Result<()> {
        loop {
            if let Some(error) = host().cancellation_error() {
                return Err(error);
            }
            let count = work::drain_checked(|| host().cancellation_error().map_or(Ok(()), Err))?;
            if let Some(error) = host().cancellation_error() {
                return Err(error);
            }
            if count == 0 {
                return Ok(());
            }
        }
    }
    /// Snapshot fixed registers/FACS and run strict optional _PTS(3)/_SST(3).
    /// A failed preparation may require finish_s3 before normal SCI resumes.
    pub fn prepare_s3(&mut self, vector: u32) -> Result<()> {
        if !self.initialized {
            return Err(INVALID_ARGUMENT);
        }
        unsafe { operation_status(dross_acpi_s3_prepare(vector)) }
    }
    /// Set wake GPEs and SLP_TYP, always with SLP_EN clear. Returned values
    /// include SLP_EN for a separate privileged coordinator; none are written.
    pub fn arm_s3(&mut self) -> Result<SleepValues> {
        let mut values = SleepValues::default();
        unsafe {
            operation_status(dross_acpi_s3_arm(&mut values))?;
        }
        Ok(values)
    }
    /// Only fixed-register enable/readback: no AML or allocation after RTC arm.
    pub fn enable_rtc_wake(&mut self) -> Result<()> {
        unsafe { operation_status(dross_acpi_s3_rtc_enable()) }
    }
    pub fn restore_sleep_enables(&mut self) -> Result<()> {
        unsafe { operation_status(dross_acpi_s3_restore_enable()) }
    }
    /// Restore S0, strict _WAK, runtime GPEs, saved enables and FACS. On failure
    /// the snapshot remains owned so an explicit Abort can retry restoration.
    pub fn finish_s3(&mut self) -> Result<()> {
        unsafe { operation_status(dross_acpi_s3_finish()) }
    }
    pub fn rtc_alarm_fields(&self) -> (u8, u8) {
        let fields = unsafe { dross_acpi_rtc_alarm_fields() };
        (fields as u8, (fields >> 8) as u8)
    }
    pub fn namespace_initialized(&self) -> bool {
        self.initialized
    }
    /// Whether the machine is in ACPI mode (PM1 control's SCI_EN), read and
    /// nothing changed.
    pub fn acpi_mode_on(&self) -> Result<bool> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        Ok(unsafe { dross_acpi_sci_enabled() })
    }
    /// Ask the firmware for ACPI mode (the FADT's SMI command) unless SCI_EN is
    /// already set. Returns whether this call changed the mode. Call it after
    /// load_namespace, so the SCI's handler exists before the firmware can
    /// raise it; a later Drop leaves the machine in ACPI mode.
    pub fn enter_acpi_mode(&mut self) -> Result<bool> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let before = unsafe { dross_acpi_sci_enabled() };
        unsafe { check(uacpi_enter_acpi_mode())? };
        Ok(!before)
    }
    /// Evaluate a method or object with plain arguments, copying the result
    /// out of the interpreter.
    pub fn evaluate(&mut self, path: &CStr, args: &[Arg<'_>]) -> Result<Value> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        value::evaluate(path, args)
    }
    /// Absolute paths of present devices whose _HID or _CID is `id`.
    pub fn find_devices(&mut self, id: &CStr) -> Result<alloc::vec::Vec<alloc::ffi::CString>> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let mut found = alloc::vec::Vec::new();
        unsafe {
            check(dross_acpi_find_devices(
                id.as_ptr(),
                (&mut found as *mut alloc::vec::Vec<alloc::ffi::CString>).cast(),
            ))?;
        }
        Ok(found)
    }
    /// The absolute path of the object `path` names (each name padded to four
    /// characters, as `find_devices` gives them).
    pub fn absolute_path(&mut self, path: &CStr) -> Result<alloc::ffi::CString> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let mut found = alloc::vec::Vec::new();
        unsafe {
            check(dross_acpi_absolute_path(
                path.as_ptr(),
                (&mut found as *mut alloc::vec::Vec<alloc::ffi::CString>).cast(),
            ))?;
        }
        found.pop().ok_or(NOT_FOUND)
    }
    /// A PCI root bridge's `_PRT`, with each link resolved from the bridge's
    /// scope to its absolute path (`links`).
    pub fn pci_routing(&mut self, bridge: &CStr) -> Result<alloc::vec::Vec<links::Route>> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        let mut routes = alloc::vec::Vec::new();
        unsafe {
            check(dross_acpi_pci_routing(
                bridge.as_ptr(),
                (&mut routes as *mut alloc::vec::Vec<links::Route>).cast(),
            ))?;
        }
        Ok(routes)
    }
    /// The FADT's SCI_INT: with the two 8259s, the line the SCI is on.
    pub fn sci_interrupt(&mut self) -> Result<u16> {
        let mut line = 0;
        unsafe { check(dross_acpi_sci_interrupt(&mut line))? };
        Ok(line)
    }
    /// Deliver every Notify on this device to Host::notify with `token`.
    pub fn watch(&mut self, path: &CStr, token: u32) -> Result<()> {
        if !self.loaded {
            return Err(INVALID_ARGUMENT);
        }
        unsafe { check(dross_acpi_watch(path.as_ptr(), token)) }
    }
    /// Run `f` holding the firmware's global lock (the FACS's, which SMM code
    /// takes too), as AML does for a field declared with Lock: for the host's
    /// own access to the EC registers such a field covers. Waits at most
    /// `timeout_ms`.
    pub fn with_global_lock<T>(&mut self, timeout_ms: u16, f: impl FnOnce() -> T) -> Result<T> {
        if !self.initialized {
            return Err(INVALID_ARGUMENT);
        }
        let mut seq = 0;
        unsafe { check(uacpi_acquire_global_lock(timeout_ms, &mut seq))? };
        let out = f();
        unsafe { check(uacpi_release_global_lock(seq))? };
        Ok(out)
    }
    /// Before a stop: disable every GPE and fixed event and clear what is
    /// latched, so nothing asserts the SCI once this owner's handlers go.
    pub fn quiesce(&mut self) -> Result<()> {
        if !self.loaded {
            return Ok(());
        }
        unsafe { check(dross_acpi_quiesce()) }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_acpi_found_device(user: *mut c_void, path: *const c_char) {
    let found = unsafe { &mut *user.cast::<alloc::vec::Vec<alloc::ffi::CString>>() };
    found.push(unsafe { CStr::from_ptr(path) }.into());
}
#[unsafe(no_mangle)]
unsafe extern "C" fn dross_acpi_route(user: *mut c_void, address: u32, pin: u8, source: *const c_char, index: u32) {
    let routes = unsafe { &mut *user.cast::<alloc::vec::Vec<links::Route>>() };
    let link = (!source.is_null()).then(|| unsafe { CStr::from_ptr(source) }.into());
    routes.push(links::Route { device: (address >> 16) as u8, function: address as u16, pin, link, index });
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            dross_acpi_remove_handlers();
            uacpi_state_reset();
        }
    }
}

#[cfg(test)]
mod interpreter_test;
