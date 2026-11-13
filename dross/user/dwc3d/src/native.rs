//! The driver on dross. The kernel's USB power profile (7) puts the block in power, clocked and out of reset; this process then
//! holds the controller, wrapper and PHY pages and a private Apps SMMU bank for stream 0x740, with its DMA memory Normal
//! non-cacheable. The bank sits beside the Apps/UFS domain, which this process installs too when it is given the UFS grants.
//!
//! With no `ethernet` channel it is the console: an ACM serial port carrying the kernel log, until the boot clock reaches
//! `usb-until-ms`, then it takes itself off the bus and exits. Every step names itself on the screen before it runs, and a
//! failure names the step.
use crate::console::{Console, Source, kmsg_line};
use crate::descriptors::{DEVICE_MAC, Identity, Macs};
use crate::gadget::Driver;
use crate::oeth::{Channel, ChannelError, Front};
use crate::qcom::{self, PhyTable};
use crate::{Bus, Error, layout};
use alloc::vec::Vec;
use dma_memory::DmaMemory;
use dross_rt::abi::vm;
use dross_rt::bootstrap::Bootstrap;
use dross_rt::pci::{DmaBuffer, DmaSpace};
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

/// The kernel log, oldest record kept first, through `LOG_READ`.
struct KernelLog {
    system: Handle,
    cursor: u64,
    record: Vec<u8>,
}

impl Source for KernelLog {
    fn next(&mut self, out: &mut Vec<u8>) -> bool {
        let arguments = [
            self.system.0 as u64,
            &mut self.cursor as *mut u64 as u64,
            self.record.as_mut_ptr() as u64,
            self.record.len() as u64,
            0,
            0,
        ];
        match sys::raw(dross_rt::abi::sys::LOG_READ, arguments) {
            Ok(length) => {
                kmsg_line(&self.record[..length as usize], out);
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

/// Everything up to Run/Stop: leases, SMMU bank, memory, wrapper, attach and PHY.
fn bring_up(boot: &Bootstrap, identity: Identity) -> Result<Driver<Region, NcDma>, Error> {
    let table = step(
        "PHY sequence",
        boot.value("qcom-usb-phy-seq").and_then(PhyTable::parse).ok_or(Error::Power("qcom-usb-phy-seq")),
    )?;
    // The Apps/UFS domain first, if this process is the one to install it: the USB bank goes beside it.
    if let (Some(power), Some(dma), Some(group)) =
        (boot.handle("resource/qcom-ufs-power"), boot.handle("resource/qcom-ufs-dma"), boot.value_u64("qcom-ufs-dma-group"))
    {
        let _lease = step("UFS power", sys::platform_power_acquire(power).map_err(|_| Error::Power("UFS power")))?;
        step(
            "Apps SMMU domain",
            sys::raw(dross_rt::abi::sys::DMA_DOMAIN_CREATE, [dma.0 as u64, group, 0, 0, 0, 0])
                .map_err(|_| Error::Power("Apps SMMU domain")),
        )?;
    }
    let power = step("USB grants", required(boot, "resource/qcom-usb-power"))?;
    let usb_dma = step("USB grants", required(boot, "resource/qcom-usb-dma"))?;
    let group = step("USB grants", boot.value_u64("qcom-usb-dma-group").ok_or(Error::Power("qcom-usb-dma-group")))?;
    println!("usb: power");
    let _lease = step("USB power", sys::platform_power_acquire(power).map_err(|_| Error::Power("USB power")))?;
    println!("usb: map");
    let mut qscratch = step("map", Region::map(boot, "resource/qcom-usb-qscratch", qcom::QSCRATCH_BASE, qcom::QSCRATCH_BYTES))?;
    let mut phy = step("map", Region::map(boot, "resource/qcom-usb-phy", qcom::QUSB2_BASE, qcom::QUSB2_BYTES))?;
    let mut core = step("map", Region::map(boot, "resource/qcom-usb-core", qcom::CORE_BASE, qcom::CORE_BYTES))?;
    // The kernel installs the bank only for a halted core; say what it will find.
    let (id, dsts) = (core.read(crate::regs::GSNPSID), core.read(crate::regs::DSTS));
    println!("usb: core id={id:08x} dsts={dsts:08x}; SMMU bank");
    let mut space = step("USB SMMU bank", DmaSpace::platform(usb_dma, group, 4096).map_err(|_| Error::Power("USB SMMU bank")))?;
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

pub fn run(boot: &Bootstrap) -> Result<(), Error> {
    match boot.handle("ethernet") {
        Some(channel) => network(boot, channel),
        None => console(boot),
    }
}

/// The kernel log to the host until `usb-until-ms` on the boot clock.
fn console(boot: &Bootstrap) -> Result<(), Error> {
    let until = boot.value_u64("usb-until-ms").unwrap_or(UNTIL_MS_MAX).min(UNTIL_MS_MAX);
    let system = step("console grants", required(boot, "resource/system"))?;
    println!("usb: console until {until} ms");
    let macs = Macs::from_device(DEVICE_MAC).unwrap();
    let mut driver = bring_up(boot, Identity::console(macs))?;
    // Records are lines of at most 4096 bytes and a header; LOG_READ refuses a record too long for the buffer.
    let mut log = KernelLog { system, cursor: 0, record: alloc::vec![0; 16 << 10] };
    let mut console = Console::new();
    let wake = sys::notify_create().map_err(|_| Error::Power("notification"))?;
    step("run", driver.start())?;
    let started = milliseconds();
    println!("usb: running at {started} ms");
    let (mut configured, mut opened) = (false, false);
    let mut restarts = 0;
    let result = loop {
        if milliseconds() >= until {
            break Ok(());
        }
        let moved = driver.poll().map(|events| console.poll(&mut driver, &mut log) | events);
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
                    println!("usb: host opened the console t={}ms", milliseconds() - started);
                }
                if !moved {
                    let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
                }
            }
            Err(error) if error.is_recoverable() && restarts < RESTARTS => {
                println!("usb: restarting after {error:?}");
                restarts += 1;
                if let Err(error) = driver.restart() {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    // The verdict goes out over USB too: the host has read everything up to the closing line once the queue is empty,
    // and the verdict follows it. Only the last line, after the device leaves the bus, is the screen's alone.
    println!("usb: console closing at {} ms, {} bytes sent", milliseconds(), console.totals.sent);
    drain(&mut driver, &mut console, &mut log, wake);
    let stats = driver.stats();
    let unread = driver.send_backlog() + !console.drained() as usize;
    match (&result, opened) {
        (Ok(()), true) => println!(
            "usb: PASS console: host read the kernel log, {} bytes sent, {unread} transfers unread",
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
    let unread = driver.send_backlog();
    let halted = driver.stop();
    println!("usb: off the bus, {} bytes sent, {unread} transfers unread, dsts={dsts:08x} halted={}", console.totals.sent, halted as u8);
    sys::log_written();
    match result {
        Ok(()) if opened => Ok(()),
        Ok(()) => Err(Error::Run),
        Err(error) => Err(error),
    }
}

/// Gives the host up to DRAIN_MS to read what is queued, the source's newest lines included.
fn drain(driver: &mut Driver<Region, NcDma>, console: &mut Console, log: &mut KernelLog, wake: Handle) {
    let until = milliseconds() + DRAIN_MS;
    while milliseconds() < until && driver.console_open() {
        if driver.poll().is_err() {
            break;
        }
        console.poll(driver, log);
        if console.drained() && driver.send_backlog() == 0 {
            break;
        }
        let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
    }
}

/// ECM to netd over OETH: the network link.
fn network(boot: &Bootstrap, handle: Handle) -> Result<(), Error> {
    let macs = Macs::from_device(DEVICE_MAC).unwrap();
    let mut driver = bring_up(boot, Identity::new(macs))?;
    let mut channel = Endpoint(handle);
    driver.start()?;
    let mut front = Front::start(&mut channel, macs.device)?;
    let wake = sys::notify_create().map_err(|_| Error::Power("notification"))?;
    sys::channel_bind(handle, wake, CHANNEL_BIT).map_err(|_| Error::ChannelClosed)?;
    println!("dwc3d: running as {:02x?}, host {:02x?}", macs.device, macs.host);
    let mut restarts = 0;
    let result = loop {
        let moved = driver.poll().and_then(|events| Ok(front.poll(&mut driver, &mut channel)? | events));
        match moved {
            Ok(true) => restarts = 0,
            Ok(false) => {
                let _ = sys::notify_wait(wake, sys::after_ms(POLL_MS));
            }
            Err(error) if error.is_recoverable() && restarts < RESTARTS => {
                println!("dwc3d: restarting after {error:?}");
                restarts += 1;
                if let Err(error) = driver.restart() {
                    break Err(error);
                }
            }
            Err(error) => break Err(error),
        }
    };
    let counters = driver.counters();
    println!(
        "dwc3d: stopped after rx {} tx {}, {} and {} errors",
        counters.received, counters.sent, counters.receive_errors, counters.send_errors
    );
    if !driver.stop() {
        println!("dwc3d: the controller wouldn't halt, so its DMA memory stays mapped");
    }
    match result {
        Err(Error::ChannelClosed) => Ok(()),
        other => other,
    }
}
