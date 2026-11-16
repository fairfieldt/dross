//! The modem's cold start, in this process: Linux v6.12 `qcom_q6v5_mss.c` as `qcom_mss::startup` runs it, over
//! the kernel's SecureFirmware session (TrustZone assignments, clocks, reset; `dross_abi::secure_firmware`) and the
//! modem's own register pages, SMEM window and interrupts, which the session and the IPC grant hand out.
//!
//! The order is the kernel's former `qcom_mss_session` one: proxy and reset clocks; the remote's SMP2P baseline;
//! reset held while our SMP2P item is published; active clocks; MBA's round trip; then the startup state machine
//! (MBA, metadata, MPSS segments, authentication) until the modem reports ready.
use crate::files::Firmware;
use dross_abi::{secure_firmware as sf, vm};
use dross_rt::{
    Handle,
    deadline::Duration,
    println, sys,
    thread,
};
use qcom_ipc::{
    smem::{Item, Partition},
    smp2p::{INBOUND_ITEM, ITEM_BYTES, OUTBOUND_ITEM, Receiver},
    smp2p_host::Host,
    window::{self, Doorbell, Mapped, Segment},
};
use qcom_mss::{
    self as mss,
    assign::{Assignment, Kind, Owners, Range},
    startup::{self, Block, Event, Power, Progress, Startup},
};

/// SMP2P to the modem rings bit 14; GLINK rings 12.
pub const SMP2P_BIT: u64 = 14;
pub const GLINK_BIT: u64 = 12;
/// The session's epoch. One modem run per boot, so one epoch.
pub const EPOCH: u64 = 1;
const WATCHDOG_BIT: u64 = 1;
/// Start-up that hasn't reached ready by then has failed.
const START_LIMIT_NS: u64 = 60_000_000_000;
const STAGE_CHUNK: usize = 1 << 20;
const ZERO_CHUNK: u64 = 16 << 20;

/// One bit of the APCS IPC register, rung by the kernel (QCOM_IPC RING).
#[derive(Clone, Copy)]
pub struct Bell {
    pub ipc: Handle,
    pub bit: u64,
}
impl Doorbell for Bell {
    fn ring(&mut self) -> qcom_ipc::Result<()> {
        sys::qcom_ipc(self.ipc, sf::ipc::RING, self.bit).map(|_| ()).map_err(|_| qcom_ipc::Error::Uncertain)
    }
}

/// SMEM as the IPC grant gives it: header and table read-only, the pair partition writable. The three Memory
/// handles stay with the process (they go in the handoff).
pub struct Smem {
    pub window: Mapped,
    pub part: Partition,
    pub memories: [Handle; 3],
}

pub fn map_smem(ipc: Handle) -> Result<Smem, &'static str> {
    let parts = [
        (sf::ipc::HEADER, sf::ipc::HEADER_OFFSET, 4096u64, false),
        (sf::ipc::TABLE, sf::ipc::TABLE_OFFSET, 4096, false),
        (sf::ipc::PAIR, sf::ipc::PAIR_OFFSET, sf::ipc::PAIR_BYTES, true),
    ];
    let mut memories = [Handle(0); 3];
    let mut segments = [Segment { offset: 0, len: 0, at: core::ptr::null_mut(), writable: false }; 3];
    for (i, (part, offset, bytes, writable)) in parts.into_iter().enumerate() {
        let memory = Handle(sys::qcom_ipc(ipc, sf::ipc::WINDOW, part).map_err(|_| "SMEM window refused")? as u32);
        let flags = vm::READ | if writable { vm::WRITE } else { 0 };
        let at = sys::vm_map(memory, 0, bytes, 0, flags).map_err(|_| "SMEM window not mapped")?;
        memories[i] = memory;
        segments[i] = Segment { offset: offset as usize, len: bytes as usize, at: at as *mut u8, writable };
    }
    // SAFETY: each segment is the mapping just made of that SMEM range, kept for the life of the process.
    let window = unsafe { Mapped::new(&segments) }.map_err(|_| "SMEM window shape")?;
    let part = window::partition(&window, 1).map_err(|_| "SMEM table unread")?.ok_or("no modem partition")?;
    Ok(Smem { window, part, memories })
}

/// One of the modem's register pages, mapped.
fn registers(session: Handle, block: u64) -> Result<(Handle, *mut u32), &'static str> {
    let memory = Handle(sys::secure_firmware(session, sf::REGISTERS, block, 0, 0, 0).map_err(|_| "register page refused")? as u32);
    let at = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).map_err(|_| "register page not mapped")?;
    Ok((memory, at as *mut u32))
}

fn fence() {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: a barrier instruction.
    unsafe {
        core::arch::asm!("dsb sy", options(nostack, preserves_flags))
    }
}

/// `qcom_mss::startup`'s effects, done through the session and the register pages. Kept for the life of the
/// modem: after start-up the link uses its SMP2P edge and watchdog to see that the modem is alive.
pub struct Backend {
    pub session: Handle,
    /// The MSS power lease. The kernel's session keeps its own reference; with leases that follow their handle
    /// (phone/lease-handles) this handle is how the lease reaches the next run, so the handoff carries it.
    pub lease: Handle,
    /// The QDSP6 and RMB pages, mapped during start-up only (a run that took the modem over has none).
    qdsp: *mut u32,
    rmb: *mut u32,
    pub pages: [Handle; 2],
    pub smem: Smem,
    pub host: Host,
    pub receiver: Receiver,
    pub bell: Bell,
    /// The watchdog interrupt's notification, its binding and the resource it came from.
    pub watchdog: [Handle; 3],
    watchdog_seen: bool,
    pub handover: bool,
    pub proxy_released: bool,
}
// SAFETY: the pages are this process's mappings for its life; every access is volatile.
unsafe impl Send for Backend {}

fn st(e: dross_rt::Error) -> mss::Error {
    println!("modemd: start-up call refused {e:?}");
    mss::Error::Backend
}

impl Backend {
    fn page(&self, block: Block, offset: u32, write: bool) -> mss::Result<*mut u32> {
        // The offsets the startup sequence uses, as the kernel's register owner admitted them.
        let ok = match block {
            Block::Qdsp => matches!(offset, 0x3c | 0x400 | 0x404),
            Block::Rmb if write => matches!(offset, 0 | 8 | 16 | 20 | 24),
            Block::Rmb => matches!(offset, 0 | 4 | 8 | 12 | 16 | 20 | 24 | 64),
        };
        if !ok {
            return Err(mss::Error::Range);
        }
        let base = if block == Block::Qdsp { self.qdsp } else { self.rmb };
        if base.is_null() {
            return Err(mss::Error::State);
        }
        // SAFETY: inside the mapped 4 KiB page (offsets above).
        Ok(unsafe { base.add(offset as usize / 4) })
    }
    /// Whether the modem's watchdog has fired. Sticky: it never goes quiet again in this run.
    pub fn watchdog_fired(&mut self) -> bool {
        if !self.watchdog_seen {
            if let Ok(bits) = sys::notify_wait(self.watchdog[0], 0) {
                self.watchdog_seen = bits & WATCHDOG_BIT != 0;
            }
        }
        self.watchdog_seen
    }
    /// One SMP2P observation, answered.
    pub fn observe(&mut self) -> mss::Result<qcom_ipc::smp2p::Effects> {
        Ok(self.host.observe(&mut self.smem.window, self.smem.part, &mut self.bell, &mut self.receiver)?)
    }
    /// The modem's crash text, for the console, if it is in the pair partition.
    pub fn crash_reason(&self) -> Option<alloc::vec::Vec<u8>> {
        window::crash_reason(&self.smem.window, self.smem.part, 160).ok().flatten()
    }
}

impl startup::Backend for Backend {
    fn power(&mut self, operation: Power, epoch: u64) -> mss::Result<()> {
        if epoch != EPOCH || operation != Power::ReleaseProxyAfterHandover {
            return Err(mss::Error::State);
        }
        sys::secure_firmware(self.session, sf::POWER, sf::RELEASE_PROXY, 0, 0, 0).map_err(st)?;
        self.proxy_released = true;
        Ok(())
    }
    fn read(&mut self, block: Block, offset: u32) -> mss::Result<u32> {
        let p = self.page(block, offset, false)?;
        // SAFETY: a mapped device register (page above).
        Ok(unsafe { p.read_volatile() })
    }
    fn write(&mut self, block: Block, offset: u32, value: u32) -> mss::Result<()> {
        let p = self.page(block, offset, true)?;
        // SAFETY: as in `read`.
        unsafe { p.write_volatile(value) };
        fence();
        Ok(())
    }
    fn stage_mba(&mut self, bytes: &[u8]) -> mss::Result<()> {
        sys::secure_firmware(self.session, sf::STAGE, sf::REGION_MBA, bytes.as_ptr() as u64, bytes.len() as u64, 0)
            .map_err(st)?;
        Ok(())
    }
    fn stage_metadata(&mut self, _: Range, bytes: &[u8]) -> mss::Result<()> {
        sys::secure_firmware(self.session, sf::STAGE, sf::REGION_METADATA, bytes.as_ptr() as u64, bytes.len() as u64, 0)
            .map_err(st)?;
        Ok(())
    }
    fn stage_segment(&mut self, s: &qcom_mdt::Segment) -> mss::Result<()> {
        let base = s.destination.checked_sub(mss::MPSS_BASE).ok_or(mss::Error::Range)?;
        for (i, chunk) in s.data.chunks(STAGE_CHUNK).enumerate() {
            let at = base + (i * STAGE_CHUNK) as u64;
            sys::secure_firmware(self.session, sf::STAGE, sf::REGION_MPSS, chunk.as_ptr() as u64, chunk.len() as u64, at)
                .map_err(st)?;
        }
        let mut at = base + s.data.len() as u64;
        let end = base.checked_add(s.memory_size).ok_or(mss::Error::Overflow)?;
        while at < end {
            let n = (end - at).min(ZERO_CHUNK);
            sys::secure_firmware(self.session, sf::ZERO, sf::REGION_MPSS, n, at, 0).map_err(st)?;
            at += n;
        }
        Ok(())
    }
    fn assign(&mut self, plan: &Assignment) -> mss::Result<()> {
        let region = match plan.range.kind {
            Kind::Mba => sf::REGION_MBA,
            Kind::Mpss => sf::REGION_MPSS,
            Kind::Metadata => sf::REGION_METADATA,
            Kind::WlanMsa => return Err(mss::Error::State),
        };
        let to = match plan.to {
            Owners::Hlos => sf::OWNER_HLOS,
            Owners::Q6 => sf::OWNER_REMOTE,
            Owners::Shared => sf::OWNER_SHARED,
            _ => return Err(mss::Error::State),
        };
        sys::secure_firmware(self.session, sf::ASSIGN, region, to, 0, 0).map_err(st)?;
        Ok(())
    }
    fn events(&mut self, epoch: u64) -> mss::Result<[Option<Event>; 5]> {
        if epoch != EPOCH {
            return Err(mss::Error::Epoch);
        }
        if self.watchdog_fired() {
            return Ok([Some(Event::Watchdog), None, None, None, None]);
        }
        let effects = self.observe()?;
        if effects.restart {
            return Err(mss::Error::Uncertain);
        }
        if effects.rising & 4 != 0 {
            self.handover = true;
        }
        Ok(effects.events())
    }
}

impl Backend {
    /// A modem an earlier run of this service started: its session, SMEM, SMP2P edge and the watchdog
    /// (bound again here), as `handoff` carries them.
    #[allow(clippy::too_many_arguments)]
    pub fn resumed(
        session: Handle,
        lease: Handle,
        smem: Smem,
        host: Host,
        receiver: Receiver,
        ipc: Handle,
        watchdog_irq: Handle,
        handover: bool,
        proxy_released: bool,
    ) -> Result<Self, &'static str> {
        let notification = sys::notify_create().map_err(|_| "notification")?;
        let binding = bind_retrying(watchdog_irq, mss::WATCHDOG_INTID, notification, WATCHDOG_BIT)?;
        Ok(Self {
            session,
            lease,
            qdsp: core::ptr::null_mut(),
            rmb: core::ptr::null_mut(),
            pages: [Handle(0); 2],
            smem,
            host,
            receiver,
            bell: Bell { ipc, bit: SMP2P_BIT },
            watchdog: [notification, binding, watchdog_irq],
            watchdog_seen: false,
            handover,
            proxy_released,
        })
    }
}

/// An interrupt the last run held is free once that run has exited; init starts this run after it has, but the
/// kernel lets the binding go when the last handle closes, which may lag a little.
pub fn bind_retrying(resource: Handle, intid: u32, notification: Handle, bits: u64) -> Result<Handle, &'static str> {
    let until = sys::clock().saturating_add(2_000_000_000);
    loop {
        match sys::irq_bind(resource, intid, notification, bits, 0) {
            Ok(h) => return Ok(h),
            Err(dross_rt::Error::Busy) if sys::clock() < until => thread::sleep(Duration::from_nanos(10_000_000)),
            Err(e) => {
                println!("modemd: interrupt {intid} not bound {e:?}");
                return Err("interrupt bind");
            }
        }
    }
}

fn step(session: Handle, op: u64, a: u64, what: &'static str) -> Result<(), &'static str> {
    sys::secure_firmware(session, op, a, 0, 0, 0).map(|_| ()).map_err(|e| {
        println!("modemd: {what} refused {e:?}");
        what
    })
}

/// Boot the modem. `power`, `firmware` and `ipc` are the grants; `files` the firmware the files provider sent.
/// After a failure past the first TrustZone call the session (and whatever the modem was given) stays the kernel's
/// until the device restarts; this process just reports it.
pub fn start(power: Handle, firmware: Handle, ipc: Handle, files: &Firmware) -> Result<Backend, &'static str> {
    let began = sys::clock();
    let mba = mss::immutable::mba(files.mba()).map_err(|_| "MBA image")?;
    let image = mss::immutable::modem(files.bundle()).map_err(|_| "modem bundle")?.firmware(mba).map_err(|_| "modem image")?;
    let metadata_bytes = image.metadata_allocation_bytes();
    // The session keeps the kernel's side of the lease; this handle goes in the handoff (see `Backend::lease`).
    let lease = sys::platform_power_acquire(power).map_err(|e| {
        println!("modemd: MSS power refused {e:?}");
        "MSS power"
    })?;
    let session = Handle(sys::secure_firmware(firmware, sf::OPEN, metadata_bytes, 0, 0, 0).map_err(|e| {
        println!("modemd: session refused {e:?}");
        "session"
    })? as u32);
    step(session, sf::POWER, sf::PROXY_CLOCKS, "proxy clocks")?;
    step(session, sf::POWER, sf::RESET_CLOCKS, "reset clocks")?;
    let mut smem = map_smem(ipc)?;
    let (qdsp_page, qdsp) = registers(session, sf::QDSP6)?;
    let (rmb_page, rmb) = registers(session, sf::RMB)?;
    let irq = Handle(sys::secure_firmware(session, sf::INTERRUPT, 0, 0, 0, 0).map_err(|_| "watchdog grant")? as u32);
    let notification = sys::notify_create().map_err(|_| "notification")?;
    let binding = sys::irq_bind(irq, mss::WATCHDOG_INTID, notification, WATCHDOG_BIT, 0).map_err(|_| "watchdog bind")?;
    let baseline = Host::baseline(&smem.window, smem.part, INBOUND_ITEM, EPOCH).map_err(|_| "SMP2P baseline")?;
    // SAFETY: the baseline was read before this run's reset of the modem, and the session holds the modem.
    let receiver = unsafe { Receiver::before_boot(EPOCH, baseline) }.map_err(|_| "SMP2P receiver")?;
    step(session, sf::RESET, sf::ASSERT, "reset")?;
    let mut bell = Bell { ipc, bit: SMP2P_BIT };
    // With the modem held in reset: our item, published fresh.
    let out = sys::qcom_ipc(ipc, sf::ipc::ALLOCATE, u64::from(OUTBOUND_ITEM)).map_err(|_| "SMP2P item")? as usize;
    let out = Item { offset: out, size: ITEM_BYTES, cached: false };
    let mut host = Host::new(&smem.window, out, INBOUND_ITEM, EPOCH).map_err(|_| "SMP2P item shape")?;
    host.initialize(&mut smem.window, &mut bell).map_err(|_| "SMP2P publish")?;
    step(session, sf::RESET, sf::RELEASE, "reset release")?;
    step(session, sf::POWER, sf::ACTIVE_CLOCKS, "active clocks")?;
    step(session, sf::CONFIRM, 0, "MBA confirm")?;
    let base = sys::secure_firmware(session, sf::ADDRESS, sf::REGION_METADATA, 0, 0, 0).map_err(|_| "metadata address")?;
    // SAFETY: the session's private uncached metadata buffer, as the kernel made and reports it.
    let range = unsafe { Range::private_metadata(base, metadata_bytes) }.map_err(|_| "metadata range")?;
    // A view kept here, for the crash text should start-up fail.
    let (view, part) = (smem.window.clone(), smem.part);
    let backend = Backend {
        session,
        lease,
        qdsp,
        rmb,
        pages: [qdsp_page, rmb_page],
        smem,
        host,
        receiver,
        bell,
        watchdog: [notification, binding, irq],
        watchdog_seen: false,
        handover: false,
        proxy_released: false,
    };
    // SAFETY: the preamble (clocks, reset with our SMP2P item published, MBA confirmed) ran above, once.
    let mut startup = unsafe { Startup::from_prepared_epoch(backend, image, range, EPOCH) }.map_err(|_| "start-up")?;
    let mut reported = None;
    loop {
        if sys::clock().saturating_sub(began) > START_LIMIT_NS {
            startup.quarantine_external();
            return Err("start-up did not finish");
        }
        if let Err(e) = startup.service_events() {
            println!("modemd: events failed phase={:?} {e:?}", startup.phase());
            return Err("modem events");
        }
        let phase = startup.phase();
        if reported != Some(phase) {
            println!("modemd: phase {phase:?}");
            reported = Some(phase);
        }
        match startup.step(sys::clock() / 1000) {
            Progress::Running => break,
            Progress::Quarantined(e) => {
                println!("modemd: start-up failed phase={phase:?} {e:?}");
                if let Ok(Some(text)) = window::crash_reason(&view, part, 160) {
                    println!("modemd: modem fatal: {}", printable(&text));
                }
                return Err("start-up failed");
            }
            Progress::Waiting { wake_at_us } => {
                let now = sys::clock() / 1000;
                thread::sleep(Duration::from_nanos(wake_at_us.saturating_sub(now).clamp(50, 5_000) * 1000));
            }
            Progress::Advanced(_) => {}
        }
    }
    startup.complete_running().map_err(|_| "running")?;
    println!("modemd: modem running in {} ms", (sys::clock() - began) / 1_000_000);
    let mut backend = startup.into_backend().map_err(|_| "running backend")?;
    // The register pages were for start-up only.
    for page in core::mem::replace(&mut backend.pages, [Handle(0); 2]) {
        let _ = sys::close(page);
    }
    backend.qdsp = core::ptr::null_mut();
    backend.rmb = core::ptr::null_mut();
    Ok(backend)
}

/// The console's text for a crash reason: printable ASCII, the rest as dots.
pub fn printable(bytes: &[u8]) -> alloc::string::String {
    bytes.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' }).collect()
}
