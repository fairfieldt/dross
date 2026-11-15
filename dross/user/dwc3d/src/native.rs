//! The driver on dross. The kernel's USB power profile (7) puts the block in power, clocked and out of reset; this process then
//! holds the controller, wrapper and PHY pages and a private Apps SMMU bank for stream 0x740, with its DMA memory Normal
//! non-cacheable. The bank sits beside the Apps/UFS domain, which this process installs too when it is given the UFS grants,
//! or with `%ufs-domain=OWNER` only if OWNER has not installed it within 5 s (`usb_bank`).
//!
//! With no `ethernet` channel it is the console: an ACM serial port carrying the kernel log, until the boot clock reaches
//! `usb-until-ms`, then it takes itself off the bus and exits. Every step names itself on the screen before it runs, and a
//! failure names the step.
//!
//! `%ufs-check=nv-inventory` (with the UFS grants and `resource/qcom-ufs-regs`) runs ufsd's LUN5 GPT report in this
//! process once the console is up; `%ufs-check=gpt-survey` the same way reads every LUN's GPT (ufsd::survey). Both run
//! on the Apps/UFS domain installed here, so its lines reach the host even if it fails.
//! Another process cannot do it: the UFS lease, and with it that domain, stays with the process that first took it.
//! `%ufs-check=wifi-gate` (with the RMTFS, MSS and WLFW grants and firmware modules) runs ufsd's RMTFS/MSS/WLFW start-up
//! and WLAN scan the same way, on its own thread so the console keeps being served. USB session steps pause while it
//! runs: the probe guard has one operation in flight at a time, and the flow's own windows (and WLFW's pets) are what
//! the 6 ran under. They resume when it ends cleanly; after a failure that keeps DMA ownership, the bite ends the boot.
//! `%ufs-check=modem-partition` (the Wi-Fi gate's grants and board data, but no firmware modules) reads the MBA, modem
//! and wlanmdsp from the active slot's modem partition on LUN 4, has the kernel seal them, and runs the start-up from
//! those copies through WLFW discovery, with no WLAN start.
//! `%ufs-check=adsp-start` (with the ADSP grants and the `mdt` and `loads` modules) starts the ADSP as
//! phone-adsp-startcheck does - power, PAS1 init, load, auth, ready, one APR GET_STATE - on its own thread, for a phone
//! whose console is USB. It uses no UFS; the name is the side check's. `%ufs-check=amp-probe` does the same, then reads
//! the 6T's TFA9894 revision register (the kernel's ADSP_SPEAKER_PROBE) and leaves the amplifier in reset.
//! `%ufs-check=tone` does the ADSP start, then the kernel's fixed speaker test tone (ADSP_SPEAKER_TONE), which needs
//! the Apps/UFS domain this process installs.
//! `%ufs-check=battery` (with the three `resource/qcom-pmic-*-read` battery grants) prints the PMI8998 fuel gauge and
//! charger state three times, a second apart, from PMIC reads only (driver/pmi8998-battery); it uses no UFS either.
use crate::console::{Console, Restart, SIDE_CHECK_FALLBACK_MS, Source, kmsg_line, side_check_due};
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

/// The UFS lease and Apps/UFS domain kept for a side check. Never dropped: the domain must outlive any DMA it was given.
struct Ufs {
    _lease: Handle,
    space: DmaSpace,
}

/// A side check left the UFS controller possibly owning DMA memory: the process must stay until reset.
static RETAIN: AtomicBool = AtomicBool::new(false);
pub fn retain_until_reset() -> bool {
    RETAIN.load(Ordering::Acquire)
}
/// A side check is running on its own thread: no session steps meanwhile.
static CHECKING: AtomicBool = AtomicBool::new(false);
/// The side check thread's stack.
const CHECK_STACK: u64 = 1 << 20;

/// For a side check that may have left the UFS controller, the modem or the WLAN copy engines owning memory: keep
/// everything this thread holds until reset, and keep the session paused so the probe watchdog ends the boot.
fn retain_thread() -> ! {
    RETAIN.store(true, Ordering::Release);
    println!("usb: UFS check keeps its DMA ownership until reset; session steps stay paused");
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_secs(1));
    }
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

/// How long the USB bank waits for the Apps/UFS domain another process installs (`%ufs-domain=OWNER`).
const UFS_DOMAIN_WAIT_MS: u64 = 5_000;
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

/// Takes the UFS lease and installs the Apps/UFS domain, dropping the lease after as the console always has; the
/// domain stays for this process's life.
fn install_ufs_domain(power: Handle, dma: Handle, group: u64) -> Result<(), Error> {
    let _lease = step("UFS power", acquire(power).map_err(|_| Error::Power("UFS power")))?;
    step(
        "Apps SMMU domain",
        sys::raw(dross_rt::abi::sys::DMA_DOMAIN_CREATE, [dma.0 as u64, group, 0, 0, 0, 0])
            .map_err(|_| Error::Power("Apps SMMU domain")),
    )?;
    Ok(())
}

/// The USB bank, which the kernel refuses (Busy) until the Apps/UFS domain it sits beside is installed. With
/// `%ufs-domain=OWNER` another process (phone-modemd in the shell) installs that domain: wait for it, at most
/// UFS_DOMAIN_WAIT_MS, then install it here with this process's own UFS grants, so the console never depends on
/// the owner starting. The owner then finds the UFS lease or domain taken and goes without storage.
fn usb_bank(boot: &Bootstrap, dma: Handle, group: u64, restarted: bool) -> Result<DmaSpace, Error> {
    let bank = || DmaSpace::platform(dma, group, 4096);
    let first = bank();
    if restarted {
        // The Apps/UFS domain was there for the first run. Busy until the kernel has the previous run's bank back.
        let started = milliseconds();
        let mut result = first;
        while let Err(dross_rt::Error::Busy) = result {
            if milliseconds() - started >= BANK_BACK_MS {
                break;
            }
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
            result = bank();
        }
        return result
            .inspect(|_| println!("usb: SMMU bank back after {} ms", milliseconds() - started))
            .map_err(|_| Error::Power("USB SMMU bank"));
    }
    let (Some(owner), Err(dross_rt::Error::Busy)) = (boot.value("ufs-domain"), &first) else {
        return first.map_err(|_| Error::Power("USB SMMU bank"));
    };
    println!("usb: SMMU bank waits ({} s at most) for the Apps/UFS domain {owner} installs", UFS_DOMAIN_WAIT_MS / 1000);
    let started = milliseconds();
    loop {
        dross_rt::thread::sleep(dross_rt::deadline::Duration::from_millis(50));
        let waited = milliseconds() - started;
        match bank() {
            Ok(space) => {
                println!("usb: Apps/UFS domain from {owner} after {waited} ms");
                return Ok(space);
            }
            Err(dross_rt::Error::Busy) if waited < UFS_DOMAIN_WAIT_MS => {}
            Err(dross_rt::Error::Busy) => break,
            Err(_) => return Err(Error::Power("USB SMMU bank")),
        }
    }
    println!("usb: no Apps/UFS domain from {owner} in {} s; installing it here, without location", UFS_DOMAIN_WAIT_MS / 1000);
    let (Some(power), Some(ufs_dma), Some(ufs_group)) =
        (boot.handle("resource/qcom-ufs-power"), boot.handle("resource/qcom-ufs-dma"), boot.value_u64("qcom-ufs-dma-group"))
    else {
        return Err(Error::Power("UFS grants for the fallback"));
    };
    install_ufs_domain(power, ufs_dma, ufs_group)?;
    bank().map_err(|_| Error::Power("USB SMMU bank"))
}

/// Everything up to Run/Stop: leases, SMMU bank, memory, wrapper, attach and PHY.
fn bring_up(boot: &Bootstrap, identity: Identity, restarted: bool) -> Result<(Driver<Region, NcDma>, Option<Ufs>), Error> {
    let table = step(
        "PHY sequence",
        boot.value("qcom-usb-phy-seq").and_then(PhyTable::parse).ok_or(Error::Power("qcom-usb-phy-seq")),
    )?;
    // The Apps/UFS domain first, if this process is the one to install it: the USB bank goes beside it.
    let mut ufs = None;
    if let (Some(power), Some(dma), Some(group)) =
        (boot.handle("resource/qcom-ufs-power"), boot.handle("resource/qcom-ufs-dma"), boot.value_u64("qcom-ufs-dma-group"))
        && boot.value("ufs-check").is_some()
    {
        // Kept, with its domain, for the side check after Run/Stop.
        let lease = step("UFS power", acquire(power).map_err(|_| Error::Power("UFS power")))?;
        let space = step(
            "Apps SMMU domain",
            DmaSpace::platform(dma, group, 4096).map_err(|_| Error::Power("Apps SMMU domain")),
        )?;
        ufs = Some(Ufs { _lease: lease, space });
    } else if let (Some(power), Some(dma), Some(group)) =
        (boot.handle("resource/qcom-ufs-power"), boot.handle("resource/qcom-ufs-dma"), boot.value_u64("qcom-ufs-dma-group"))
        && boot.value("ufs-domain").is_none()
    {
        install_ufs_domain(power, dma, group)?;
    }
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
    Ok((driver, ufs))
}

/// The side check named by `ufs-check`, on the domain this process installed. It blocks the console for its length
/// (bounded by ufsd's own request and whole-operation limits); its lines wait in the kernel log and go out after it.
/// The battery check instead comes back as steps for the console loop to run.
fn side_check(boot: &Bootstrap, slot: &mut Option<Ufs>, started: u64) -> Option<BatteryCheck> {
    let name = boot.value("ufs-check").unwrap_or("");
    println!("usb: UFS check {name} begins t={}ms", milliseconds() - started);
    if let Some(then) = match name {
        "adsp-start" => Some(After::Nothing),
        "amp-probe" => Some(After::Probe),
        "tone" => Some(After::Tone),
        _ => None,
    } {
        adsp_start(boot, started, then);
        return None;
    }
    if name == "battery" {
        return BatteryCheck::start(boot);
    }
    let Some(ufs) = slot.as_mut() else { return None };
    if name == "wifi-gate" {
        wifi_gate(boot, slot, started);
        return None;
    }
    if name == "modem-partition" {
        modem_partition(boot, slot, started);
        return None;
    }
    if name != "nv-inventory" && name != "gpt-survey" {
        println!("usb: UFS check {name}: unknown; nothing run");
        return None;
    }
    let outcome = match ufsd::native::Registers::sdm845(boot) {
        Ok(registers) if name == "gpt-survey" => ufsd::survey::all_luns(registers, &mut ufs.space),
        Ok(registers) => ufsd::inventory::lun5(registers, &mut ufs.space),
        Err(error) => {
            println!("usb: UFS check: power/MMIO refused {error:?}");
            ufsd::inventory::Outcome::Incomplete
        }
    };
    if outcome == ufsd::inventory::Outcome::Retain {
        RETAIN.store(true, Ordering::Release);
    }
    println!("usb: UFS check {name} ends {outcome:?} t={}ms", milliseconds() - started);
    None
}

/// `%ufs-check=modem-partition`: the modem's firmware read from the active slot's modem partition on LUN 4 and
/// sealed by the kernel (ufsd::modem_load), then the RMTFS/MSS/WLFW start-up from those copies to FW_READY and
/// mission mode, with no WLAN start. On a thread of its own like the Wi-Fi gate. USB session steps keep running
/// through the partition read, which takes no probe guard window, and pause only for the start-up, so its windows
/// are the ones the Wi-Fi gate ran under.
fn modem_partition(boot: &Bootstrap, slot: &mut Option<Ufs>, started: u64) {
    use ufsd::{modem_load, native::Registers, probe::NvStaging, rfsa::{self, Firmware, Inputs}};
    let placeholder = Firmware { mba: Handle(0), bundle: Handle(0), wlan: Handle(0) };
    let Some(inputs) = Inputs::with_firmware(boot, placeholder) else {
        println!("usb: UFS check modem-partition: RMTFS, MSS, WLFW grants or board data missing; nothing run");
        return;
    };
    if Firmware::from_boot(boot).is_some() {
        println!("usb: UFS check modem-partition: the image carries firmware modules; nothing run");
        return;
    }
    let staging = match NvStaging::allocate_native() {
        Ok(v) => v,
        Err(error) => {
            println!("usb: UFS check modem-partition: staging {error:?}; nothing run");
            return;
        }
    };
    let Some(authority) = boot.handle("resource/qcom-mss-start") else { return };
    let (Ok(reader), Ok(registers)) = (Registers::sdm845(boot), Registers::sdm845(boot)) else {
        println!("usb: UFS check modem-partition: power/MMIO refused; nothing run");
        return;
    };
    let Some(Ufs { _lease: lease, space }) = slot.take() else { return };
    let thread = dross_rt::thread::spawn_with(
        dross_rt::thread::Options { stack_bytes: CHECK_STACK, ..Default::default() },
        move || {
            let mut space = space;
            let read_at = milliseconds();
            match modem_load::load(authority, reader, &mut space) {
                Ok(firmware) => {
                    println!("usb: modem-partition: firmware read and sealed in {} ms", milliseconds() - read_at);
                    CHECKING.store(true, Ordering::Release);
                    match rfsa::start(&inputs.firmware(firmware), staging, lease, registers, &mut space, retain_thread) {
                        Some(running) => {
                            println!("usb: modem-partition: PASS WLFW discovery from the partition's firmware");
                            core::mem::forget(running);
                        }
                        None => println!("usb: modem-partition: no control buffer; nothing sent to UFS"),
                    }
                }
                Err(e) => println!("usb: modem-partition: FAIL firmware {e}"),
            }
            core::mem::forget(space);
            println!("usb: UFS check modem-partition ends t={}ms; session steps resume", milliseconds() - started);
            CHECKING.store(false, Ordering::Release);
        },
    );
    match thread {
        Ok(handle) => {
            let _ = handle.detach();
        }
        Err(error) => println!("usb: UFS check modem-partition: no thread {error:?}"),
    }
}

/// The Wi-Fi gate on a thread of its own, which takes the UFS lease's domain with it and never gives it back.
fn wifi_gate(boot: &Bootstrap, slot: &mut Option<Ufs>, started: u64) {
    use ufsd::{native::Registers, probe::NvStaging, rfsa::{self, Inputs}};
    let Some(inputs) = Inputs::from_boot(boot) else {
        println!("usb: UFS check wifi-gate: RMTFS, MSS, WLFW grants or firmware modules missing; nothing run");
        return;
    };
    // Staging is private CPU memory; no UFS DMA has been asked for yet.
    let staging = match NvStaging::allocate_native() {
        Ok(v) => v,
        Err(error) => {
            println!("usb: UFS check wifi-gate: staging {error:?}; nothing run");
            return;
        }
    };
    let registers = match Registers::sdm845(boot) {
        Ok(v) => v,
        Err(error) => {
            println!("usb: UFS check wifi-gate: power/MMIO refused {error:?}; nothing run");
            return;
        }
    };
    let Some(Ufs { _lease: lease, space }) = slot.take() else { return };
    CHECKING.store(true, Ordering::Release);
    let thread = dross_rt::thread::spawn_with(
        dross_rt::thread::Options { stack_bytes: CHECK_STACK, ..Default::default() },
        move || {
            let mut space = space;
            match rfsa::start(&inputs, staging, lease, registers, &mut space, retain_thread) {
                Some(running) => rfsa::wlan(running, None, retain_thread),
                None => println!("usb: UFS check wifi-gate: no control buffer; nothing sent to UFS"),
            }
            // The domain outlives what it was given, as for the USB bank.
            core::mem::forget(space);
            println!("usb: UFS check wifi-gate ends t={}ms; session steps resume", milliseconds() - started);
            CHECKING.store(false, Ordering::Release);
        },
    );
    match thread {
        Ok(handle) => {
            let _ = handle.detach();
        }
        Err(error) => {
            // The closure, and with it the domain, were dropped unused.
            CHECKING.store(false, Ordering::Release);
            println!("usb: UFS check wifi-gate: no thread {error:?}");
        }
    }
}

/// What follows a passed ADSP start.
#[derive(Clone, Copy)]
enum After {
    Nothing,
    /// The 6T's TFA9894 identity read.
    Probe,
    /// The kernel's fixed speaker test tone.
    Tone,
}
/// PMIC reads through the kernel's three battery grants (`resource/qcom-pmic-{revid,charger,fg}-read`), in the order
/// of `pmi8998_battery::GRANTS`.
struct Pmic([Handle; 3]);
impl pmi8998_battery::Reader for Pmic {
    /// The call's error and the kernel's `LAST_FAILURE` word (kind << 32 | arbiter status).
    type Error = (dross_rt::Error, u64);
    fn read(&mut self, address: u16, out: &mut [u8]) -> Result<(), Self::Error> {
        let read = pmi8998_battery::Read { address, bytes: out.len() as u8 };
        let grant = pmi8998_battery::grant_for(read).ok_or((dross_rt::Error::InvalidArgs, 0))?;
        let flat = (pmi8998_battery::SLAVE as u64) << 16 | address as u64;
        match sys::pmic(self.0[grant], dross_rt::abi::pmic::READ, flat, out.len() as u64) {
            Ok(value) => {
                out.copy_from_slice(&value.to_le_bytes()[..out.len()]);
                Ok(())
            }
            Err(error) => Err((error, sys::pmic(self.0[grant], dross_rt::abi::pmic::LAST_FAILURE_OP, 0, 0).unwrap_or(0))),
        }
    }
}

/// Samples the battery check takes, a second apart.
const BATTERY_SAMPLES: u32 = 3;

/// `%ufs-check=battery`: the read-only battery summary of driver/pmi8998-battery, PMIC reads only through the kernel's
/// read grants; it writes no charger or gauge register. It runs as steps of the console loop, not on a thread of its
/// own: the kernel records a program's line in the log ring only if the ring is free (`log_ring::user_line` takes it
/// with `try_lock`), and the console thread holds the ring while it reads a record, so a line another thread logs at
/// that moment never reaches the USB console. That is the likely loss of the OnePlus 6's verdict in
/// results/oneplus-6/battery-20261112/console-1.log. The thread that reads the log cannot collide with its own lines.
struct BatteryCheck {
    pmic: Pmic,
    taken: u32,
    due_ms: u64,
}
impl BatteryCheck {
    fn start(boot: &Bootstrap) -> Option<Self> {
        let mut handles = [Handle(0); 3];
        for (slot, (name, _, _)) in handles.iter_mut().zip(pmi8998_battery::GRANTS) {
            let mut full = alloc::string::String::from("resource/");
            full.push_str(name);
            let Some(handle) = boot.handle(&full) else {
                println!("usb: UFS check battery: {full} missing; nothing read");
                return None;
            };
            *slot = handle;
        }
        Some(Self { pmic: Pmic(handles), taken: 0, due_ms: 0 })
    }
    /// One sample when one is due (32 PMIC reads, well under a millisecond). True once the check has ended.
    fn step(&mut self, started: u64) -> bool {
        use pmi8998_battery::decode::{Raw, Summary};
        if milliseconds() < self.due_ms {
            return false;
        }
        let sample = match pmi8998_battery::Sample::take(&mut self.pmic) {
            Ok(sample) => sample,
            Err(failure) => {
                println!(
                    "usb: UFS check battery: FAIL read {:04x}x{}: {:?} k{} s{:x} t={}ms",
                    failure.read.address,
                    failure.read.bytes,
                    failure.error.0,
                    failure.error.1 >> 32,
                    failure.error.1 as u32,
                    milliseconds() - started
                );
                return true;
            }
        };
        self.taken += 1;
        let n = self.taken;
        let summary = Summary::decode(&sample);
        println!("battery: sample {n} t={}ms", milliseconds() - started);
        if n == 1 {
            println!("battery: {}", summary.pmic_line());
        }
        println!("battery: {}", summary.gauge_line());
        println!("battery: {}", summary.usb_line());
        println!("battery: {}", summary.charger_line());
        // Every register as read, for the record: REVID and gauge, CHGR, USBIN, MISC.
        for range in [0..12, 12..20, 20..28, 28..pmi8998_battery::READS.len()] {
            println!("battery: raw {}", Raw(&sample, range));
        }
        if let Some(problem) = summary.problem() {
            println!("usb: UFS check battery: FAIL sample {n}: {} t={}ms", problem.name(), milliseconds() - started);
            return true;
        }
        if n == BATTERY_SAMPLES {
            println!("usb: UFS check battery: PASS {n} samples; {} t={}ms", summary.brief(), milliseconds() - started);
            return true;
        }
        self.due_ms = milliseconds() + 1000;
        false
    }
}

/// The ADSP start on a thread of its own, then `then`. A failure may leave the DSP mid-start, so the thread then keeps
/// its handles until reset, as phone-adsp-startcheck parks; on success the DSP keeps running until the reboot.
fn adsp_start(boot: &Bootstrap, started: u64, then: After) {
    let names = ["resource/qcom-adsp-power", "resource/qcom-adsp-prepare", "resource/qcom-adsp-start", "mdt", "loads"];
    let mut handles = [Handle(0); 5];
    for (slot, name) in handles.iter_mut().zip(names) {
        let Some(handle) = boot.handle(name) else {
            println!("usb: UFS check adsp-start: {name} missing; nothing run");
            return;
        };
        *slot = handle;
    }
    let [power, authority, start, metadata, loads] = handles;
    CHECKING.store(true, Ordering::Release);
    let thread = dross_rt::thread::spawn_with(
        dross_rt::thread::Options { stack_bytes: CHECK_STACK, ..Default::default() },
        move || {
            let fail = |stage: &str, error: dross_rt::Error| -> ! {
                println!("usb: UFS check adsp-start: FAIL at {stage}: {error:?}");
                retain_thread()
            };
            let lease = sys::platform_power_acquire(power).unwrap_or_else(|e| fail("power", e));
            let initialized = sys::adsp_prepare(authority, lease, metadata).unwrap_or_else(|e| fail("init image", e));
            let running = sys::adsp_start(start, initialized, loads).unwrap_or_else(|e| fail("load/auth/ready", e));
            let state = sys::adsp_core_state(running).unwrap_or_else(|e| fail("APR core state", e));
            match then {
                After::Nothing => {}
                // The kernel holds the amplifier in reset whatever the read did; its own line says how.
                After::Probe => match sys::adsp_speaker_probe(running) {
                    Ok(revision) => println!("usb: UFS check amp-probe: PASS TFA9894 REVISIONNUMBER={revision:#06x}"),
                    Err(e) => println!("usb: UFS check amp-probe: FAIL {e:?}"),
                },
                // The kernel turns the amplifier off on every path; its qcom-tone lines say how.
                After::Tone => match sys::adsp_speaker_tone(running) {
                    Ok(_) => println!("usb: UFS check tone: PASS tone played; amplifier off t={}ms", milliseconds() - started),
                    Err(e) => println!("usb: UFS check tone: FAIL {e:?} t={}ms", milliseconds() - started),
                },
            }
            // Closing the handles neither stops the DSP nor releases the kernel's custody.
            for handle in [running, initialized, lease] {
                if let Err(e) = sys::close(handle) {
                    fail("close", e)
                }
            }
            println!(
                "usb: UFS check adsp-start: PASS ADSP ready, APR GET_STATE state={state:#x}; left running t={}ms",
                milliseconds() - started
            );
            CHECKING.store(false, Ordering::Release);
        },
    );
    match thread {
        Ok(handle) => {
            let _ = handle.detach();
        }
        Err(error) => {
            CHECKING.store(false, Ordering::Release);
            println!("usb: UFS check adsp-start: no thread {error:?}");
        }
    }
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
    let (mut driver, mut ufs) = bring_up(boot, identity, this.restarted)?;
    let mut side_checked = ufs.is_none();
    // Records are lines of at most 4096 bytes and a header; LOG_READ refuses a record too long for the buffer.
    let mut log = system.map(|system| KernelLog { system, cursor: this.cursor, record: alloc::vec![0; 16 << 10] });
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
    // The battery side check while it runs: one step each pass of the loop.
    let mut battery: Option<BatteryCheck> = None;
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
        if session_ms.is_some() && session != Some(false) && milliseconds() >= next_step && !CHECKING.load(Ordering::Acquire) {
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
                    println!("usb: host opened the console t={}ms", milliseconds() - started);
                }
                if side_check_due(side_checked, true, opened, milliseconds() - started) {
                    side_checked = true;
                    if !opened {
                        println!("usb: no host after {SIDE_CHECK_FALLBACK_MS} ms; the UFS check runs anyway");
                    }
                    battery = side_check(boot, &mut ufs, started);
                }
                if let Some(check) = battery.as_mut()
                    && check.step(started)
                {
                    battery = None;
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
    // The domain outlives this process's DMA: never close it here (the USB bank's space is kept the same way).
    core::mem::forget(ufs);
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
