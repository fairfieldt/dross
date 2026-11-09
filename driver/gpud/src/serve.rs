//! `gpud serve`: the driver server. Brings the GPU up, then serves clients (`transport`,
//! driver/shim/include/gpud_proto.h). Each client gets its own GPU VM (VMID) at HELLO, and a thread. Buffers never
//! move: VRAM buffers come from the client VRAM range, host buffers are pinned in the IOMMU, and both are mapped
//! into the client's VM where it asks. On dross each host buffer is a Memory object of its own, which the client
//! maps from the handle it gets with it; on Linux host buffers are pages of the client's buffer file (a memfd).

use crate::hw::{AmdgpuDevice, Device};
use crate::proto::{self, *};
use crate::retirement::LastUse;
use crate::transport::{self, Attachment, Connection, Native, Reply, Spawn};
use anyhow::{Result, bail};
use gpud_platform::iova::IovaAllocator;
use gpud_platform::{DmaAccess, DmaBuffer, DmaSpace, PciDevice};
use std::collections::{HashMap, HashSet};
use std::ffi::{CString, c_void};
#[cfg(target_os="linux")]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::{
    Arc, Mutex, RwLock, RwLockWriteGuard,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[path = "power_gate.rs"]
mod power_gate;

#[repr(C)]
struct GpudVm {
    _opaque: [u8; 0],
}

#[repr(C)]
struct GpudIb {
    va: u64,
    size_dw: u32,
    flags: u32,
}

unsafe extern "C" {
    fn gpud_vm_create(adev: *mut AmdgpuDevice, vmid: u32) -> *mut GpudVm;
    fn gpud_vm_destroy(vm: *mut GpudVm);
    fn gpud_vm_map(vm: *mut GpudVm, va: u64, size: u64, addr: u64, flags: u64) -> i32;
    fn gpud_vm_unmap(vm: *mut GpudVm, va: u64, size: u64) -> i32;
    fn gpud_vram_alloc(adev: *mut AmdgpuDevice, size: u64, align: u64, offset: *mut u64) -> i32;
    fn gpud_vram_free(adev: *mut AmdgpuDevice, offset: u64, size: u64);
    fn gpud_ring_for(adev: *mut AmdgpuDevice, ip_type: u32, ring: u32) -> i32;
    fn gpud_submit(
        adev: *mut AmdgpuDevice,
        ring: i32,
        vm: *mut GpudVm,
        ibs: *const GpudIb,
        n: u32,
        seq: *mut u64,
    ) -> i32;
    fn gpud_fence_wait(adev: *mut AmdgpuDevice, ring: i32, seq: u64, timeout_ns: i64) -> i32;
    fn gpud_fence_read(adev: *mut AmdgpuDevice, ring: i32) -> u64;
    fn gpud_info(adev: *mut AmdgpuDevice, query: *const u8, out: *mut u8, size: u32) -> i32;
}

const DOMAIN_GTT: u64 = 0x2;
const DOMAIN_VRAM: u64 = 0x4;
const CREATE_NO_CPU_ACCESS: u64 = 1 << 1;
const VA_OP_MAP: u32 = 1;
const VA_OP_UNMAP: u32 = 2;
const VA_OP_CLEAR: u32 = 3;
const VA_OP_REPLACE: u32 = 4;
const VM_PAGE_READABLE: u32 = 1 << 1;
const VM_PAGE_WRITEABLE: u32 = 1 << 2;
const VM_PAGE_EXECUTABLE: u32 = 1 << 3;
const VM_PAGE_PRT: u32 = 1 << 4;
const PTE_VALID: u64 = 1 << 0;
const PTE_SYSTEM: u64 = 1 << 1;
const PTE_SNOOPED: u64 = 1 << 2;
const PTE_EXECUTABLE: u64 = 1 << 4;
const PTE_READABLE: u64 = 1 << 5;
const PTE_WRITEABLE: u64 = 1 << 6;
const PAGE: u64 = 4096;
/// The page-table fragment size gpud reports to clients (AMDGPU_INFO_DEV_INFO pte_fragment_size).
const FRAGMENT: u64 = 2 << 20;

/// Host memory a client may have in buffers at once (the size of its buffer file; pages exist only when used).
const BO_FILE_SIZE: u64 = 32 << 30;
/// Under dross a memfd's memory is allocated up front, not on first touch, so a client's buffer file is smaller.
const BO_FILE_SIZE_DROSS: u64 = 4 << 30;

fn bo_file_size() -> u64 {
    if gpud_platform::on_dross() { BO_FILE_SIZE_DROSS } else { BO_FILE_SIZE }
}

pub(crate) struct Shared {
    pub(crate) device: Device,
    dma: Arc<dyn DmaSpace>,
    pci: Arc<dyn PciDevice>,
    pub(crate) vmids: Mutex<[bool; 16]>,
    /// Readers protect requests/cleanup; shutdown excludes every device user.
    pub(crate) accepting: RwLock<bool>,
    pub(crate) submitted: Mutex<LastUse>,
    pub(crate) display_live: AtomicBool,
    /// Rings `stall::Watch` has given up on, until they progress. A wait on one fails rather than times out.
    stalled: Mutex<HashSet<i32>>,
    power_state: power_gate::State,
}

// SAFETY: the C core locks its own state (submission, VM tables, VRAM allocator); the raw pointer is the device.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn adev(&self) -> *mut AmdgpuDevice {
        self.device.adev()
    }

    pub(crate) fn exclusive_access(&self) -> std::result::Result<RwLockWriteGuard<'_,bool>,i32> {
        let access=self.power_state.acquire(&self.accepting,Instant::now()+Duration::from_secs(2)).map_err(power_errno)?;
        if !*access { return Err(libc::ESHUTDOWN); }
        Ok(access)
    }
    pub(crate) fn power_admission(&self) -> std::result::Result<(),i32> {
        self.power_state.require_running().map_err(power_errno)
    }
    fn suspend_named(&self, label: &'static str) -> std::result::Result<RetainedGpu<'_>,i32> {
        if !self.device.supports_suspend() { return Err(libc::EOPNOTSUPP); }
        let access=self.exclusive_access()?;
        if self.display_live.load(Ordering::Acquire) { return Err(libc::EBUSY); }
        let deadline = Instant::now() + Duration::from_millis(500);
        while !self.submitted.lock().unwrap().complete(|ring| unsafe { gpud_fence_read(self.adev(), ring) }) {
            if Instant::now() >= deadline { return Err(libc::EBUSY); }
            std::thread::sleep(Duration::from_millis(1));
        }
        let held=self.power_state.hold(access).map_err(power_errno)?;
        crate::hw::log("info", &format!("{label}: suspending retained device"));
        if let Err(errno)=self.device.suspend() {
            crate::hw::log("error", &format!(
                "{label} suspend failed ({errno}); requests blocked and backing retained until reset"));
            drop(held); // quarantines rather than unlocking cleanup
            return Err(errno);
        }
        crate::hw::log("info", &format!("{label}: suspended; client BOs and VMs retained"));
        Ok(RetainedGpu {shared:self,held,label})
    }
    pub(crate) fn suspend_retained(&self) -> std::result::Result<RetainedGpu<'_>,i32> {
        self.suspend_named("GPU PM")
    }
    /// Acceptance cycle of retained GPU hardware. This does not enter S3 or
    /// power off DCN. Public requests and cleanup remain blocked throughout.
    pub(crate) fn power_cycle(&self) -> std::result::Result<(), i32> {
        let paused=self.suspend_named("GPU cycle")?;
        std::thread::sleep(Duration::from_millis(100));
        paused.resume()?.release();
        Ok(())
    }
}

fn power_errno(error:power_gate::Fault)->i32 {
    match error {power_gate::Fault::Busy=>libc::EBUSY,_=>libc::EIO}
}
/// This token is intentionally !Send through RwLockWriteGuard. The supervisor
/// keeps it on its own thread until resume; Drop permanently quarantines it.
pub(crate) struct RetainedGpu<'a> {
    shared:&'a Shared,
    held:power_gate::Held<'a,bool>,
    label:&'static str,
}
pub(crate) struct ResumedGpu<'a> {held:power_gate::Held<'a,bool>}
impl<'a> RetainedGpu<'a> {
    pub(crate) fn resume(self)->std::result::Result<ResumedGpu<'a>,i32> {
        if let Err(errno)=self.shared.device.resume() {
            crate::hw::log("error",&format!("{} resume failed ({errno}); requests blocked and backing retained until reset",self.label));
            return Err(errno);
        }
        crate::hw::log("info",&format!("{}: resumed; client BOs and VMs retained",self.label));
        Ok(ResumedGpu {held:self.held})
    }
}
impl ResumedGpu<'_> {pub(crate) fn release(self) {self.held.release();}}

enum Placement {
    Vram { offset: u64 },
    Gtt { file_offset: u64, dma: DmaBuffer },
    /// A host buffer in a Memory object of its own (dross).
    Memory { dma: DmaBuffer },
    Imported { dma: DmaBuffer, mapping: ImportedMapping },
}

/// The driver holds the exporter's object and its own CPU mapping of it, independently of the exporter.
enum ImportedMapping {
    #[cfg(target_os="linux")]
    Fd { _fd: OwnedFd, ptr: *mut c_void, size: usize },
    Native { _memory: Native, address: u64, size: u64 },
}
impl Drop for ImportedMapping {
    fn drop(&mut self) {
        match *self {
            #[cfg(target_os="linux")]
            ImportedMapping::Fd { ptr, size, .. } => unsafe {
                libc::munmap(ptr, size);
            },
            ImportedMapping::Native { address, size, .. } => {
                let _ = dross_rt::sys::vm_unmap(address, size);
            }
        }
    }
}

/// Rights of the Memory handle a client gets with a buffer: enough to map it, not to resize or share it on.
const CLIENT_MEMORY: u32 = dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP | dross_abi::rights::TRANSFER;
/// A host buffer's mmap offset on dross: a name for the buffer, not a place in a file.
fn memory_token(handle: u32) -> u64 {
    (handle as u64) << 32
}

struct Bo {
    placement: Placement,
    rep: BoRep,
}

struct Client {
    shared: Arc<Shared>,
    /// Buffers are Memory handles (a native connection), not ranges of the buffer file.
    native: bool,
    /// Null until HELLO.
    vm: *mut GpudVm,
    vmid: u32,
    #[cfg(target_os="linux")]
    bo_file: Option<OwnedFd>,
    bo_map: *mut u8,
    bo_space: IovaAllocator,
    bos: HashMap<u32, Bo>,
    diagnostic_va: Vec<(u64, u64, u64, u32)>,
    diagnostic_submits: u32,
    next_handle: u32,
    last_fence: LastUse,
}

pub fn run(pci: Arc<dyn PciDevice>, dma: Arc<dyn DmaSpace>, firmware_dir: &str, socket: &str, discovery: Option<&[u8]>) -> Result<()> {
    // SIGINT and SIGTERM run the teardown before exiting, so the next owner finds the engines stopped; SIGUSR1 logs
    // the GPU's state (for a stuck submission). They are blocked before any thread starts (Device::create starts the
    // interrupt thread): every thread inherits the mask, and only the waiter below sees them, after init.
    // SAFETY: signal mask calls on a local set.
    #[cfg(target_os="linux")]
    let signals = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        libc::sigaddset(&mut set, libc::SIGUSR2);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let device = Device::create(pci.clone(), dma.clone(), firmware_dir, discovery)?;
    device.init()?;
    let failed = device.ib_tests(std::time::Duration::from_secs(1));
    if failed > 0 {
        bail!("{failed} IB tests failed");
    }
    let shared = Arc::new(Shared {
        device,
        dma,
        pci,
        vmids: Mutex::new([false; 16]),
        accepting: RwLock::new(true),
        submitted: Mutex::new(LastUse::default()),
        display_live: AtomicBool::new(false),
        stalled: Mutex::new(HashSet::new()),
        power_state: power_gate::State::new(),
    });
    crate::display::start(shared.clone());
    let watched = shared.clone();
    std::thread::spawn(move || watch_rings(watched));
    #[cfg(target_os="linux")]
    {
    let s = shared.clone();
    std::thread::spawn(move || {
        loop {
            let mut sig = 0;
            // SAFETY: waits on the set blocked above.
            unsafe { libc::sigwait(&signals, &mut sig) };
            if sig == libc::SIGUSR1 {
                let _access = s.accepting.read().unwrap();
                s.device.dump();
                continue;
            }
            if sig == libc::SIGUSR2 {
                if let Err(errno) = s.power_cycle() {
                    crate::hw::log("error", &format!("GPU cycle request failed: {errno}"));
                }
                continue;
            }
            // Once draining, no request may queue more GPU work. If a fence has
            // not completed, retain the process/device/backing; a reset or device
            // detachment is required before the operator may force its exit.
            let mut accepting = s.accepting.write().unwrap();
            *accepting = false;
            if s.display_live.load(Ordering::Acquire) {
                crate::hw::log("error", "display owner must release scanout before driver shutdown; backing retained");
                continue;
            }
            if !s.submitted.lock().unwrap().complete(|ring| unsafe { gpud_fence_read(s.adev(), ring) }) {
                crate::hw::log(
                    "error",
                    "GPU has unfinished work: driver remains alive with backing quarantined; reset/detach before forcing exit",
                );
                continue;
            }
            crate::hw::log("info", &format!("signal {sig}: stopping the drained GPU"));
            s.device.shutdown();
            std::process::exit(0);
        }
    });

    }
    crate::supervisor::start(shared.clone());
    eprintln!("[info] gpud serving {} pid={}", shared.pci.address(), std::process::id());
    let spawn = Spawn::new(move |conn, spawn| {
        let shared = shared.clone();
        std::thread::spawn(move || {
            if let Err(e) = serve_client(shared, conn, &spawn) {
                eprintln!("[warning] client: {e:#}");
            }
        });
    });
    let clients = if gpud_platform::on_dross() {
        transport::Clients::Channels(gpud_platform::dross::bootstrap_handles("client"))
    } else {
        transport::Clients::Socket(socket)
    };
    transport::run(clients, spawn)
}

/// Reports rings that stop finishing their clients' work. It reads fences from memory, and registers only for a report.
fn watch_rings(shared: Arc<Shared>) -> ! {
    let start = Instant::now();
    let mut watch = crate::stall::Watch::default();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let _access = shared.accepting.read().unwrap();
        if shared.power_admission().is_err() {
            continue;
        }
        let rings: Vec<(i32, u64)> = shared.submitted.lock().unwrap().rings().collect();
        let now = start.elapsed().as_millis() as u64;
        for (ring, target) in rings {
            // SAFETY: adev is valid, and the ring came from a submission.
            let completed = unsafe { gpud_fence_read(shared.adev(), ring) } as u32;
            match watch.observe(ring, now, completed, target as u32) {
                Some(crate::stall::Note::Stalled(ms)) => shared.device.stall_report(ring, ms),
                Some(crate::stall::Note::Advanced(ms)) => {
                    crate::hw::log("warning", &format!("ring key {ring}: progress again after {ms} ms, at fence {completed}"))
                }
                None => {}
            }
            let mut stalled = shared.stalled.lock().unwrap();
            if watch.stalled(ring) {
                if stalled.insert(ring) {
                    crate::hw::log("error", &format!("ring key {ring}: stalled; waits on it now fail"));
                }
            } else {
                stalled.remove(&ring);
            }
        }
    }
}

fn serve_client(shared: Arc<Shared>, conn: Connection, spawn: &Spawn) -> Result<()> {
    if !*shared.accepting.read().unwrap() {
        bail!("GPU is draining");
    }
    let mut client = Client {
        shared: shared.clone(),
        native: conn.native(),
        vm: std::ptr::null_mut(),
        vmid: 0,
        #[cfg(target_os="linux")]
        bo_file: None,
        bo_map: std::ptr::null_mut(),
        bo_space: IovaAllocator::new(std::slice::from_ref(&(0..bo_file_size()))),
        bos: HashMap::new(),
        diagnostic_va: Vec::new(),
        diagnostic_submits: 0,
        next_handle: 1,
        last_fence: LastUse::default(),
    };
    let r = transport::serve_client(&conn, spawn, |op, payload, incoming| client.handle(op, payload, incoming));
    if !client.vm.is_null() {
        client.close();
        shared.vmids.lock().unwrap()[client.vmid as usize] = false;
        eprintln!("[info] client on VMID {} gone", client.vmid);
    }
    r
}

/// A handle to a buffer's Memory object for its client, which maps the buffer with it.
fn client_memory(dma: &DmaBuffer) -> std::result::Result<Native, i32> {
    let (memory, _, _) = dross_rt::sys::vm_memory(dma.as_ptr() as u64).map_err(|_| libc::ENOMEM)?;
    let memory = Native::new(memory);
    dross_rt::sys::dup(memory.handle(), CLIENT_MEMORY).map(Native::new).map_err(|_| libc::ENOMEM)
}

impl Client {
    fn adev(&self) -> *mut AmdgpuDevice {
        self.shared.adev()
    }

    fn handle(&mut self, op: u32, p: &[u8], incoming: Option<Attachment>) -> Reply {
        let shared = self.shared.clone();
        let accepting = shared.accepting.read().unwrap();
        if !*accepting {
            return Err(libc::ESHUTDOWN);
        }
        if op != BO_IMPORT && incoming.is_some() || op != HELLO && self.vm.is_null() {
            return Err(libc::EINVAL);
        }
        match op {
            BO_IMPORT => self
                .bo_import(proto::read(p, 0).ok_or(libc::EINVAL)?, incoming.ok_or(libc::EINVAL)?)
                .map(|r| (proto::bytes(&r).to_vec(), None)),
            HELLO => self.hello(),
            INFO => {
                let q: InfoReq = proto::read(p, 0).ok_or(libc::EINVAL)?;
                let size = u32::from_le_bytes(q.query[8..12].try_into().unwrap());
                if size == 0 || size as usize > MAX_MSG - 64 {
                    return Err(libc::EINVAL);
                }
                let mut out = vec![0u8; size as usize];
                // SAFETY: query is a 32-byte drm_amdgpu_info; out has size bytes.
                let r = unsafe { gpud_info(self.adev(), q.query.as_ptr(), out.as_mut_ptr(), size) };
                if r != 0 { Err(-r) } else { Ok((out, None)) }
            }
            BO_CREATE => {
                self.bo_create(proto::read(p, 0).ok_or(libc::EINVAL)?).map(|(r, memory)| (proto::bytes(&r).to_vec(), memory))
            }
            BO_FREE => {
                let h: BoHandle = proto::read(p, 0).ok_or(libc::EINVAL)?;
                self.bo_free(h.handle).map(|_| (Vec::new(), None))
            }
            BO_QUERY => {
                let h: BoHandle = proto::read(p, 0).ok_or(libc::EINVAL)?;
                let bo = self.bos.get(&h.handle).ok_or(libc::ENOENT)?;
                Ok((proto::bytes(&bo.rep).to_vec(), None))
            }
            VA => self.va(proto::read(p, 0).ok_or(libc::EINVAL)?).map(|_| (Vec::new(), None)),
            SUBMIT => self.submit(p).map(|f| (proto::bytes(&FenceRep { fence: f }).to_vec(), None)),
            WAIT => {
                let w: WaitReq = proto::read(p, 0).ok_or(libc::EINVAL)?;
                // SAFETY: adev is valid; the ring index is checked by the C side.
                let r = unsafe {
                    gpud_fence_wait(
                        self.adev(),
                        fence_ring(w.fence),
                        fence_seq(w.fence),
                        if w.timeout_ns < 0 { 500_000_000 } else { w.timeout_ns.min(500_000_000) },
                    )
                };
                if r == -libc::ETIME && self.shared.stalled.lock().unwrap().contains(&fence_ring(w.fence)) {
                    return Err(libc::ECANCELED);
                }
                if r != 0 { Err(-r) } else { Ok((Vec::new(), None)) }
            }
            RING => {
                let q: RingReq = proto::read(p, 0).ok_or(libc::EINVAL)?;
                // SAFETY: adev is valid.
                let ring = unsafe { gpud_ring_for(self.adev(), q.ip_type, q.ring) };
                if ring < 0 {
                    return Err(-ring);
                }
                // SAFETY: as above.
                let last = unsafe { gpud_fence_read(self.adev(), ring) };
                Ok((proto::bytes(&RingRep { ring, pad: 0, last_fence: fence(ring, last) }).to_vec(), None))
            }
            _ => Err(libc::EINVAL),
        }
    }

    fn hello(&mut self) -> Reply {
        if self.vm.is_null() {
            let vmid = {
                let mut v = self.shared.vmids.lock().unwrap();
                let id = (1..8).find(|&i| !v[i]).ok_or(libc::EBUSY)?;
                v[id] = true;
                id as u32
            };
            // SAFETY: adev is valid; the VM lives as long as the client.
            let vm = unsafe { gpud_vm_create(self.adev(), vmid) };
            if vm.is_null() {
                self.shared.vmids.lock().unwrap()[vmid as usize] = false;
                eprintln!("[error] VM {vmid}: out of page table memory");
                return Err(libc::ENOMEM);
            }
            (self.vm, self.vmid) = (vm, vmid);
            eprintln!("[info] client connected: VMID {vmid}");
        }
        #[cfg(target_os="linux")]
        if !self.native && self.bo_file.is_none() {
            let name = CString::new("gpud-buffers").unwrap();
            // SAFETY: memfd_create, ftruncate and mmap with checked results.
            unsafe {
                let fd = libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC);
                if fd < 0 {
                    return Err(libc::ENOMEM);
                }
                let fd = OwnedFd::from_raw_fd(fd);
                if libc::ftruncate(fd.as_raw_fd(), bo_file_size() as libc::off_t) < 0 {
                    return Err(libc::ENOMEM);
                }
                let p = libc::mmap(
                    std::ptr::null_mut(),
                    bo_file_size() as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_raw_fd(),
                    0,
                );
                if p == libc::MAP_FAILED {
                    return Err(libc::ENOMEM);
                }
                self.bo_map = p.cast();
                self.bo_file = Some(fd);
            }
        }
        let pci = &self.shared.pci;
        let a = pci.address();
        let cfg16 = |o: u16| pci.config_u16(o).unwrap_or(0);
        let rep = HelloRep {
            version: VERSION,
            vmid: self.vmid,
            bo_file_size: if self.native { 0 } else { bo_file_size() },
            pci_domain: a.domain,
            pci_bus: a.bus,
            pci_dev: a.device,
            pci_func: a.function,
            revision: pci.config_u8(8).unwrap_or(0),
            vendor_id: cfg16(0),
            device_id: cfg16(2),
            subvendor_id: cfg16(0x2c),
            subdevice_id: cfg16(0x2e),
        };
        #[cfg(target_os="linux")]
        let file = match &self.bo_file {
            Some(f) => Some(Attachment::Fd(f.try_clone().map_err(|_| libc::EMFILE)?)),
            None => None,
        };
        #[cfg(not(target_os="linux"))]
        let file=None;
        Ok((proto::bytes(&rep).to_vec(), file))
    }

    /// The buffer and, for a host buffer on dross, the Memory handle the client maps it with.
    fn bo_create(&mut self, req: BoCreateReq) -> std::result::Result<(BoRep, Option<Attachment>), i32> {
        if req.size == 0 {
            return Err(libc::EINVAL);
        }
        let size = req.size.checked_add(PAGE - 1).ok_or(libc::EINVAL)? & !(PAGE - 1);
        let align = req.alignment.max(PAGE).checked_next_power_of_two().ok_or(libc::EINVAL)?;
        // VRAM only for buffers the client promises never to map (NO_CPU_ACCESS: RADV's device-local memory
        // types): no VRAM is CPU-visible to clients, and anything else may be mapped later.
        let want_vram = req.domains & DOMAIN_VRAM != 0 && req.flags & CREATE_NO_CPU_ACCESS != 0;
        let mut placement = None;
        if want_vram {
            // amdgpu's VRAM manager hands out buffers this large in 2 MiB blocks (amdgpu_vram_mgr_new), so their
            // physical address shares the 2 MiB alignment RADV gives their virtual address (pte_fragment_size) and
            // the page tables map them in 2 MiB fragments. With only the requested alignment the fragments shrink
            // to the common alignment of the two, and the TLB covers that much less.
            let align = if size >= FRAGMENT { align.max(FRAGMENT) } else { align };
            let mut off = 0;
            // SAFETY: adev is valid.
            if unsafe { gpud_vram_alloc(self.adev(), size, align, &mut off) } == 0 {
                placement = Some(Placement::Vram { offset: off });
            }
        }
        if placement.is_none() && self.native {
            if req.domains & (DOMAIN_GTT | DOMAIN_VRAM) == 0 {
                return Err(libc::EINVAL);
            }
            match self.shared.dma.alloc(size as usize, DmaAccess::ReadWrite) {
                Ok(dma) => placement = Some(Placement::Memory { dma }),
                Err(e) => {
                    eprintln!("[error] a {size}-byte buffer: {e}");
                    return Err(libc::ENOMEM);
                }
            }
        }
        if placement.is_none() {
            if req.domains & (DOMAIN_GTT | DOMAIN_VRAM) == 0 {
                return Err(libc::EINVAL);
            }
            let off = self.bo_space.alloc(size, align.min(2 << 20)).map_err(|_| libc::ENOMEM)?;
            // SAFETY: bo_map covers the whole buffer file; the range stays mapped until the buffer is freed.
            let ptr = NonNull::new(unsafe { self.bo_map.add(off as usize) }).unwrap();
            // SAFETY: as above.
            match unsafe { self.shared.dma.map_external(ptr, size as usize, DmaAccess::ReadWrite) } {
                Ok(dma) => placement = Some(Placement::Gtt { file_offset: off, dma }),
                Err(e) => {
                    eprintln!("[error] mapping a {size}-byte buffer: {e}");
                    self.bo_space.release(off..off + size);
                    return Err(libc::ENOMEM);
                }
            }
        }
        let placement = placement.unwrap();
        let handle = self.next_handle;
        let (domain, mmap_offset, memory) = match &placement {
            Placement::Vram { .. } => (DOMAIN_VRAM as u32, NO_MMAP, None),
            Placement::Gtt { file_offset, .. } => (DOMAIN_GTT as u32, *file_offset, None),
            Placement::Memory { dma } => match client_memory(dma) {
                Ok(memory) => (DOMAIN_GTT as u32, memory_token(handle), Some(Attachment::Native(memory))),
                Err(errno) => return Err(errno),
            },
            Placement::Imported { .. } => unreachable!(),
        };
        self.next_handle += 1;
        let rep = BoRep { handle, domain, size, mmap_offset, alignment: align, domains: req.domains, flags: req.flags };
        self.bos.insert(handle, Bo { placement, rep });
        Ok((rep, memory))
    }

    fn bo_import(&mut self, req: BoImportReq, incoming: Attachment) -> std::result::Result<BoRep, i32> {
        if req.size == 0 || req.size > 64 << 20 || !req.offset.is_multiple_of(PAGE) || !req.size.is_multiple_of(PAGE) {
            return Err(libc::EINVAL);
        }
        let end = req.offset.checked_add(req.size).ok_or(libc::EINVAL)?;
        let mapping = match incoming {
            Attachment::Native(memory) if self.native => {
                if dross_rt::sys::mem_size(memory.handle()).map_err(|_| libc::EINVAL)? < end {
                    return Err(libc::EINVAL);
                }
                let address = dross_rt::sys::vm_map(memory.handle(), req.offset, req.size, 0, dross_abi::vm::READ | dross_abi::vm::WRITE)
                    .map_err(|_| libc::ENOMEM)?;
                ImportedMapping::Native { _memory: memory, address, size: req.size }
            }
            #[cfg(target_os="linux")]
            Attachment::Fd(fd) if !self.native && self.bo_file.is_some() => {
                let mut stat: libc::stat = unsafe { std::mem::zeroed() };
                if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } != 0 || stat.st_size < 0 || end > stat.st_size as u64 {
                    return Err(libc::EINVAL);
                }
                let ptr = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        req.size as usize,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        fd.as_raw_fd(),
                        req.offset as libc::off_t,
                    )
                };
                if ptr == libc::MAP_FAILED {
                    return Err(libc::ENOMEM);
                }
                ImportedMapping::Fd { _fd: fd, ptr, size: req.size as usize }
            }
            _ => return Err(libc::EINVAL),
        };
        let ptr = match mapping {
            #[cfg(target_os="linux")]
            ImportedMapping::Fd { ptr, .. } => ptr.cast::<u8>(),
            ImportedMapping::Native { address, .. } => address as *mut u8,
        };
        // SAFETY: the mapping stays until the buffer is freed, after its DMA mapping.
        let dma = unsafe { self.shared.dma.map_external(NonNull::new(ptr).unwrap(), req.size as usize, DmaAccess::ReadWrite) }
            .map_err(|_| libc::ENOMEM)?;
        let handle = self.next_handle;
        self.next_handle = handle.checked_add(1).ok_or(libc::ENOMEM)?;
        let rep = BoRep {
            handle,
            domain: DOMAIN_GTT as u32,
            size: req.size,
            mmap_offset: NO_MMAP,
            alignment: PAGE,
            domains: DOMAIN_GTT,
            flags: 0,
        };
        self.bos.insert(handle, Bo { placement: Placement::Imported { dma, mapping }, rep });
        Ok(rep)
    }

    /// Frees a buffer once every ring this client used has finished its work.
    fn bo_free(&mut self, handle: u32) -> std::result::Result<(), i32> {
        if !self.bos.contains_key(&handle) {
            return Err(libc::ENOENT);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while !self.last_fence.complete(|ring| unsafe { gpud_fence_read(self.adev(), ring) }) {
            if Instant::now() >= deadline {
                // Leave the BO, file offset and DMA mapping installed. Neither
                // this handle nor its physical range may be recycled yet.
                return Err(libc::ETIMEDOUT);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let bo = self.bos.remove(&handle).unwrap();
        self.diagnostic_va.retain(|entry| entry.3 != handle);
        match bo.placement {
            // SAFETY: adev is valid; the range came from gpud_vram_alloc.
            Placement::Vram { offset } => unsafe { gpud_vram_free(self.adev(), offset, bo.rep.size) },
            Placement::Memory { dma } => drop(dma),
            Placement::Imported { dma, mapping } => {
                drop(dma);
                drop(mapping);
            }
            Placement::Gtt { file_offset, dma } => {
                drop(dma);
                #[cfg(target_os="linux")]
                if let Some(f) = &self.bo_file {
                    // SAFETY: returns the pages of a range nobody maps any more.
                    unsafe {
                        libc::fallocate(
                            f.as_raw_fd(),
                            libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                            file_offset as libc::off_t,
                            bo.rep.size as libc::off_t,
                        )
                    };
                }
                self.bo_space.release(file_offset..file_offset + bo.rep.size);
            }
        }
        Ok(())
    }

    fn va(&mut self, req: VaReq) -> std::result::Result<(), i32> {
        let (va, size) = (req.va, req.size);
        if !va.is_multiple_of(PAGE) || !size.is_multiple_of(PAGE) || !req.offset.is_multiple_of(PAGE) {
            return Err(libc::EINVAL);
        }
        // Southern Islands has no high range, so what a client sends there goes to the page tables unchanged.
        let va = if self.shared.device.has_high_va() {
            crate::client_va::table_address(va, size).ok_or(libc::EINVAL)?
        } else {
            va
        };
        // A partially-resident (sparse) range reserves address space with nothing behind it; gpud leaves it
        // unmapped (SI's PRT aperture isn't set up).
        let prt = req.flags & VM_PAGE_PRT != 0;
        let r = match req.operation {
            VA_OP_MAP | VA_OP_REPLACE if prt => {
                // SAFETY: vm is valid.
                unsafe { gpud_vm_unmap(self.vm, va, size) }
            }
            VA_OP_UNMAP | VA_OP_CLEAR => {
                // SAFETY: vm is valid.
                unsafe { gpud_vm_unmap(self.vm, va, size) }
            }
            VA_OP_MAP | VA_OP_REPLACE => {
                let bo = self.bos.get(&req.handle).ok_or(libc::ENOENT)?;
                if req.offset.checked_add(size).is_none_or(|end| end > bo.rep.size) {
                    return Err(libc::EINVAL);
                }
                let mut flags = PTE_VALID;
                if req.flags & VM_PAGE_READABLE != 0 {
                    flags |= PTE_READABLE;
                }
                if req.flags & VM_PAGE_WRITEABLE != 0 {
                    flags |= PTE_WRITEABLE;
                }
                if req.flags & VM_PAGE_EXECUTABLE != 0 {
                    flags |= PTE_EXECUTABLE;
                }
                let addr = match &bo.placement {
                    Placement::Vram { offset } => offset + req.offset,
                    Placement::Gtt { dma, .. } | Placement::Memory { dma } | Placement::Imported { dma, .. } => {
                        flags |= PTE_SYSTEM | PTE_SNOOPED;
                        dma.iova() + req.offset
                    }
                };
                // SAFETY: vm is valid.
                unsafe { gpud_vm_map(self.vm, va, size, addr, flags) }
            }
            _ => return Err(libc::EINVAL),
        };
        if r != 0 { return Err(-r); }
        // Temporary CPU-only address/IB capture for the pre-draw transfer fault
        // in results/native-production-20261109/indite-a6b81dd9/run-1.
        self.diagnostic_va.retain(|&(base, length, _, _)| base + length <= req.va || req.va + size <= base);
        if matches!(req.operation, VA_OP_MAP | VA_OP_REPLACE) && !prt {
            self.diagnostic_va.push((req.va, size, req.offset, req.handle));
            crate::hw::log("info", &format!("VA capture: VMID{} BO{} VA{:#x} size{:#x} offset{:#x}", self.vmid, req.handle, req.va, size, req.offset));
        }
        Ok(())
    }

    fn submit(&mut self, p: &[u8]) -> std::result::Result<u64, i32> {
        let req: SubmitReq = proto::read(p, 0).ok_or(libc::EINVAL)?;
        if !(1..=16).contains(&req.num_ibs)
            || req.num_deps > 16
            || p.len() != 16 + req.num_ibs as usize * 16 + req.num_deps as usize * 8
        {
            return Err(libc::EINVAL);
        }
        let ibs: Vec<GpudIb> = (0..req.num_ibs as usize)
            .map(|i| {
                proto::read::<IbDesc>(p, 16 + i * 16).map(|d| GpudIb { va: d.va, size_dw: d.size_dw, flags: d.flags })
            })
            .collect::<Option<_>>()
            .ok_or(libc::EINVAL)?;
        let deps_at = 16 + req.num_ibs as usize * 16;
        // SAFETY: adev is valid.
        let ring = unsafe { gpud_ring_for(self.adev(), req.ip_type, req.ring) };
        if ring < 0 {
            return Err(-ring);
        }
        for i in 0..req.num_deps as usize {
            let dep: u64 = proto::read(p, deps_at + i * 8).ok_or(libc::EINVAL)?;
            // Work queued earlier on the same ring runs first anyway; other rings are waited for.
            if fence_ring(dep) != ring {
                // SAFETY: adev is valid.
                let result = unsafe { gpud_fence_wait(self.adev(), fence_ring(dep), fence_seq(dep), 500_000_000) };
                if result != 0 {
                    return Err(-result);
                }
            }
        }
        let mut seq = 0;
        if self.diagnostic_submits < 8 {
            self.diagnostic_submits += 1;
            for ib in &ibs {
                let bytes = u64::from(ib.size_dw) * 4;
                let mapped = self.diagnostic_va.iter().rev().find(|&&(base, length, _, _)| ib.va >= base && ib.va.checked_add(bytes).is_some_and(|end| end <= base + length));
                if let Some(&(base, _, offset, handle)) = mapped {
                    if let Some(bo) = self.bos.get(&handle) {
                        let at = offset + ib.va - base;
                        let pointer = match &bo.placement {
                            Placement::Gtt { dma, .. } | Placement::Memory { dma } | Placement::Imported { dma, .. } => Some(dma.as_ptr()),
                            Placement::Vram { .. } => None,
                        };
                        if let Some(pointer) = pointer.filter(|_| at + bytes <= bo.rep.size) {
                            let words: Vec<_> = (0..ib.size_dw.min(96)).map(|word| unsafe {
                                let pointer = pointer.add(at as usize + word as usize * 4);
                                u32::from_le_bytes(std::array::from_fn(|byte| pointer.add(byte).read_volatile()))
                            }).collect();
                            crate::hw::log("info", &format!("IB capture: VMID{} submit{} VA{:#x} BO{}+{:#x} words{} flags{:#x}", self.vmid, self.diagnostic_submits, ib.va, handle, at, ib.size_dw, ib.flags));
                            for (chunk, words) in words.chunks(8).enumerate() {
                                crate::hw::log("info", &format!("IB capture: +{:#x} {}", chunk * 32, words.iter().map(|word| format!("{word:08x}")).collect::<Vec<_>>().join(" ")));
                            }
                        }
                    }
                }
            }
        }
        // SAFETY: adev and vm are valid; ibs has num_ibs entries.
        let r = unsafe { gpud_submit(self.adev(), ring, self.vm, ibs.as_ptr(), ibs.len() as u32, &mut seq) };
        if r != 0 {
            return Err(-r);
        }
        let f = fence(ring, seq);
        self.last_fence.record(ring, seq);
        self.shared.submitted.lock().unwrap().record(ring, seq);
        Ok(f)
    }

    fn close(&mut self) {
        let mut reported = false;
        // Disconnected clients keep their VMID, file mapping and every BO until
        // all last uses finish. The bounded VMID pool bounds quarantined clients.
        // A hung device requires explicit detach/reset; closing the socket alone
        // never licenses reuse of memory still reachable by the GPU.
        loop {
            let shared = self.shared.clone();
            let _access = shared.accepting.read().unwrap();
            if self.last_fence.complete(|ring| unsafe { gpud_fence_read(self.adev(), ring) }) {
                let handles: Vec<_> = self.bos.keys().copied().collect();
                for handle in handles {
                    self.bo_free(handle).expect("completed fences cannot fail retirement");
                }
                #[cfg(target_os="linux")]
                if !self.bo_map.is_null() {
                    unsafe { libc::munmap(self.bo_map.cast::<c_void>(), bo_file_size() as usize) };
                    self.bo_map = std::ptr::null_mut();
                }
                unsafe { gpud_vm_destroy(self.vm) };
                self.vm = std::ptr::null_mut();
                return;
            }
            if !reported {
                crate::hw::log(
                    "warning",
                    &format!("VMID {} disconnected with GPU work pending: backing quarantined", self.vmid),
                );
                reported = true;
            }
            drop(_access);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
