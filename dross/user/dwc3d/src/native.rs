//! The driver on dross. The kernel's USB power profile (7) puts the block in power, clocked and out of reset; this process then
//! holds the controller, wrapper and PHY pages and a private Apps SMMU bank for stream 0x740, with its DMA memory Normal
//! non-cacheable. The bank sits beside the Apps/UFS domain, which ufsd installs (`%ufs-domain=ufsd` names it for the
//! log): the kernel refuses the bank until then, so it is asked for again for up to UFS_DOMAIN_WAIT_MS (`usb_bank`).
//! This process touches nothing of UFS.
//!
//! With no `ethernet` channel it is the console: an ACM serial port carrying the kernel log, until the boot clock reaches
//! `usb-until-ms`, then it takes itself off the bus and exits. Every step names itself on the screen before it runs, and a
//! failure names the step.
use crate::console::{Console, Restart, Source, diagnostic_line, kmsg_line};
use core::sync::atomic::{AtomicBool, Ordering};
use crate::descriptors::{Class, Identity, Macs};
use crate::gadget::Driver;
use crate::oeth::{Channel, ChannelError, Front};
use crate::qcom::{self, PhyTable};
use crate::{Bus, Error, layout};
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use dross_rt::abi::vm;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{DmaBuffer, DmaSpace};
use dross_rt::service::{Reader, Service, Writer};
use dross_rt::{Handle, io, println, sys};

const CHANNEL_BIT: u64 = 1;
/// How often the event buffer is looked at, until there's an interrupt to wait on.
const POLL_MS: u64 = 1;
/// Restarts in a row before the supervisor should try instead.
const RESTARTS: u32 = 3;
/// After the deadline, how long the host gets to read what is queued before the device leaves the bus.
const DRAIN_MS: u64 = 300;
/// The latest the console may run: the probe watchdog barks 15 s after it is armed, which is after the boot clock starts.
const UNTIL_MS_MAX: u64 = 13_000;
/// With a USB session the kernel feeds the watchdog until the span ends, counted from the first step; the last pet can come
/// up to about 2 s before then, and the bark 15 s after it. Stopping 11 s after the span leaves the rest for the drain,
/// leaving the bus and init's reboot.
const SESSION_TAIL_MS: u64 = 11_000;
/// How often the session step runs: a pet needs 2 s since the last one, and a step must start with 2 s left.
const STEP_MS: u64 = 500;

/// A power lease, asked for again for up to 3 s while the coordinator or the boot guard is at another holder's turn
/// (Busy, ShouldWait): a session has several programs acquiring as it starts.
fn acquire(power: Handle) -> Result<Handle, dross_rt::Error> {
    let give_up = sys::after_ms(3000);
    loop {
        match sys::platform_power_acquire(power) {
            Err(dross_rt::Error::Busy | dross_rt::Error::ShouldWait) if sys::clock() < give_up => {
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

struct Region {
    base: u64,
    length: u64,
}

impl Region {
    /// Maps a block the kernel granted as `resource/NAME`, which needn't start on a page: the wrapper's registers don't.
    fn map(boot: &Bootstrap, resource: &str, physical: u64, length: u64) -> Result<Region, Error> {
        let granted = boot.handle(resource).ok_or(Error::Power("register grant"))?;
        let page = physical & !0xfff;
        let bytes = (physical + length).next_multiple_of(4096) - page;
        let memory = sys::mem_physical(granted, page, bytes).map_err(|_| Error::Power("register grant"))?;
        let mapped = sys::vm_map(memory, 0, bytes, 0, vm::READ | vm::WRITE).map_err(|_| Error::Power("register mapping"))?;
        Ok(Region { base: mapped + (physical - page), length })
    }
}

impl Bus for Region {
    fn read(&mut self, offset: u32) -> u32 {
        assert!((offset as u64) + 4 <= self.length && offset % 4 == 0);
        io::device_fence();
        // SAFETY: inside this mapping of the block's registers, aligned.
        let value = unsafe { ((self.base + offset as u64) as *const u32).read_volatile() };
        io::device_fence();
        value
    }
    fn write(&mut self, offset: u32, value: u32) {
        assert!((offset as u64) + 4 <= self.length && offset % 4 == 0);
        io::device_fence();
        // SAFETY: as in `read`.
        unsafe { ((self.base + offset as u64) as *mut u32).write_volatile(value) };
        io::device_fence();
    }
    fn now_us(&mut self) -> u64 {
        sys::clock() / 1000
    }
    fn delay_us(&mut self, us: u32) {
        let end = sys::clock().saturating_add(us as u64 * 1000);
        while sys::clock() < end {
            core::hint::spin_loop();
        }
    }
}

/// The kernel's Normal non-cacheable memory, mapped for the controller in its SMMU bank. The CPU keeps no cached copy, so a
/// flush or invalidate is only the ordering barrier between CPU accesses and the controller's.
struct NcDma(DmaBuffer);

impl DmaMemory for NcDma {
    fn device_address(&self) -> u64 {
        self.0.iova
    }
    fn len(&self) -> usize {
        self.0.len
    }
    fn read(&self, offset: usize, bytes: &mut [u8]) {
        assert!(offset + bytes.len() <= self.0.len);
        for (index, byte) in bytes.iter_mut().enumerate() {
            // SAFETY: inside the buffer; volatile, as the controller writes it.
            *byte = unsafe { ((self.0.ptr + (offset + index) as u64) as *const u8).read_volatile() };
        }
    }
    fn write(&self, offset: usize, bytes: &[u8]) {
        assert!(offset + bytes.len() <= self.0.len);
        for (index, byte) in bytes.iter().enumerate() {
            // SAFETY: as in `read`.
            unsafe { ((self.0.ptr + (offset + index) as u64) as *mut u8).write_volatile(*byte) };
        }
    }
    fn flush(&self, _offset: usize, _length: usize) {
        io::device_fence();
    }
    fn invalidate(&self, _offset: usize, _length: usize) {
        io::device_fence();
    }
}

struct Endpoint(Handle);

impl Channel for Endpoint {
    fn send(&mut self, packet: &[u8]) -> Result<(), ChannelError> {
        match sys::channel_write(self.0, packet, &[]) {
            Ok(()) => Ok(()),
            Err(dross_rt::Error::ShouldWait) => Err(ChannelError::Full),
            Err(_) => Err(ChannelError::Closed),
        }
    }
    fn receive(&mut self, packet: &mut [u8]) -> Result<Option<usize>, ChannelError> {
        match sys::channel_read(self.0, packet, &mut [], 0) {
            Ok((length, _)) => Ok(Some(length)),
            Err(dross_rt::Error::TimedOut | dross_rt::Error::ShouldWait) => Ok(None),
            Err(_) => Err(ChannelError::Closed),
        }
    }
}

/// The kernel log, oldest record kept first.
struct KernelLog {
    system: Handle,
    cursor: u64,
    record: Vec<u8>,
    legacy: bool,
}

impl Source for KernelLog {
    fn next(&mut self, out: &mut Vec<u8>) -> bool {
        if !self.legacy {
            match sys::log_read_record(self.system, &mut self.cursor, &mut self.record) {
                Ok(record) => {
                    diagnostic_line(record.header.monotonic_us, record.text, out);
                    return true;
                }
                Err(dross_rt::Error::BadSyscall) => self.legacy = true,
                Err(_) => return false,
            }
        }
        match sys::log_read_kmsg(self.system, &mut self.cursor, &mut self.record) {
            Ok(record) => {
                kmsg_line(record, out);
                true
            }
            Err(_) => false,
        }
    }
}

fn milliseconds() -> u64 {
    sys::clock() / 1_000_000
}

/// Names the step, runs it, and on failure says which step and why.
fn step<T>(name: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.inspect_err(|error| println!("usb: FAIL at {name}: {error:?}"))
}

fn required(boot: &Bootstrap, name: &'static str) -> Result<Handle, Error> {
    boot.handle(name).ok_or(Error::Power(name))
}

/// How long a first run's USB bank waits for the Apps/UFS domain ufsd installs.
const UFS_DOMAIN_WAIT_MS: u64 = 30_000;
/// How long a restarted run asks for the bank its previous run had: the kernel passes it on once the old process is
/// gone and the core reads halted (smmu.rs `take_over`).
const BANK_BACK_MS: u64 = 10_000;
/// How long a restarted run gives a host that was there before to configure it again before it calls the run failed.
const HOST_BACK_MS: u64 = 30_000;

/// This run as an init service (DRIVER-RESTART.md). A stop request takes the device off the bus and hands the next run
/// where the console's log had reached and whether a host had configured the device. The kernel keeps the USB bank, and
/// passes it to the next run once this process is gone and the core reads halted.
pub struct Run {
    service: Service,
    /// Started again by init in this boot, after a stop, a crash or a shipped build.
    pub restarted: bool,
    /// The previous run's handoff: the next kernel log record for the console, and whether a host had configured it.
    cursor: u64,
    host_before: bool,
}

impl Run {
    pub fn from(boot: &Bootstrap) -> Run {
        let mut service = Service::from(boot);
        let restarted = service.supervised() && service.start() > 1;
        let (mut cursor, mut host_before) = (0, false);
        if let Some(handoff) = service.handoff() {
            let mut reader = Reader::new(&handoff);
            if let (Some(at), Some(host)) = (reader.u64(), reader.u64()) {
                (cursor, host_before) = (at, host == 1);
            }
        }
        if restarted {
            println!("usb: run {}; console from log record {cursor}, host before {}", service.start(), host_before as u8);
        }
        Run { service, restarted, cursor, host_before }
    }
    pub fn stop_requested(&self) -> bool {
        self.service.stop_requested()
    }
}

/// Set once a run has stopped because init asked: it then says nothing on `done`.
static STOPPED: AtomicBool = AtomicBool::new(false);
pub fn stopped_for_init() -> bool {
    STOPPED.load(Ordering::Acquire)
}

/// The USB bank, which the kernel refuses (Busy) until the Apps/UFS domain it sits beside is installed by ufsd, and on a
/// restarted run until the kernel has the previous run's bank back. Asked for again until then, for up to
/// UFS_DOMAIN_WAIT_MS on a first run (ufsd takes the domain first thing, but may be restarting) or BANK_BACK_MS after.
fn usb_bank(boot: &Bootstrap, dma: Handle, group: u64, restarted: bool) -> Result<DmaSpace, Error> {
    let bank = || DmaSpace::platform(dma, group, 4096);
    let started = milliseconds();
    let limit = if restarted { BANK_BACK_MS } else { UFS_DOMAIN_WAIT_MS };
    let owner = boot.value("ufs-domain").unwrap_or("its owner");
    let mut said = 0;
    loop {
        match bank() {
            Ok(space) => {
                if milliseconds() - started >= 50 {
                    println!("usb: SMMU bank after {} ms", milliseconds() - started);
                }
                return Ok(space);
            }
            Err(dross_rt::Error::Busy) if milliseconds() - started < limit => {
                let waited = (milliseconds() - started) / 5000;
                if waited > said {
                    said = waited;
                    println!("usb: SMMU bank waits for the Apps/UFS domain {owner} installs ({} s so far)", waited * 5);
                }
                dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
            }
            Err(_) => return Err(Error::Power("USB SMMU bank")),
        }
    }
}

/// Everything up to Run/Stop: leases, SMMU bank, memory, wrapper, attach and PHY.
fn bring_up(boot: &Bootstrap, identity: Identity, restarted: bool) -> Result<Driver<Region, NcDma>, Error> {
    let table = step(
        "PHY sequence",
        boot.value("qcom-usb-phy-seq").and_then(PhyTable::parse).ok_or(Error::Power("qcom-usb-phy-seq")),
    )?;
    let power = step("USB grants", required(boot, "resource/qcom-usb-power"))?;
    let usb_dma = step("USB grants", required(boot, "resource/qcom-usb-dma"))?;
    let group = step("USB grants", boot.value_u64("qcom-usb-dma-group").ok_or(Error::Power("qcom-usb-dma-group")))?;
    println!("usb: power");
    let _lease = step("USB power", acquire(power).map_err(|_| Error::Power("USB power")))?;
    println!("usb: map");
    let mut qscratch = step("map", Region::map(boot, "resource/qcom-usb-qscratch", qcom::QSCRATCH_BASE, qcom::QSCRATCH_BYTES))?;
    let mut phy = step("map", Region::map(boot, "resource/qcom-usb-phy", qcom::QUSB2_BASE, qcom::QUSB2_BYTES))?;
    let mut core = step("map", Region::map(boot, "resource/qcom-usb-core", qcom::CORE_BASE, qcom::CORE_BYTES))?;
    // The kernel installs the bank only for a halted core; say what it will find.
    let (id, dsts) = (core.read(crate::regs::GSNPSID), core.read(crate::regs::DSTS));
    println!("usb: core id={id:08x} dsts={dsts:08x}; SMMU bank");
    if restarted {
        // As the previous run left it: after a stop, halted with its events off; after a crash, perhaps still running.
        let halted = crate::controller::stop_core(&mut core);
        println!("usb: core as the last run left it stopped; halted={} dsts={:08x}", halted as u8, core.read(crate::regs::DSTS));
    }
    let mut space = step("USB SMMU bank", usb_bank(boot, usb_dma, group, restarted))?;
    let buffer = step("DMA memory", space.alloc_noncached(layout::BYTES).map_err(|_| Error::Power("DMA memory")))?;
    // The space keeps the domain; the controller's memory lives as long as this process.
    core::mem::forget(space);
    let dma = NcDma(buffer);
    println!("usb: wrapper, attach");
    qcom::wrapper_up(&mut qscratch);
    let mut driver = step("attach", Driver::attach(core, dma, identity))?;
    let pll = step("PHY", qcom::phy_up(&mut phy, &table))?;
    let (dsts, id) = driver.core_status();
    println!("usb: lease ok id={id:08x} dsts={dsts:08x} pll={pll:x} tune1={:02x}", table.tune1().unwrap_or(0));
    Ok(driver)
}

/// The console when given `resource/system`, the network when given an `ethernet` channel, both in one composite device
/// when given both.
/// Ok with the restart the host asked for, if it asked for one.
pub fn run(boot: &Bootstrap, this: &Run) -> Result<Option<Restart>, Error> {
    let system = boot.handle("resource/system");
    let ethernet = boot.handle("ethernet");
    // Each phone's own pair of addresses, from its serial number: two phones on one host must differ.
    let macs = Macs::for_machine(boot.value("usb-serial"));
    let identity = match (system, ethernet) {
        (Some(_), Some(_)) => Identity::console_and_network(macs),
        (Some(_), None) => Identity::console(macs),
        (None, Some(_)) => Identity::new(macs),
        (None, None) => return step("grants", Err(Error::Power("resource/system or ethernet"))),
    }
    .with_serial(boot.value("usb-serial"));
    // A console stops at usb-until-ms; the network alone runs until netd closes its channel.
    // `usb-stay` 1 is a phone in normal use (the kernel feeds its own watchdog): the device stays on the bus for
    // as long as the phone is up, whether or not a host is there, and comes back when one is plugged in again.
    let stay = boot.value_u64("usb-stay") == Some(1);
    let requested = system.filter(|_| !stay).map(|_| boot.value_u64("usb-until-ms").unwrap_or(UNTIL_MS_MAX));
    let session_ms = boot.value_u64("usb-session-ms").filter(|_| !stay);
    // Until the kernel has taken a first session step, the boot's own 13 s is all there is.
    let mut until = requested.map(|ms| ms.min(UNTIL_MS_MAX));
    println!("usb: console={} network={} until {:?} ms", system.is_some() as u8, ethernet.is_some() as u8, until);
    let mut driver = bring_up(boot, identity, this.restarted)?;
    // An ordinary record fits 16 KiB, including the longest program line.
    let mut log = system.map(|system| KernelLog {
        system, cursor: this.cursor, record: alloc::vec![0; 16 << 10], legacy: false,
    });
    let mut console = Console::new();
    let wake = sys::notify_create().map_err(|_| Error::Power("notification"))?;
    step("run", driver.start())?;
    let mut network = match ethernet {
        Some(handle) => {
            let mut channel = Endpoint(handle);
            let front = step("netd", Front::start(&mut channel, macs.device))?;
            sys::channel_bind(handle, wake, CHANNEL_BIT).map_err(|_| Error::ChannelClosed)?;
            Some((front, channel))
        }
        None => None,
    };
    let started = milliseconds();
    println!("usb: running at {started} ms as {:02x?}, host {:02x?}", macs.device, macs.host);
    let (mut configured, mut opened, mut linked) = (false, false, false);
    // Session steps: None until the first answer, then whether the kernel admits them.
    let (mut session, mut next_step, mut live_steps, mut steps, mut next_report) = (None, 0, 0u64, 0u64, 10_000);
    let mut restarts = 0;
    let mut stopping = false;
    let result = loop {
        if until.is_some_and(|until| milliseconds() >= until) {
            break Ok(());
        }
        if this.stop_requested() {
            stopping = true;
            break Ok(());
        }
        // The lifeline: a run that replaced one a host had configured, and that no host configures again, has failed,
        // and init restarts the phone (main.rs), which brings back the image's own build.
        if this.restarted && this.host_before && !configured && milliseconds() - started >= HOST_BACK_MS {
            println!("usb: no host configured this run in {} s, though one had the previous run", HOST_BACK_MS / 1000);
            break Err(Error::Run);
        }
        // A phone in normal use restarts when the host on the cable asks: the console closes as at a deadline, and
        // init, which waits on `done`, restarts the machine.
        if stay && let Some(restart) = console.restart {
            println!("usb: the host asked for a restart ({restart:?})");
            break Ok(());
        }
        let moved = driver.poll().and_then(|events| {
            let mut moved = events;
            if let Some(log) = log.as_mut() {
                moved |= console.poll(&mut driver, log);
            }
            if let Some((front, channel)) = network.as_mut() {
                moved |= front.poll(&mut driver, channel)?;
            }
            Ok(moved)
        });
        if session_ms.is_some() && session != Some(false) && milliseconds() >= next_step {
            next_step = milliseconds() + STEP_MS;
            match sys::usb_session_step() {
                Ok((live, _)) => {
                    steps += 1;
                    live_steps += live as u64;
                    if session.is_none() {
                        session = Some(true);
                        until = requested.zip(session_ms).map(|(ms, span)| ms.min(span + SESSION_TAIL_MS));
                        println!("usb: session admitted; until {:?} ms", until);
                    }
                }
                Err(dross_rt::Error::ShouldWait) => {}
                Err(error) => {
                    if session.is_none() {
                        println!("usb: no session ({error:?}); until {:?} ms", until);
                    } else {
                        println!("usb: session step refused {error:?} after {steps} steps");
                    }
                    session = Some(false);
                }
            }
            if milliseconds() >= next_report && session == Some(true) {
                next_report += 10_000;
                println!("usb: session at {} ms: {live_steps} of {steps} steps saw host frames", milliseconds());
            }
        }
        match moved {
            Ok(moved) => {
                if moved {
                    restarts = 0;
                }
                let stats = driver.stats();
                if !configured && stats.configured > 0 {
                    configured = true;
                    println!("usb: configured hs={} t={}ms", stats.high_speed as u8, milliseconds() - started);
                }
                if !opened && driver.console_open() {
                    opened = true;
                    // Optional startup dependency. Observation is stronger than power-on or
                    // enumeration: the host asserted DTR on this actual ACM interface.
                    if let Some(ready)=boot.handle("console-ready") {
                        sys::channel_write(ready,b"ready",&[]).map_err(|_|Error::ChannelClosed)?;
                    }
                    println!("usb: host opened the console t={}ms", milliseconds() - started);
                }
                if network.is_some() && linked != driver.link().up {
                    linked = !linked;
                    println!("usb: network link {} t={}ms", if linked { "up" } else { "down" }, milliseconds() - started);
                }
                if !moved {
                    let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
                }
            }
            Err(error) if error.is_recoverable() && (restarts < RESTARTS || stay) => {
                println!("usb: restarting after {error:?}");
                restarts += 1;
                if let Err(error) = driver.restart() {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    if stopping {
        stop_for_init(this, &mut driver, &mut console, log.as_mut(), wake, configured);
        return Ok(None);
    }
    let net = driver.counters_of(Class::Ecm).unwrap_or_default();
    let net_line = alloc::format!(
        "frames from the host {} ({} bad), to the host {} ({} lost)",
        net.received, net.receive_errors, net.sent, net.send_errors
    );
    let Some(mut log) = log else {
        println!("usb: network stopped: {result:?}; {net_line}");
        let halted = driver.stop();
        println!("usb: off the bus, halted={}", halted as u8);
        return match result {
            Ok(()) | Err(Error::ChannelClosed) => Ok(None),
            Err(error) => Err(error),
        };
    };
    // The verdict goes out over USB too: the host has read everything up to the closing line once the queue is empty,
    // and the verdict follows it. Only the last line, after the device leaves the bus, is the screen's alone.
    println!("usb: console closing at {} ms, {} bytes sent", milliseconds(), console.totals.sent);
    if network.is_some() {
        println!("usb: network {net_line}");
    }
    drain(&mut driver, &mut console, &mut log, wake);
    let stats = driver.stats();
    let unread = driver.send_backlog(Class::Acm) + !console.drained() as usize;
    match (&result, opened) {
        (Ok(()), true) => println!(
            "usb: PASS console: host read the kernel log, {} bytes sent, {unread} transfers unread; session steps {live_steps} live of {steps}",
            console.totals.sent
        ),
        _ => println!(
            "usb: FAIL console: {result:?} configured={} opened={} resets={} connects={} setups={} last={:02x}/{:02x} suspends={}",
            stats.configured,
            opened as u8,
            stats.resets,
            stats.connects,
            stats.setups,
            stats.last_request.0,
            stats.last_request.1,
            stats.suspends,
        ),
    }
    drain(&mut driver, &mut console, &mut log, wake);
    let (dsts, _) = driver.core_status();
    let unread = driver.send_backlog(Class::Acm);
    let halted = driver.stop();
    println!("usb: off the bus, {} bytes sent, {unread} transfers unread, dsts={dsts:08x} halted={}", console.totals.sent, halted as u8);
    sys::log_written();
    match result {
        Ok(()) if opened => Ok(console.restart.filter(|_| stay)),
        Ok(()) => Err(Error::Run),
        Err(error) => Err(error),
    }
}

/// Init asked this run to stop: the host reads what is queued, the device leaves the bus and the core halts with its
/// event buffer pointed away, then the next run gets the log position and whether a host was here. A core that won't
/// halt is left as it is; the kernel then keeps the bank and its memory until the core halts.
fn stop_for_init(
    this: &Run,
    driver: &mut Driver<Region, NcDma>,
    console: &mut Console,
    log: Option<&mut KernelLog>,
    wake: Handle,
    configured: bool,
) {
    println!("usb: stopping for init; leaving the bus");
    let mut cursor = 0;
    if let Some(log) = log {
        drain(driver, console, log, wake);
        cursor = log.cursor;
    }
    let halted = driver.stop();
    println!("usb: off the bus for the next run, halted={}", halted as u8);
    let mut handoff = Writer::default();
    handoff.u64(cursor).u64(configured as u64);
    if let Err(error) = this.service.stopped(&handoff.bytes, &handoff.handles) {
        println!("usb: no handoff ({error:?}); the next run starts its console from the oldest record");
    }
    STOPPED.store(true, Ordering::Release);
}

/// `usb-stay`: the console has no deadline, so its end is the host's restart request and nothing else.
pub fn stays(boot: &Bootstrap) -> bool {
    boot.value_u64("usb-stay") == Some(1)
}

/// Gives the host up to DRAIN_MS to read what is queued, the source's newest lines included.
fn drain(driver: &mut Driver<Region, NcDma>, console: &mut Console, log: &mut KernelLog, wake: Handle) {
    let until = milliseconds() + DRAIN_MS;
    while milliseconds() < until && driver.console_open() {
        if driver.poll().is_err() {
            break;
        }
        console.poll(driver, log);
        if console.drained() && driver.send_backlog(Class::Acm) == 0 {
            break;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
    }
}
