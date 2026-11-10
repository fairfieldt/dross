//! AMD GPU devices: Linux's SI code (C, driver/linux) on gpud's C core (driver/shim), given the platform
//! through gpud_core.h's callbacks. The C side keeps raw pointers to everything in [`Device`], so it owns them for
//! the device's lifetime.

use anyhow::{Result, bail};
use gpud_platform::{DmaAccess, DmaBuffer, DmaSpace, Error, Mmio, PciDevice, Region};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_void};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[repr(C)]
pub struct AmdgpuDevice {
    _opaque: [u8; 0],
}

#[repr(C)]
struct GpudPlatform {
    ctx: *mut c_void,
    log: extern "C" fn(*mut c_void, c_int, *const c_char),
    dma_alloc: extern "C" fn(*mut c_void, usize, *mut *mut c_void, *mut u64) -> c_int,
    dma_free: extern "C" fn(*mut c_void, *mut c_void, u64, usize),
    config_read: extern "C" fn(*mut c_void, c_int, c_int, *mut u32) -> c_int,
    config_write: extern "C" fn(*mut c_void, c_int, c_int, u32) -> c_int,
    clock_ns: Option<extern "C" fn() -> u64>,
    firmware_read: Option<extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void, *mut usize) -> c_int>,
}

#[repr(C)]
struct GpudDeviceInfo {
    mmio: *mut c_void,
    mmio_size: usize,
    vram: *mut c_void,
    vram_size: usize,
    vram_bar_addr: u64,
    vendor: u16,
    device: u16,
    subsystem_vendor: u16,
    subsystem_device: u16,
    revision: u8,
    bus: u8,
    devfn: u8,
    firmware_dir: *const c_char,
    bios: *const u8,
    bios_size: usize,
    doorbell: *mut c_void,
    doorbell_size: usize,
    doorbell_bar_addr: u64,
}

unsafe extern "C" {
    fn gpud_dc_set_mode(enabled: bool);
    fn gpud_dc_programmed() -> bool;
    fn gpud_vangogh_memory_test(platform: *const GpudPlatform, info: *const GpudDeviceInfo,
        ips: *const GpudIp, count: usize, geometry: *const u32, irq: *const GpudTestIrq, graphics: c_int) -> c_int;
    fn gpud_vangogh_open(platform: *const GpudPlatform, info: *const GpudDeviceInfo,
        ips: *const GpudIp, count: usize, geometry: *const u32, irq: *const GpudTestIrq) -> *mut AmdgpuDevice;
    fn gpud_vangogh_close(adev: *mut AmdgpuDevice);
    fn gpud_vangogh_suspend(adev: *mut AmdgpuDevice) -> c_int;
    fn gpud_vangogh_resume(adev: *mut AmdgpuDevice) -> c_int;
    fn gpud_vangogh_gfx_status(adev: *mut AmdgpuDevice);
    fn gpud_ring_stall_report(adev: *mut AmdgpuDevice, ring_key: i32, stalled_ms: u64);
    fn gpud_vangogh_bios_scratch(adev: *mut AmdgpuDevice, base: *mut u32, values: *mut u32) -> c_int;
    fn gpud_device_create(platform: *const GpudPlatform, info: *const GpudDeviceInfo) -> *mut AmdgpuDevice;
    fn gpud_device_init(adev: *mut AmdgpuDevice) -> c_int;
    fn gpud_device_ib_tests(adev: *mut AmdgpuDevice, timeout_ms: c_long) -> c_int;
    fn gpud_irq_process(adev: *mut AmdgpuDevice) -> c_int;
    fn gpud_device_fini(adev: *mut AmdgpuDevice);
    fn gpud_debug_dump(adev: *mut AmdgpuDevice);
    fn gpud_ring_count(adev: *mut AmdgpuDevice) -> c_int;
    fn gpud_ring_name(adev: *mut AmdgpuDevice, ring: c_int) -> *const c_char;
    fn gpud_ring_ready(adev: *mut AmdgpuDevice, ring: c_int) -> c_int;
}

#[repr(C)]
struct GpudIp { hw_id: u32, instance: u32, version: u32, count: u32, bases: [u32; 16] }

#[repr(C)]
struct GpudTestIrq { ctx: *mut c_void, wait: extern "C" fn(*mut c_void, u32) -> c_int }

struct TestIrqContext {
    event: gpud_platform::IrqEvent,
    count: Arc<AtomicU64>,
}

extern "C" fn cb_test_irq_wait(ctx: *mut c_void, timeout: u32) -> c_int {
    // SAFETY: both native tests and Device retain this boxed context until C joins its worker.
    let ctx = unsafe { &*(ctx as *const TestIrqContext) };
    match ctx.event.wait(Some(Duration::from_millis(timeout as u64))) {
        Ok(n) => {
            ctx.count.fetch_add(n, Ordering::Relaxed);
            n.min(c_int::MAX as u64) as c_int
        }
        Err(Error::Timeout) => 0,
        Err(_) => -libc::EIO,
    }
}

struct PreparedVangogh {
    mmio: Mmio,
    vram: Mmio,
    doorbell: Option<Mmio>,
    ctx: Box<Ctx>,
    platform: Box<GpudPlatform>,
    info: Box<GpudDeviceInfo>,
    firmware: Option<CString>,
    vbios: Vec<u8>,
    ips: Vec<GpudIp>,
    geometry: [u32; 22],
    display_ip: gpud_platform::discovery::Ip,
    event: Option<Box<TestIrqContext>>,
    irq: Option<Box<GpudTestIrq>>,
}

impl PreparedVangogh {
    fn new(pci: Arc<dyn PciDevice>, dma: Arc<dyn DmaSpace>, bytes: &[u8], firmware: Option<&str>, gfx: bool) -> Result<Self> {
        anyhow::ensure!(pci.config_u16(0)? == 0x1002 && pci.config_u16(2)? == 0x163f, "Van Gogh requires 1002:163f");
        let discovery = gpud_platform::discovery::Discovery::parse(bytes)?;
        let graphics = gpud_platform::discovery::Discovery::graphics(bytes)?
            .ok_or_else(|| anyhow::anyhow!("missing GC geometry"))?;
        let mut ips = Vec::new();
        for ip in &discovery.ips {
            anyhow::ensure!(ip.die == 0 && ip.bases.len() <= 16, "unsupported discovery record");
            let mut bases = [0; 16];
            for (i, base) in bases[..ip.bases.len()].iter_mut().enumerate() {
                *base = u32::try_from(ip.segment_base(i)?)?;
            }
            ips.push(GpudIp { hw_id: ip.hw_id as u32, instance: ip.instance as u32,
                version: (ip.version[0] as u32) << 24 | (ip.version[1] as u32) << 16 | (ip.version[2] as u32) << 8,
                count: ip.bases.len() as u32, bases });
        }
        let mmio = pci.map(Region::Bar(5))?;
        let vram = pci.map(Region::Bar(0))?;
        let doorbell = if gfx { Some(pci.map(Region::Bar(2))?) } else { None };
        let display_ip = discovery.ips.iter().find(|ip| ip.hw_id == 271 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("missing DCN metadata"))?;
        let (guard, surface) = crate::dcn::Scanout::acquire(&mmio, display_ip, false)?;
        let gc = discovery.ips.iter().find(|ip| ip.hw_id == 11 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("missing GC metadata"))?;
        let mm = discovery.ips.iter().find(|ip| ip.hw_id == 34 && ip.instance == 0)
            .ok_or_else(|| anyhow::anyhow!("missing MMHUB metadata"))?;
        let hub = crate::soc15::hub_probe(&mmio, gc, mm)?;
        anyhow::ensure!(surface.address.checked_sub(hub.framebuffer)
            .and_then(|offset| offset.checked_add(surface.pitch_field as u64 * surface.height as u64 * 4))
            .is_some_and(|end| end <= 16 << 20), "firmware scanout overlaps kernel buffers");
        drop(guard);
        let vbios = vbios(&*pci).ok_or_else(|| anyhow::anyhow!("missing exact VFCT VBIOS"))?;
        let addr = pci.address();
        let ctx = Box::new(Ctx { pci: pci.clone(), dma, buffers: Mutex::new(HashMap::new()) });
        let platform = Box::new(GpudPlatform { ctx: &*ctx as *const Ctx as *mut c_void,
            log: cb_log, dma_alloc: cb_dma_alloc, dma_free: cb_dma_free,
            config_read: cb_config_read, config_write: cb_config_write, firmware_read: firmware_reader(), clock_ns: clock_ns() });
        let firmware = firmware.map(CString::new).transpose()?;
        let info = Box::new(GpudDeviceInfo {
            mmio: mmio.as_ptr().cast(), mmio_size: mmio.len(), vram: vram.as_ptr().cast(), vram_size: vram.len(),
            vram_bar_addr: (pci.config_u32(0x10)? as u64 & !0xf) | ((pci.config_u32(0x14)? as u64) << 32),
            vendor: pci.config_u16(0)?, device: pci.config_u16(2)?, subsystem_vendor: pci.config_u16(0x2c)?,
            subsystem_device: pci.config_u16(0x2e)?, revision: pci.config_u8(8)?, bus: addr.bus,
            devfn: addr.device << 3 | addr.function, firmware_dir: firmware.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            bios: vbios.as_ptr(), bios_size: vbios.len(),
            doorbell: doorbell.as_ref().map_or(std::ptr::null_mut(), |m| m.as_ptr().cast()),
            doorbell_size: doorbell.as_ref().map_or(0, |m| m.len()),
            doorbell_bar_addr: if gfx { (pci.config_u32(0x18)? as u64 & !0xf) | ((pci.config_u32(0x1c)? as u64) << 32) } else { 0 },
        });
        let event = if firmware.is_some() {
            Some(Box::new(TestIrqContext { event: pci.enable_msi()?, count: Arc::new(AtomicU64::new(0)) }))
        } else { None };
        let irq = event.as_ref().map(|event| Box::new(GpudTestIrq {
            ctx: &**event as *const TestIrqContext as *mut c_void, wait: cb_test_irq_wait }));
        Ok(Self { mmio, vram, doorbell, ctx, platform, info, firmware, vbios, ips,
            geometry: graphics.values, display_ip: display_ip.clone(), event, irq })
    }
}

/// Asks the next Van Gogh device to try Display Core. Its failure keeps the firmware display.
pub fn set_display_core(enabled: bool) {
    // SAFETY: called once, before any device exists.
    unsafe { gpud_dc_set_mode(enabled) };
}

pub fn vangogh_memory_test(pci: Arc<dyn PciDevice>, dma: Arc<dyn DmaSpace>, bytes: &[u8], firmware: Option<&str>, gfx: bool) -> Result<()> {
    let p = PreparedVangogh::new(pci.clone(), dma, bytes, firmware, gfx)?;
    // SAFETY: this synchronous test retains mappings, callbacks, metadata,
    // firmware and DMA buffers until C has stopped the engines and IRQ worker.
    let result = unsafe { gpud_vangogh_memory_test(&*p.platform, &*p.info, p.ips.as_ptr(), p.ips.len(), p.geometry.as_ptr(),
        p.irq.as_ref().map_or(std::ptr::null(), |irq| &**irq), gfx as c_int) };
    if p.event.is_some() { pci.disable_irqs()?; }
    anyhow::ensure!(result == 0, "Van Gogh GMC test failed: {result}");
    Ok(())
}

/// What the C side calls back into.
struct Ctx {
    pci: Arc<dyn PciDevice>,
    dma: Arc<dyn DmaSpace>,
    // DMA buffers handed to C, by CPU address.
    buffers: Mutex<HashMap<usize, DmaBuffer>>,
}

/// With GPUD_KMSG set, log lines also go to the kernel log, which netconsole carries off the machine as they are
/// written: the last thing gpud did before a hang that takes the machine down. (Needs root, and
/// `sysctl kernel.printk_devkmsg=on` so the kernel doesn't rate-limit them.)
static KMSG: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

pub fn log(tag: &str, msg: &str) {
    if tag == "debug" && std::env::var_os("GPUD_DEBUG").is_none() {
        return;
    }
    eprintln!("[{tag}] {msg}");
    let kmsg = KMSG.get_or_init(|| {
        std::env::var_os("GPUD_KMSG")?;
        std::fs::OpenOptions::new().write(true).open("/dev/kmsg").ok().map(Mutex::new)
    });
    if let Some(k) = kmsg {
        // One write per record.
        let _ = k.lock().unwrap().write_all(format!("gpud: [{tag}] {msg}").as_bytes());
    }
}

extern "C" fn cb_log(_ctx: *mut c_void, level: c_int, msg: *const c_char) {
    // SAFETY: the C side passes a NUL-terminated string.
    let msg = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    let tag = match level {
        ..=3 => "error",
        4 => "warning",
        5 | 6 => "info",
        _ => "debug",
    };
    log(tag, &msg);
}

extern "C" fn cb_dma_alloc(ctx: *mut c_void, size: usize, cpu: *mut *mut c_void, iova: *mut u64) -> c_int {
    // SAFETY: ctx is the Ctx the Device owns.
    let ctx = unsafe { &*(ctx as *const Ctx) };
    match ctx.dma.alloc(size, DmaAccess::ReadWrite) {
        Ok(buf) => {
            // SAFETY: valid out pointers from the C side.
            unsafe {
                *cpu = buf.as_ptr().cast();
                *iova = buf.iova();
            }
            ctx.buffers.lock().unwrap().insert(buf.as_ptr() as usize, buf);
            0
        }
        Err(e) => {
            eprintln!("[error] DMA allocation of {size} bytes: {e}");
            -12
        }
    }
}

extern "C" fn cb_dma_free(ctx: *mut c_void, cpu: *mut c_void, _iova: u64, _size: usize) {
    // SAFETY: as in cb_dma_alloc.
    let ctx = unsafe { &*(ctx as *const Ctx) };
    ctx.buffers.lock().unwrap().remove(&(cpu as usize));
}

extern "C" fn cb_config_read(ctx: *mut c_void, offset: c_int, size: c_int, value: *mut u32) -> c_int {
    // SAFETY: as in cb_dma_alloc.
    let ctx = unsafe { &*(ctx as *const Ctx) };
    let mut b = [0u8; 4];
    match ctx.pci.read(Region::Config, offset as u64, &mut b[..size as usize]) {
        Ok(()) => {
            // SAFETY: valid out pointer.
            unsafe { *value = u32::from_le_bytes(b) };
            0
        }
        Err(_) => -5,
    }
}

/// On dross clock_gettime() is a call into the Unix personality; the native clock is the same one, without that.
fn firmware_reader() -> Option<extern "C" fn(*mut c_void, *const c_char, *mut *mut c_void, *mut usize) -> c_int> {
    #[cfg(target_os = "dross")]
    { Some(read_delegated_firmware) }
    #[cfg(not(target_os = "dross"))]
    { None }
}
#[cfg(target_os = "dross")]
extern "C" fn read_delegated_firmware(_: *mut c_void, name: *const c_char, data: *mut *mut c_void, length: *mut usize) -> c_int {
    use dross_rt::sys;
    let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else { return -libc::EINVAL; };
    let Some(memory) = gpud_platform::dross::bootstrap_handle(&format!("firmware/{name}")) else { return -libc::ENOENT; };
    let Some(size) = gpud_platform::dross::bootstrap_value_u64(&format!("firmware-size/{name}")) else { return -libc::EINVAL; };
    if size == 0 || size > 16 << 20 || sys::mem_size(memory).map_or(true, |n|size>n) { return -libc::EINVAL; }
    let mapped_size=(size+4095)&!4095;
    let Ok(address) = sys::vm_map(memory, 0, mapped_size, 0, dross_abi::vm::READ) else { return -libc::EIO; };
    let allocation = unsafe { libc::malloc(size as usize) };
    if !allocation.is_null() { unsafe { std::ptr::copy_nonoverlapping(address as *const u8, allocation.cast(), size as usize); } }
    let _ = sys::vm_unmap(address, mapped_size);
    if allocation.is_null() { return -libc::ENOMEM; }
    unsafe { *data=allocation; *length=size as usize; }
    0
}

/// CPU control exercises the actual C firmware loader against delegated Memory.
#[cfg(target_os = "dross")]
pub(crate) fn delegated_firmware_check() -> Result<()> {
    if gpud_platform::dross::bootstrap_handle("firmware/amdgpu/tahiti_mc.bin").is_none() { return Ok(()); }
    #[repr(C)] struct Firmware { size: usize, data: *const u8 }
    unsafe extern "C" {
        static mut lkpi_platform: *const GpudPlatform;
        fn request_firmware(out:*mut *const Firmware,name:*const c_char,device:*mut c_void)->c_int;
        fn release_firmware(firmware:*const Firmware);
    }
    let platform=GpudPlatform {ctx:std::ptr::null_mut(),log:cb_log,dma_alloc:cb_dma_alloc,dma_free:cb_dma_free,config_read:cb_config_read,config_write:cb_config_write,clock_ns:clock_ns(),firmware_read:firmware_reader()};
    let previous=unsafe { let previous=lkpi_platform;lkpi_platform=&platform;previous };
    let result=(|| -> Result<()> {
        let mut firmware=std::ptr::null();
        let code=unsafe {request_firmware(&mut firmware,c"amdgpu/tahiti_mc.bin".as_ptr(),std::ptr::null_mut())};
        anyhow::ensure!(code==0&&!firmware.is_null(),"delegated C firmware load failed: {code}");
        let expected=gpud_platform::dross::bootstrap_value_u64("firmware-size/amdgpu/tahiti_mc.bin").unwrap();
        let actual=unsafe{(*firmware).size};
        unsafe {release_firmware(firmware);}
        anyhow::ensure!(actual as u64==expected,"delegated firmware size mismatch");
        println!("gpud-native: actual C firmware callback and release passed ({actual} bytes)");
        Ok(())
    })();
    unsafe {lkpi_platform=previous;}
    result
}

fn clock_ns() -> Option<extern "C" fn() -> u64> {
    extern "C" fn native() -> u64 {
        dross_rt::sys::clock()
    }
    gpud_platform::on_dross().then_some(native)
}

extern "C" fn cb_config_write(ctx: *mut c_void, offset: c_int, size: c_int, value: u32) -> c_int {
    // SAFETY: as in cb_dma_alloc.
    let ctx = unsafe { &*(ctx as *const Ctx) };
    match ctx.pci.write(Region::Config, offset as u64, &value.to_le_bytes()[..size as usize]) {
        Ok(()) => 0,
        Err(_) => -5,
    }
}

/// Native supervisors delegate the exact VFCT table as read-only Memory named `vfct`.
/// The Linux host keeps its existing sysfs source.
fn vfct_table() -> Option<Vec<u8>> {
    #[cfg(target_os = "linux")]
    { std::fs::read("/sys/firmware/acpi/tables/VFCT").ok() }
    #[cfg(target_os = "dross")]
    {
        use dross_rt::sys;
        let memory = gpud_platform::dross::bootstrap_handle("vfct")?;
        let backing = sys::mem_size(memory).ok()?;
        let length = gpud_platform::dross::bootstrap_value_u64("vfct-size").unwrap_or(backing);
        // The payload is exact, while native anonymous Memory is page-aligned.
        if !(36..=16 * 1024 * 1024).contains(&length) || length > backing || backing > 16 * 1024 * 1024 { return None; }
        let address = sys::vm_map(memory, 0, backing, 0, dross_abi::vm::READ).ok()?;
        let table = unsafe { std::slice::from_raw_parts(address as *const u8, length as usize) }.to_vec();
        let _ = sys::vm_unmap(address, backing);
        Some(table)
    }
}

/// The GPU's VBIOS: its image in the ACPI VFCT table, chosen by exact PCI address and ID as amdgpu does. Power
/// management (clock and voltage tables, the SMC's settings) comes from it; without it gpud runs at boot clocks.
fn vbios(pci: &dyn PciDevice) -> Option<Vec<u8>> {
    use gpud_platform::vbios::{vfct_images, vfct_select};
    let table = vfct_table()?;
    let images = vfct_images(&table).ok()?;
    let (vendor, device) = (pci.config_u16(0).ok()?, pci.config_u16(2).ok()?);
    match vfct_select(&images, pci.address(), vendor, device) {
        Ok(img) => Some(img.image.to_vec()),
        Err(e) => {
            log("warning", &format!("no VBIOS: {e}"));
            None
        }
    }
}

struct AdevPtr(*mut AmdgpuDevice);
// SAFETY: the C core serializes its own state; the interrupt thread only calls gpud_irq_process.
unsafe impl Send for AdevPtr {}

pub struct Device {
    adev: *mut AmdgpuDevice,
    down: AtomicBool,
    irq_stop: Arc<AtomicBool>,
    irq_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    pub interrupts: Arc<AtomicU64>,
    _platform: Box<GpudPlatform>,
    _info: Box<GpudDeviceInfo>,
    _ctx: Box<Ctx>,
    _mmio: Mmio,
    _vram: Mmio,
    _firmware_dir: CString,
    _vbios: Option<Vec<u8>>,
    _doorbell: Option<Mmio>,
    _ips: Vec<GpudIp>,
    _irq_event: Option<Box<TestIrqContext>>,
    _irq_callback: Option<Box<GpudTestIrq>>,
    vangogh: bool,
    display_ip: Option<gpud_platform::discovery::Ip>,
}

pub struct RingStatus {
    pub name: String,
    pub ready: bool,
}

impl Device {
    /// Creates the C device and IRQ worker. Van Gogh initializes here; SI uses init().
    pub fn create(pci: Arc<dyn PciDevice>, dma: Arc<dyn DmaSpace>, firmware_dir: &str, discovery: Option<&[u8]>) -> Result<Self> {
        if pci.config_u16(0)? == 0x1002 && pci.config_u16(2)? == 0x163f {
            anyhow::ensure!(gpud_platform::on_dross(), "Van Gogh initialization requires dross");
            let bytes = discovery.ok_or_else(|| anyhow::anyhow!("Van Gogh requires --discovery"))?;
            return Self::create_vangogh(pci, dma, firmware_dir, bytes);
        }
        crate::si::require_tahiti(&*pci)?;
        let mmio = pci.map(Region::Bar(2))?;
        let vram = pci.map(Region::Bar(0))?;
        let ctx = Box::new(Ctx { pci: pci.clone(), dma, buffers: Mutex::new(HashMap::new()) });
        let platform = Box::new(GpudPlatform {
            ctx: &*ctx as *const Ctx as *mut c_void,
            log: cb_log,
            dma_alloc: cb_dma_alloc,
            dma_free: cb_dma_free,
            config_read: cb_config_read,
            config_write: cb_config_write,
            firmware_read: firmware_reader(), clock_ns: clock_ns(),
        });
        let addr = pci.address();
        let firmware_dir = CString::new(firmware_dir)?;
        let vbios = vbios(&*pci);
        let info = Box::new(GpudDeviceInfo {
            mmio: mmio.as_ptr().cast(),
            mmio_size: mmio.len(),
            vram: vram.as_ptr().cast(),
            vram_size: vram.len(),
            vram_bar_addr: (pci.config_u32(0x10)? as u64 & !0xf) | ((pci.config_u32(0x14)? as u64) << 32),
            vendor: pci.config_u16(0)?,
            device: pci.config_u16(2)?,
            subsystem_vendor: pci.config_u16(0x2c)?,
            subsystem_device: pci.config_u16(0x2e)?,
            revision: pci.config_u8(8)?,
            bus: addr.bus,
            devfn: addr.device << 3 | addr.function,
            firmware_dir: firmware_dir.as_ptr(),
            bios: vbios.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            bios_size: vbios.as_ref().map_or(0, |v| v.len()),
            doorbell: std::ptr::null_mut(), doorbell_size: 0, doorbell_bar_addr: 0,
        });
        // SAFETY: platform and info live in the returned Device as long as adev does.
        let adev = unsafe { gpud_device_create(&*platform, &*info) };
        if adev.is_null() {
            bail!("gpud_device_create failed");
        }

        let irq = pci.enable_msi()?;
        let irq_stop = Arc::new(AtomicBool::new(false));
        let interrupts = Arc::new(AtomicU64::new(0));
        let (stop, count, ptr) = (irq_stop.clone(), interrupts.clone(), AdevPtr(adev));
        let irq_thread = std::thread::Builder::new().name("gpud-irq".into()).spawn(move || {
            let ptr = ptr;
            while !stop.load(Ordering::Relaxed) {
                match irq.wait(Some(Duration::from_millis(50))) {
                    Ok(n) => {
                        count.fetch_add(n, Ordering::Relaxed);
                        // SAFETY: adev outlives this thread (joined in Drop before fini).
                        unsafe { gpud_irq_process(ptr.0) };
                    }
                    Err(Error::Timeout) => {}
                    Err(e) => {
                        eprintln!("[error] interrupt wait: {e}");
                        break;
                    }
                }
            }
        })?;
        Ok(Device {
            adev,
            down: AtomicBool::new(false),
            irq_stop,
            irq_thread: Mutex::new(Some(irq_thread)),
            interrupts,
            _platform: platform,
            _info: info,
            _ctx: ctx,
            _mmio: mmio,
            _vram: vram,
            _firmware_dir: firmware_dir,
            _vbios: vbios,
            _doorbell: None, _ips: Vec::new(), _irq_event: None, _irq_callback: None,
            vangogh: false, display_ip: None,
        })
    }

    fn create_vangogh(pci: Arc<dyn PciDevice>, dma: Arc<dyn DmaSpace>, firmware_dir: &str, bytes: &[u8]) -> Result<Self> {
        let p = PreparedVangogh::new(pci.clone(), dma, bytes, Some(firmware_dir), true)?;
        // SAFETY: all pointers point into owned heap allocations retained below.
        let adev = unsafe { gpud_vangogh_open(&*p.platform, &*p.info, p.ips.as_ptr(), p.ips.len(), p.geometry.as_ptr(),
            &**p.irq.as_ref().unwrap()) };
        if adev.is_null() {
            let _ = pci.disable_irqs();
            bail!("Van Gogh initialization failed");
        }
        let interrupts = p.event.as_ref().unwrap().count.clone();
        Ok(Self { adev, down: AtomicBool::new(false), irq_stop: Arc::new(AtomicBool::new(false)),
            irq_thread: Mutex::new(None), interrupts, _platform: p.platform, _info: p.info, _ctx: p.ctx,
            _mmio: p.mmio, _vram: p.vram, _firmware_dir: p.firmware.unwrap(), _vbios: Some(p.vbios),
            _doorbell: p.doorbell, _ips: p.ips, _irq_event: p.event, _irq_callback: p.irq, vangogh: true, display_ip: Some(p.display_ip) })
    }

    pub fn native_scanout(&self) -> Result<Option<(crate::dcn::Scanout<'_>, crate::dcn::Surface)>> {
        // SAFETY: reads a flag.
        let display_core = unsafe { gpud_dc_programmed() };
        self.display_ip.as_ref().map(|ip| crate::dcn::Scanout::acquire(&self._mmio, ip, display_core)).transpose()
    }

    /// Every supported IP block through amdgpu's init sequence: golden registers, memory controller and GART,
    /// interrupts, GFX (microcode, CP, RLC, rings) and the async DMA engines.
    pub fn init(&self) -> Result<()> {
        if self.vangogh { return Ok(()); }
        // SAFETY: adev is valid.
        let r = unsafe { gpud_device_init(self.adev) };
        if r != 0 {
            bail!("device init failed: {r}");
        }
        Ok(())
    }

    /// The IB test on every ready ring; returns how many failed.
    pub fn ib_tests(&self, timeout: Duration) -> u32 {
        // SAFETY: adev is valid and initialized.
        unsafe { gpud_device_ib_tests(self.adev, timeout.as_millis() as c_long) as u32 }
    }

    pub fn rings(&self) -> Vec<RingStatus> {
        if self.down.load(Ordering::Acquire) { return Vec::new(); }
        // SAFETY: adev is valid; ring names are NUL-terminated.
        unsafe {
            (0..gpud_ring_count(self.adev))
                .map(|i| RingStatus {
                    name: CStr::from_ptr(gpud_ring_name(self.adev, i)).to_string_lossy().into_owned(),
                    ready: gpud_ring_ready(self.adev, i) != 0,
                })
                .collect()
        }
    }

    pub fn adev(&self) -> *mut AmdgpuDevice {
        assert!(!self.down.load(Ordering::Acquire), "GPU is shut down");
        self.adev
    }

    /// Whether clients get addresses in the high half (AMDGPU_INFO_DEV_INFO high_va_offset).
    pub(crate) fn has_high_va(&self) -> bool {
        self.vangogh
    }

    pub(crate) fn supports_suspend(&self) -> bool {
        self.vangogh && !self.down.load(Ordering::Acquire)
    }

    /// The caller excludes requests/retirement and has restored firmware
    /// scanout. A failed transition must keep that exclusion and all backing.
    pub(crate) fn suspend(&self) -> std::result::Result<(), i32> {
        if !self.supports_suspend() { return Err(libc::EOPNOTSUPP); }
        let r = unsafe { gpud_vangogh_suspend(self.adev) };
        if r == 0 { Ok(()) } else { Err(-r) }
    }

    pub(crate) fn resume(&self) -> std::result::Result<(), i32> {
        if !self.supports_suspend() { return Err(libc::EOPNOTSUPP); }
        let r = unsafe { gpud_vangogh_resume(self.adev) };
        if r == 0 { Ok(()) } else { Err(-r) }
    }

    /// Logs a ring that isn't finishing its work, unless the device is down. The caller excludes transitions.
    pub fn stall_report(&self, ring: i32, stalled_ms: u64) {
        if self.down.load(Ordering::Acquire) { return; }
        // SAFETY: adev is valid, and these are register and ring reads.
        unsafe { gpud_ring_stall_report(self.adev, ring, stalled_ms) };
    }

    /// Logs the GPU's state for a stall: CP, RLC, ring pointers, GART and VM faults.
    pub fn dump(&self) {
        // SAFETY: adev is valid; register/ring reads and bounded SMU telemetry
        // queries leave power policy unchanged. The caller excludes transitions.
        if self.down.load(Ordering::Acquire) { return; }
        if self.vangogh {
            if let Err(error) = self.display_snapshot("debug") {
                log("warning", &format!("GPU dump unavailable: {error:#}"));
                return;
            }
            unsafe { gpud_vangogh_gfx_status(self.adev) };
        } else {
            unsafe { gpud_debug_dump(self.adev) };
        }
    }

    /// Read-only evidence for firmware-mode preservation. Caller holds the
    /// request gate and has restored PCI D0/BAR decoding. Take preservation
    /// baselines after acknowledged firmware scanout restore, before S3.
    pub(crate) fn display_snapshot(&self, tag: &str) -> Result<()> {
        if self.down.load(Ordering::Acquire) { bail!("GPU is shut down"); }
        let ip = self.display_ip.as_ref().ok_or_else(|| anyhow::anyhow!("no DCN display IP"))?;
        self.display_pci_ready(tag)?;
        self.capture_display_snapshot(tag, ip)
    }

    fn display_pci_ready(&self, tag: &str) -> Result<()> {
        let pci = &*self._ctx.pci;
        let identity = pci.config_u32(0)?;
        let command = pci.config_u16(4)?;
        let bar5 = pci.config_u32(0x24)?;
        log("info", &format!("DCN snapshot {tag}: PCI identity={identity:#010x} command={command:#06x} BAR5={bar5:#010x}"));
        anyhow::ensure!(identity == 0x163f1002 && command & 2 != 0,
            "GPU PCI identity/memory decoding is unavailable");
        if let Some(pm) = gpud_platform::pci::capabilities(pci)?.find(gpud_platform::pci::CAP_ID_PM) {
            let pmcsr = pci.config_u16(pm + 4)?;
            log("info", &format!("DCN snapshot {tag}: PCI PMCSR={pmcsr:#06x}"));
            anyhow::ensure!(pmcsr & 3 == 0, "GPU PCI power state is not D0");
        }
        Ok(())
    }

    fn capture_display_snapshot(&self, tag: &str, ip: &gpud_platform::discovery::Ip) -> Result<()> {
        let snapshot = crate::dcn_status::capture(&self._mmio, ip)?;
        let mut base = 0;
        let mut scratch = [0; 2];
        // SAFETY: the device and outputs are valid; this getter reads only
        // the bounds-checked ATOM firmware scratch register addresses.
        let r = unsafe { gpud_vangogh_bios_scratch(self.adev, &mut base, scratch.as_mut_ptr()) };
        if r == 0 {
            let initialized = if scratch[1] == u32::MAX { "unknown" }
                else if scratch[1] & 0x200 != 0 { "1" } else { "0" };
            log("info", &format!("DCN snapshot {tag}: ATOM base_dword={base:#x} scratch6={:#010x} scratch7={:#010x} asic_init_complete={initialized}",
                scratch[0], scratch[1]));
        } else {
            log("warning", &format!("DCN snapshot {tag}: ATOM scratch unavailable ({r})"));
        }
        for line in snapshot.lines() {
            log("info", &format!("DCN snapshot {tag}: {line}"));
        }
        Ok(())
    }

    pub(crate) fn dma_live_allocations(&self) -> usize { self._ctx.buffers.lock().unwrap().len() }

    /// Stops the engines and interrupts (gating off, then hw_fini of every block), once. The GPU is left as
    /// amdgpu's teardown leaves it, which is where the next init starts from.
    pub fn shutdown(&self) {
        if self.down.swap(true, Ordering::SeqCst) {
            return;
        }
        log("debug", "shutdown");
        // The interrupt thread stops processing within one 50 ms wait.
        self.irq_stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.irq_thread.lock().unwrap().take() {
            if worker.join().is_err() {
                log("error", "IRQ worker failed; DMA backing retained");
                loop { std::thread::park(); }
            }
        }
        // SAFETY: adev is valid and nothing else uses it now.
        unsafe { if self.vangogh { gpud_vangogh_close(self.adev) } else { gpud_device_fini(self.adev) } };
        let _ = self._ctx.pci.disable_irqs();
        #[cfg(target_os = "dross")]
        {
            // The native prototype releases DMA only after joined IRQ handling,
            // IP hw_fini and a read-back proving PCI bus mastering disabled.
            let stopped = (|| -> Result<()> {
                self._ctx.pci.disable_irqs()?;
                let command = self._ctx.pci.config_u16(4)? & !4;
                self._ctx.pci.write(Region::Config, 4, &command.to_le_bytes())?;
                anyhow::ensure!(self._ctx.pci.config_u16(4)? & 4 == 0, "PCI bus mastering remains enabled");
                let mut cap = self._ctx.pci.config_u8(0x34)? as u16;
                let mut pcie = None;
                let mut seen = std::collections::HashSet::new();
                while cap != 0 {
                    anyhow::ensure!((0x40..=0xfc).contains(&cap) && cap % 4 == 0 && seen.insert(cap), "invalid PCI capability chain");
                    if self._ctx.pci.config_u8(cap)? == 0x10 { pcie = Some(cap); break; }
                    cap = self._ctx.pci.config_u8(cap + 1)? as u16;
                }
                let status = pcie.ok_or_else(||anyhow::anyhow!("missing PCIe transaction status"))? + 0x0a;
                let deadline = std::time::Instant::now() + Duration::from_millis(100);
                while self._ctx.pci.config_u16(status)? & (1 << 5) != 0 {
                    anyhow::ensure!(std::time::Instant::now() < deadline, "PCIe transactions still pending");
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            })();
            if let Err(error) = stopped {
                log("error", &format!("DMA shutdown unproved: {error}; backing retained"));
                loop { std::thread::park(); }
            }
            self._ctx.buffers.lock().unwrap().clear();
            log("info", "native DMA shutdown: IRQ joined, engines stopped, PCI bus master=0, PCIe pending=0, C allocations released");
        }
        log("debug", "shutdown done");
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.irq_stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.irq_thread.get_mut().unwrap().take() {
            let _ = t.join();
        }
        self.shutdown();
    }
}
