// SPDX-License-Identifier: GPL-2.0-or-later
//! Bluetooth on the M2 Air's BCM4387 (PCI function 01:00.1) as its own
//! process: the function's configuration space and BARs, the ring transport,
//! the shared host (`bt-host`) and the `bluetooth/control` service. A fault on
//! the chip ends this process only; Wi-Fi, which shares the chip, lives in
//! `apple-pcie-link`. That process owns the DART domain, the root port and the
//! chip's power, and this one asks it over the `owner` channel
//! (`apple_bluetooth::owner`).
//!
//! Bootstrap: `cfg`, `bar2`, `bar0` (the kernel's `resource/apple-bluetooth-*`
//! windows), `data` (the loader's address and calibration), `owner`, `firmware`
//! (the module from `bluetooth_firmware.py`) and, optionally, `services` (the
//! broker admin connection). All of them can be given again, so init can run
//! this as a `service` and restart it with the same grants; `service/stop`
//! asks it to leave the function quiet and exit.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::vec::Vec;
use apple_bluetooth::{
    owner::{self, BAR0_BUS, BAR2_BUS, DMA_BYTES, DMA_IOVA},
    transport::{self, Bus, Kind},
};
use bt_host::{hci::PacketType, smp::Bond};
use dross_abi::{io, sys as number, vm};
use dross_rt::{
    Error, Handle,
    bootstrap::Bootstrap,
    deadline::Duration,
    owned::{Memory, OwnedHandle},
    println, sys,
};
use oscar_bluetooth_control::{
    BackendKind, Device, Power, store,
    host::{HostBackend, Input, Link, Notice},
    server::Server,
    service::{Backend, Controller},
};
dross_rt::main!(main);

const IDENTITY: u32 = 0x5f71_14e4;
/// The log reader takes a snapshot about every second.
const STEP_PAUSE_MS: u64 = 2200;
const WINDOWS: [(&str, u64, u64); 3] =
    [("cfg", 0x690101000, 0x1000), ("bar2", 0x6c2000000, 0x1000000), ("bar0", 0x6c3000000, 0x100000)];

fn info(handle: Handle) -> Result<[u64; 6], Error> {
    let mut words = [0; 6];
    sys::raw(number::OBJECT_INFO, [handle.0 as u64, words.as_mut_ptr() as u64, 0, 0, 0, 0])?;
    Ok(words)
}
/// Announces a bring-up step and waits long enough for the wired log reader to record it, so a
/// stall or reset in the step still leaves its name (results/apple-m2/bluetooth/run-3 ended with
/// nothing after the function reset).
fn step(what: &str) {
    println!("apple-bluetoothd: step {what}");
    dross_rt::thread::sleep(Duration::from_millis(STEP_PAUSE_MS));
}

fn send(owner: Handle, operation: u32, argument: u32) -> bool {
    sys::channel_write(owner, &owner::message(operation, argument), &[]).is_ok()
}
/// The next message from the owner, waiting until `deadline`.
fn receive(owner: Handle, deadline: u64) -> Result<(u32, u32), Error> {
    let mut bytes = [0u8; 16];
    let mut handles = [Handle(0); 2];
    let (n, count) = sys::channel_read(owner, &mut bytes, &mut handles, deadline)?;
    for h in &handles[..count] {
        let _ = sys::close(*h);
    }
    owner::parse(&bytes[..n]).ok_or(Error::InvalidArgs)
}
/// This run as init's `service`, set once at start.
static mut SERVICE: Option<dross_rt::service::Service> = None;
/// The function's ECAM page, so a stop can turn bus mastering off from anywhere.
static CONFIG: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// If init has asked this service to stop (a new build shipped, or a restart): leave the function with
/// bus mastering off, so the next run finds it quiet, and exit. The next run resets the function and
/// boots the firmware again; the DMA region stays mapped with the PCIe owner, so no handoff is needed.
fn stop_if_asked() {
    // SAFETY: written once in `run` before any caller, then only read on this one thread.
    let service = unsafe { (*core::ptr::addr_of!(SERVICE)).as_ref() };
    if !service.is_some_and(|s| s.stop_requested()) {
        return;
    }
    let config = CONFIG.load(core::sync::atomic::Ordering::Relaxed);
    if config != 0 {
        // SAFETY: COMMAND in the owned ECAM page; memory decoding stays, bus mastering goes.
        unsafe { store16(config + 4, 2 | 1 << 10) };
    }
    println!("apple-bluetoothd: stopping for a restart; bus mastering off");
    sys::exit(0);
}

/// The Wi-Fi owner's crash release: the kernel signals this notification before it takes the link down
/// (dross_abi::pcie_dependent). Zero until registered.
static DEPENDENT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static CFG_GRANT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Registers this run with the PCIe group as the link's dependent function; a new run replaces a dead one.
fn register_dependent(cfg: Handle) {
    let registered = sys::notify_create().and_then(|notification| {
        sys::raw(number::PCIE_DEPENDENT, [cfg.0 as u64, dross_abi::pcie_dependent::REGISTER, notification.0 as u64, 1, 0, 0])
            .map(|_| notification)
    });
    match registered {
        Ok(notification) => {
            DEPENDENT.store(notification.0, core::sync::atomic::Ordering::Relaxed);
            CFG_GRANT.store(cfg.0, core::sync::atomic::Ordering::Relaxed);
            println!("apple-bluetoothd: registered for the link's crash release");
        }
        Err(error) => println!("apple-bluetoothd: crash release registration failed {error:?}"),
    }
}

/// If the Wi-Fi owner has died and the kernel is about to take the link down: no more BAR access, bus
/// mastering off, then the ack, which takes the link down before it returns. True if that happened; the
/// caller then touches nothing until the owner's next GO.
fn link_going_down() -> bool {
    let notification = DEPENDENT.load(core::sync::atomic::Ordering::Relaxed);
    if notification == 0 || !sys::notify_wait(Handle(notification), 0).is_ok_and(|bits| bits & 1 != 0) {
        return false;
    }
    let config = CONFIG.load(core::sync::atomic::Ordering::Relaxed);
    if config != 0 {
        // SAFETY: COMMAND in the owned ECAM page, which still answers until the ack.
        unsafe { store16(config + 4, 2 | 1 << 10) };
    }
    let cfg = CFG_GRANT.load(core::sync::atomic::Ordering::Relaxed);
    let acked = sys::raw(number::PCIE_DEPENDENT, [cfg as u64, dross_abi::pcie_dependent::QUIESCED, 0, 0, 0, 0]);
    println!("apple-bluetoothd: Wi-Fi owner gone; quiesced for the link release ({acked:?})");
    LINK_LOST.store(true, core::sync::atomic::Ordering::Release);
    true
}

/// Asks the owner for the DMA region it mapped for this function and maps it here. Each owner run has its
/// own region (a new run after a crash maps a fresh one before any bus mastering).
fn lend_region(owner: Handle) -> Result<usize, Error> {
    send(owner, owner::MAP, 0);
    loop {
        stop_if_asked();
        let mut bytes = [0u8; 16];
        let mut handles = [Handle(0); 2];
        let (n, count) = match sys::channel_read(owner, &mut bytes, &mut handles, sys::clock() + 500_000_000) {
            Err(Error::TimedOut | Error::ShouldWait) => continue,
            other => other?,
        };
        match (owner::parse(&bytes[..n]), count) {
            (Some((owner::MAPPED, 0)), 1) => {
                // SAFETY: the handle just received is ours.
                let memory = unsafe { Memory::from_raw(handles[0]) };
                if sys::mem_size(memory.as_handle().as_raw())? < DMA_BYTES {
                    return Err(Error::InvalidArgs);
                }
                let view = memory.map(0, DMA_BYTES, vm::READ | vm::WRITE)?;
                let va = view.address() as usize;
                core::mem::forget((view, memory));
                println!("apple-bluetoothd: DMA region at IOVA {DMA_IOVA:#x}");
                return Ok(va);
            }
            (Some((owner::MAPPED, _)), _) => return Err(Error::AccessDenied),
            _ => {
                for h in &handles[..count] {
                    let _ = sys::close(*h);
                }
            }
        }
    }
}

/// Set when the link went down under us after the Wi-Fi owner died.
static LINK_LOST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Waits for the owner's request to stop for a power cycle; None if the Wi-Fi owner died meanwhile.
fn await_quiesce(owner: Handle) -> Result<Option<u32>, Error> {
    loop {
        stop_if_asked();
        // Waiting already means no BAR access; the ack only lets the release finish.
        if link_going_down() || LINK_LOST.load(core::sync::atomic::Ordering::Acquire) {
            return Ok(None);
        }
        match receive(owner, sys::clock() + 500_000_000) {
            Ok((owner::QUIESCE, generation)) => return Ok(Some(generation)),
            Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(error) => return Err(error),
        }
    }
}

/// Waits for the owner's GO. If the Wi-Fi owner dies meanwhile (also while quiesced for a power cycle),
/// the link release is acked and the region borrowed again from the next owner run. Every GO comes from
/// an owner run that may not know Bluetooth yet (a new run after a handoff or a crash), so WANTED goes
/// back each time: without it the owner would cut power without waiting for us.
fn await_go(owner: Handle, va: &mut usize) -> Result<u32, Error> {
    loop {
        if LINK_LOST.swap(false, core::sync::atomic::Ordering::AcqRel) {
            println!("apple-bluetoothd: waiting for the next Wi-Fi owner");
            *va = lend_region(owner)?;
        }
        stop_if_asked();
        if link_going_down() {
            continue;
        }
        match receive(owner, sys::clock() + 500_000_000) {
            Ok((owner::GO, generation)) => {
                send(owner, owner::WANTED, 1);
                return Ok(generation);
            }
            Ok(_) | Err(Error::TimedOut | Error::ShouldWait) => {}
            Err(error) => return Err(error),
        }
    }
}

/// A pending request to stop for a power cycle, without waiting.
fn quiesce_request(owner: Handle) -> Option<u32> {
    loop {
        match receive(owner, 0) {
            Ok((owner::QUIESCE, generation)) => return Some(generation),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

#[derive(Clone, Copy)]
struct Mapped {
    address: u64,
    size: u64,
}
impl Mapped {
    /// Maps a whole granted window and keeps it for the life of the process.
    fn map(resource: OwnedHandle, base: u64, size: u64) -> Result<Self, Error> {
        let r = info(resource.as_handle().as_raw())?;
        if r[0] != 8 || r[2] != size || r[5] != base {
            println!("apple-bluetoothd: window {base:#x} rejected kind={} size={} base={:#x}", r[0], r[2], r[5]);
            return Err(Error::AccessDenied);
        }
        let raw = sys::mem_physical(resource.as_handle().as_raw(), base, size)?;
        // SAFETY: successful MEM_PHYSICAL creates a unique Memory slot.
        let memory = unsafe { Memory::from_raw(raw) };
        let view = memory.map(0, size, vm::READ | vm::WRITE)?;
        let address = view.address();
        core::mem::forget((view, memory, resource));
        Ok(Self { address, size })
    }
}

/// Firmware module: `DBLUE001`, entry count, then (kind, offset, length)
/// Firmware module: `DBLUE001`, entry count, then (kind, offset, length)
/// triples and data: 1 the `.bin`, 2 the `.ptb`. Built by `bluetooth_firmware.py`.
fn part(module: &[u8], kind: u32) -> Option<&[u8]> {
    if module.len() < 12 || &module[..8] != b"DBLUE001" {
        return None;
    }
    let count = u32::from_le_bytes(module[8..12].try_into().ok()?) as usize;
    for i in 0..count.min(8) {
        let at = 12 + i * 12;
        let word = |o: usize| Some(u32::from_le_bytes(module.get(at + o..at + o + 4)?.try_into().ok()?));
        if word(0)? == kind {
            let (offset, length) = (word(4)? as usize, word(8)? as usize);
            return module.get(offset..offset.checked_add(length)?);
        }
    }
    None
}

#[derive(Clone, Copy)]
struct BluetoothBus {
    config: u64,
    bar0: Mapped,
    bar2: Mapped,
}
// SAFETY: plain addresses of mappings this process keeps forever; only the
// Bluetooth thread uses them after the hand-over.
unsafe impl Send for BluetoothBus {}
impl BluetoothBus {
    fn at(window: &Mapped, offset: u32, bytes: u64) -> u64 {
        assert!(offset as u64 + bytes <= window.size, "Bluetooth BAR access out of range");
        window.address + offset as u64
    }
}
impl Bus for BluetoothBus {
    fn cfg_read32(&mut self, offset: u16) -> u32 {
        io::device_fence();
        let v = io::read32(self.config + offset as u64);
        io::device_fence();
        v
    }
    fn cfg_write32(&mut self, offset: u16, value: u32) {
        io::device_fence();
        io::write32(self.config + offset as u64, value);
        io::device_fence();
    }
    fn bar0_read32(&mut self, offset: u32) -> u32 {
        io::read32(Self::at(&self.bar0, offset, 4))
    }
    fn bar0_write32(&mut self, offset: u32, value: u32) {
        io::write32(Self::at(&self.bar0, offset, 4), value);
        io::device_fence();
    }
    fn bar0_read8(&mut self, offset: u32) -> u8 {
        io::read8(Self::at(&self.bar0, offset, 1))
    }
    fn bar2_read32(&mut self, offset: u32) -> u32 {
        io::read32(Self::at(&self.bar2, offset, 4))
    }
    fn bar2_write32(&mut self, offset: u32, value: u32) {
        io::write32(Self::at(&self.bar2, offset, 4), value);
        io::device_fence();
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn sleep_us(&mut self, us: u64) {
        dross_rt::thread::sleep(Duration::from_nanos(us * 1000));
    }
    fn dma_release(&mut self) {
        io::dma_release();
        io::device_fence();
    }
    fn dma_acquire(&mut self) {
        io::dma_acquire();
    }
    fn log(&mut self, args: core::fmt::Arguments<'_>) {
        println!("{args}");
    }
    fn step(&mut self, what: &str) {
        step(what);
    }
}

/// Halfword configuration store, so adjacent write-one-to-clear status is untouched.
unsafe fn store16(address: u64, value: u16) {
    // SAFETY: caller passes an aligned halfword in the owned Bluetooth or root ECAM page.
    unsafe {
        core::arch::asm!("strh {v:w}, [{a}]", v = in(reg) value as u32, a = in(reg) address, options(nostack, preserves_flags));
    }
    io::device_fence();
}

/// Sizes one 64-bit memory BAR and leaves it holding `bus`.
fn place_bar(config: u64, offset: u64, bus: u32, limit: u64) -> Result<u64, Error> {
    let original = io::read32(config + offset);
    io::write32(config + offset, u32::MAX);
    io::write32(config + offset + 4, u32::MAX);
    io::device_fence();
    let (low, high) = (io::read32(config + offset), io::read32(config + offset + 4));
    let size = (!((high as u64) << 32 | (low & !0xf) as u64)).wrapping_add(1);
    println!("apple-bluetoothd: BAR {offset:#x} was {original:#x} mask {high:#x}:{low:#x} size {size:#x}");
    if original & 7 != 4 || !size.is_power_of_two() || size > limit || bus as u64 % size != 0 {
        return Err(Error::NotSupported);
    }
    io::write32(config + offset, bus);
    io::write32(config + offset + 4, 0);
    io::device_fence();
    if io::read32(config + offset) & !0xf != bus || io::read32(config + offset + 4) != 0 {
        return Err(Error::Busy);
    }
    Ok(size)
}
/// The function's own set-up once the owner has opened the root port for it:
/// reset, BARs and COMMAND. Stateless, so it is repeated after a power cycle.
fn configure(config: u64) -> Result<(), Error> {
    if io::read32(config) != IDENTITY {
        println!("apple-bluetoothd: identity {:#x}", io::read32(config));
        return Err(Error::NotFound);
    }
    // No function-level reset. Linux's hci_bcm4377 resets the function first, but here that leaves BAR2
    // (the core's memory window) unanswered: every BAR2 read after it took an external abort and reset
    // the machine (results/apple-m2/bluetooth/run-1 to run-10), and without it BAR2 answers, the
    // firmware boots and HCI comes up (run-11). The function is fresh from the cold link at boot.
    // A restart on a running system needs another way to stop a running firmware.
    if io::read32(config) != IDENTITY {
        return Err(Error::NotFound);
    }
    step("size and place BARs");
    let bar0_size = place_bar(config, 0x10, BAR0_BUS, WINDOWS[2].2)?;
    let bar2_size = place_bar(config, 0x18, BAR2_BUS, WINDOWS[1].2)?;
    if bar0_size < 0x8000 || bar2_size < 0x400000 {
        return Err(Error::NotSupported);
    }
    step("enable memory decoding and bus mastering");
    // Memory decoding and bus mastering, INTx off: completions are polled.
    // SAFETY: COMMAND in the owned Bluetooth ECAM page.
    unsafe { store16(config + 4, 6 | 1 << 10) };
    println!(
        "apple-bluetoothd: BAR0 {bar0_size:#x} at {BAR0_BUS:#x}, BAR2 {bar2_size:#x} at {BAR2_BUS:#x}; command={:#x}",
        io::read32(config + 4) & 0xffff
    );
    Ok(())
}

/// The transport as the shared host's HCI link.
struct RingLink(transport::Device<BluetoothBus>);
impl Link for RingLink {
    fn send(&mut self, kind: PacketType, packet: &[u8]) -> bool {
        let kind = if kind == PacketType::Acl { Kind::Acl } else { Kind::Command };
        self.0.send(kind, packet).is_ok()
    }
    fn recv(&mut self) -> Option<(PacketType, Vec<u8>)> {
        loop {
            let packet = self.0.recv()?;
            match packet.kind {
                Kind::Event => return Some((PacketType::Event, packet.data)),
                Kind::Acl => return Some((PacketType::Acl, packet.data)),
                _ => {}
            }
        }
    }
    fn random(&mut self, out: &mut [u8]) {
        let _ = sys::random(out);
    }
}


fn session(
    bus: BluetoothBus,
    va: usize,
    loader: &Loader,
    controller: &mut Option<Controller<HostBackend<RingLink>>>,
    server: &mut Option<Server>,
    services: &mut Option<(Handle, bool)>,
    bonds: &mut Bonds,
    seat: &mut Seat,
    owner: Handle,
) -> Option<u32> {
    let firmware = transport::Firmware {
        code: loader.code,
        ptb: loader.ptb,
        calibration: &loader.calibration,
        bf_calibration: &loader.bf_calibration,
        address: loader.address,
    };
    // SAFETY: the forgotten region stays mapped here and at DMA_IOVA for the device; the
    // previous session's rings are dead once its firmware has lost power.
    let dma = unsafe { transport::Dma::new(va, DMA_IOVA, DMA_BYTES as usize) };
    let started = sys::clock();
    let mut device = match transport::Device::start(bus, dma, &firmware) {
        Ok(device) => device,
        Err(error) => {
            println!("apple-bluetoothd: start failed {error:?}");
            return None;
        }
    };
    println!("apple-bluetoothd: transport up in {} ms", (sys::clock() - started) / 1_000_000);
    if let Err(error) = device.setup(&firmware) {
        println!("apple-bluetoothd: set-up failed {error:?}");
        return None;
    }
    let mut backend = HostBackend::new(RingLink(device), BackendKind::AppleBcm4387, loader.address);
    // Paired devices: the last session's after a power cycle, else the store's.
    backend.restore_bonds(match controller {
        Some(controller) => controller.backend().bonds().to_vec(),
        None => bonds.load(),
    });
    let controller = match controller {
        Some(controller) => {
            *controller.backend() = backend;
            controller
        }
        None => controller.insert(Controller::new(backend)),
    };
    // A later run takes up the name its first run registered on the same admin connection.
    if let Some((handle, resumed)) = services.take() {
        // SAFETY: the bootstrap's handle, used only here.
        let admin = unsafe { OwnedHandle::from_raw(handle) };
        match if resumed { Server::resume(admin) } else { Server::register(admin) } {
            Ok(registered) => {
                println!("apple-bluetoothd: serving bluetooth/control");
                *server = Some(registered);
            }
            Err(error) => println!("apple-bluetoothd: control service not registered: {error:?}"),
        }
    }
    let mut wanted = true;
    loop {
        stop_if_asked();
        if link_going_down() {
            return None;
        }
        // The owner asks us to stop before the chip loses power.
        if let Some(generation) = quiesce_request(owner) {
            return Some(generation);
        }
        if let Err(error) = controller.backend().link().0.poll() {
            println!("apple-bluetoothd: transport failed {error:?}");
            return None;
        }
        controller.backend().poll(sys::clock());
        for notice in controller.backend().notices() {
            match notice {
                Notice::Ready(info) => println!(
                    "apple-bluetoothd: HCI ready: version={} revision={:#x} LMP={} company={:#x} subversion={:#x} ACL {}x{} LE ACL {}x{} public_address={}",
                    info.version.hci_version, info.version.hci_subversion, info.version.lmp_version,
                    info.version.company_id, info.version.lmp_subversion, info.buffer.acl_packets,
                    info.buffer.acl_length, info.le_buffer.acl_packets, info.le_buffer.acl_length,
                    info.public_address_set
                ),
                // Counts only: the device list goes to control clients, not the log.
                Notice::Discovered { le, classic, reports, .. } => {
                    println!("apple-bluetoothd: discovery: {le} LE and {classic} BR/EDR devices from {reports} reports")
                }
                Notice::Failed(failure) => println!("apple-bluetoothd: host failure {failure:?}"),
                Notice::Input(Some(inputs)) => println!(
                    "apple-bluetoothd: input device ready: keyboard {} mouse {}",
                    inputs.keyboard.is_some(), inputs.mouse.is_some()
                ),
                Notice::Input(None) => println!("apple-bluetoothd: input device has no boot reports; not used"),
            }
        }
        let served = server.as_mut().map_or(0, |s| s.poll(controller).requests);
        bonds.save_changes(controller.backend());
        let input = controller.backend().input();
        seat.deliver(&input);
        // Bluetooth switched off lets the power owner cut the chip's supply when Wi-Fi is off too.
        let on = controller.backend().power() != Power::Off;
        if on != wanted {
            wanted = on;
            send(owner, owner::WANTED, on as u32);
        }
        let quick = served != 0 || controller.backend().busy();
        // A held key repeats every 33 ms: wake often enough for it.
        dross_rt::thread::sleep(Duration::from_millis(if quick { 2 } else if seat.pending() { 5 } else { 20 }));
    }
}

/// The desktop's seat, which a paired keyboard's and mouse's reports go to as a USB one's do.
struct Seat {
    seat: Option<usbd::seat::Seat>,
    /// The keyboard's last report, against which the next one's changes are found.
    keyboard: [u8; 8],
    /// When a held key repeats next, or a packet the seat couldn't take is tried again.
    next: Option<u64>,
}
impl Seat {
    fn deliver(&mut self, input: &[Input]) {
        let Some(seat) = self.seat.as_mut() else { return };
        for event in input {
            match *event {
                Input::Keyboard(report) => {
                    seat.keyboard(&report, &self.keyboard);
                    self.keyboard = report;
                }
                Input::Mouse { buttons, dx, dy, wheel } => seat.mouse(buttons, dx, dy, wheel),
            }
        }
        if !input.is_empty() || self.next.is_some_and(|at| sys::clock() >= at) {
            self.next = seat.repeat();
        }
    }
    fn pending(&self) -> bool {
        self.next.is_some()
    }
}

/// Paired devices on the machine's own disk (fsd's private `bluetooth` store). Until the store has been read, nothing
/// is written to it: a pairing made while it is unavailable is kept in memory and saved, with what the store holds,
/// once it can be read.
struct Bonds {
    store: store::Files,
    read: bool,
}
impl Bonds {
    fn load(&mut self) -> Vec<(Device, Bond)> {
        match self.store.load() {
            Ok(bonds) => {
                self.read = true;
                println!("apple-bluetoothd: {} paired devices from the store", bonds.len());
                bonds
            }
            Err(error) => {
                println!("apple-bluetoothd: paired devices not read ({error}); new ones are kept until they can be saved");
                Vec::new()
            }
        }
    }
    fn save_changes(&mut self, backend: &mut HostBackend<RingLink>) {
        let Some(changed) = backend.changed_bonds().map(<[_]>::to_vec) else { return };
        let mut all = changed;
        if !self.read {
            for stored in self.load() {
                if !all.iter().any(|(d, _)| d.id == stored.0.id) && all.len() < oscar_bluetooth_control::MAX_PAIRED {
                    all.push(stored);
                }
            }
            if !self.read {
                return;
            }
            backend.restore_bonds(all.clone());
        }
        match self.store.save(&all) {
            Ok(()) => println!("apple-bluetoothd: {} paired devices saved", all.len()),
            Err(error) => println!("apple-bluetoothd: paired devices not saved ({error})"),
        }
    }
}

struct Loader {
    code: &'static [u8],
    ptb: &'static [u8],
    calibration: Vec<u8>,
    bf_calibration: Vec<u8>,
    address: Option<[u8; 6]>,
}
impl Loader {
    /// The kernel's `DBTDATA1` object: flags, address, the two calibration lengths, then the blobs.
    fn read(code: &'static [u8], ptb: &'static [u8], data: Option<Handle>) -> Result<Self, Error> {
        let mut loader = Self { code, ptb, calibration: Vec::new(), bf_calibration: Vec::new(), address: None };
        let Some(data) = data else { return Ok(loader) };
        // SAFETY: the bootstrap's handle, used only here.
        let memory = unsafe { Memory::from_raw(data) };
        let size = sys::mem_size(memory.as_handle().as_raw())?;
        let map = memory.map(0, size, vm::READ)?;
        // SAFETY: mapped just now, read-only, for `size` bytes; copied out below.
        let b = unsafe { core::slice::from_raw_parts(map.address() as *const u8, size as usize) };
        let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
        if b.len() < 28 || &b[..8] != b"DBTDATA1" || 28 + word(20) + word(24) > b.len() {
            return Err(Error::InvalidArgs);
        }
        if word(8) & 1 != 0 {
            loader.address = b[12..18].try_into().ok();
        }
        loader.calibration = b[28..28 + word(20)].to_vec();
        loader.bf_calibration = b[28 + word(20)..28 + word(20) + word(24)].to_vec();
        Ok(loader)
    }
}

fn run(b: &Bootstrap) -> Result<(), Error> {
    let owner = b.handle("owner").ok_or(Error::NotFound)?;
    let service = dross_rt::service::Service::from(b);
    let start = service.start();
    println!("apple-bluetoothd: run {start}{}", if service.supervised() { " as a service" } else { "" });
    // SAFETY: the one write, before any reader.
    unsafe { *core::ptr::addr_of_mut!(SERVICE) = Some(service) };
    // The firmware module, mapped for the life of the process.
    // SAFETY: init passes the module as a Memory handle we now own.
    let memory = unsafe { Memory::from_raw(b.handle("firmware").ok_or(Error::NotFound)?) };
    let size = sys::mem_size(memory.as_handle().as_raw())?;
    let map = memory.map(0, size, vm::READ)?;
    // SAFETY: the read-only mapping is never released.
    let module: &'static [u8] = unsafe { core::slice::from_raw_parts(map.address() as *const u8, size as usize) };
    core::mem::forget((map, memory));
    let (Some(code), Some(ptb)) = (part(module, 1), part(module, 2)) else {
        println!("apple-bluetoothd: firmware module incomplete");
        return Err(Error::InvalidArgs);
    };
    // The function's ECAM page and BAR room, and the loader's data.
    if let Some(cfg) = b.handle("cfg") {
        register_dependent(cfg);
    }
    let mut windows = Vec::new();
    for (name, base, size) in WINDOWS {
        // SAFETY: the bootstrap's handle, used only here; the mapping is kept for the process's life.
        let resource = unsafe { OwnedHandle::from_raw(b.handle(name).ok_or(Error::NotFound)?) };
        windows.push(Mapped::map(resource, base, size)?);
    }
    let loader = Loader::read(code, ptb, b.handle("data"))?;
    println!(
        "apple-bluetoothd: firmware code={} ptb={} calibration={} beamforming={} address={}",
        code.len(), ptb.len(), loader.calibration.len(), loader.bf_calibration.len(), loader.address.is_some()
    );
    let bus = BluetoothBus { config: windows[0].address, bar2: windows[1], bar0: windows[2] };
    CONFIG.store(bus.config, core::sync::atomic::Ordering::Relaxed);
    // The DMA region belongs to the owner, which mapped it for the device before any bus
    // mastering; it lends it to us (and to any later instance of this process).
    let mut va = lend_region(owner)?;
    // Then the owner brings Wi-Fi up and opens the root port before telling us to go.
    await_go(owner, &mut va)?;
    // The control service is registered once the controller is up (see `session`): a client that
    // connects to a provider that does not yet answer waits out its own deadline.
    let mut services = b.handle("services").map(|h| (h, start > 1));
    let mut server: Option<Server> = None;
    let mut controller: Option<Controller<HostBackend<RingLink>>> = None;
    // SAFETY: the bootstrap's handle, used only by the store.
    let mut seat = Seat {
        seat: b.handle("seat").map(|h| {
            usbd::seat::Seat::new(h, b.value_u64("width").unwrap_or(1) as u32, b.value_u64("height").unwrap_or(1) as u32)
        }),
        keyboard: [0; 8],
        next: None,
    };
    let mut bonds = Bonds { store: store::Files::new(b.handle("store").map(|h| unsafe { OwnedHandle::from_raw(h) }), start > 1), read: false };
    loop {
        if LINK_LOST.load(core::sync::atomic::Ordering::Acquire) {
            let g = await_go(owner, &mut va)?;
            println!("apple-bluetoothd: restarting with the new owner ({g})");
        }
        let stopping = match configure(bus.config) {
            Ok(()) => session(bus, va, &loader, &mut controller, &mut server, &mut services, &mut bonds, &mut seat, owner),
            Err(error) => {
                println!("apple-bluetoothd: function set-up failed {error:?}");
                None
            }
        };
        // The Wi-Fi owner died and its link is down: the next owner run powers the chip and maps a fresh
        // region; it lends that and says go once the chip is up, so Bluetooth comes back in the same boot.
        if LINK_LOST.load(core::sync::atomic::Ordering::Acquire) {
            continue;
        }
        // Either the owner asked us to stop, or the session failed and we wait for its next cycle.
        let generation = match stopping {
            Some(generation) => generation,
            None => match await_quiesce(owner)? {
                Some(generation) => generation,
                None => continue,
            },
        };
        // No more DMA and no more BAR access from here: only then may the rail be cut.
        // SAFETY: COMMAND in the owned ECAM page; memory decoding stays, bus mastering goes.
        unsafe { store16(bus.config + 4, 2 | 1 << 10) };
        send(owner, owner::QUIESCED, generation);
        println!("apple-bluetoothd: quiesced for power cycle {generation}");
        let g = await_go(owner, &mut va)?;
        println!("apple-bluetoothd: restarting after power cycle {g}");
    }
}

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("apple-bluetoothd bootstrap");
    let _ = sys::close(boot);
    match run(&b) {
        Ok(()) => 0,
        Err(error) => {
            println!("apple-bluetoothd: STOP {error:?}");
            1
        }
    }
}
