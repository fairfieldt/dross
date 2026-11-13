// SPDX-License-Identifier: GPL-2.0-or-later
//! Bluetooth (01:00.1) beside Wi-Fi: map its DMA region before any bus
//! mastering, then reset the function, place its BARs above the Wi-Fi ones,
//! route its requester to the shared DART stream and run the BCM4387 transport
//! and the shared host (`bt-host`) on their own thread.
use super::*;
use apple_bluetooth::transport::{self, Bus, Kind};
use bt_host::hci::PacketType;
use oscar_bluetooth_control::{
    BackendKind, Power,
    service::Backend,
    host::{HostBackend, Link, Notice},
    server::Server,
    service::Controller,
};

/// Rings, buffers and the firmware image, mapped for the device here.
const DMA_IOVA: u64 = 0x400000;
const DMA_BYTES: u64 = 2 << 20;
/// PCI bus addresses for the Bluetooth BARs; the CPU sees them 0x6_0000_0000 higher.
const BAR2_BUS: u32 = 0xc200_0000;
const BAR0_BUS: u32 = 0xc300_0000;
/// Root port memory base/limit covering c0000000..c30fffff.
const ROOT_MEMORY: u32 = 0xc300_c000;
const IDENTITY: u32 = 0x5f71_14e4;
/// Bluetooth's first chip access, by uptime (see `run`).
const START_NS: u64 = 45_000_000_000;

/// The DMA region, mapped before any endpoint may master the bus.
pub(super) struct Region {
    view: Mapping,
    _memory: Memory,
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
            println!("apple-pcie-link: Bluetooth window {base:#x} rejected kind={} size={} base={:#x}", r[0], r[2], r[5]);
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
    println!("apple-pcie-link: Bluetooth BAR {offset:#x} was {original:#x} mask {high:#x}:{low:#x} size {size:#x}");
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

/// Function set-up after link training: reset, BARs, the root port's memory
/// window, the requester's DART route and COMMAND. It holds no state, so the
/// same call re-applies everything after the chip has been power cycled;
/// firmware start is separate (`run`).
pub(super) fn configure(config: u64, port: u64, root: u64) -> Result<(), Error> {
    if io::read32(config) != IDENTITY {
        println!("apple-pcie-link: Bluetooth identity {:#x}", io::read32(config));
        return Err(Error::NotFound);
    }
    // pci_reset_function: a function-level reset where the device offers one.
    let mut at = io::read32(config + 0x34) & 0xfc;
    let mut hops = 0;
    while at != 0 && hops < 48 && io::read32(config + at as u64) & 0xff != 0x10 {
        at = (io::read32(config + at as u64) >> 8) & 0xfc;
        hops += 1;
    }
    let flr = at != 0 && hops < 48 && io::read32(config + at as u64 + 4) & (1 << 28) != 0;
    if flr {
        let control = io::read32(config + at as u64 + 8) as u16;
        // SAFETY: Device Control in the owned Bluetooth ECAM page.
        unsafe { store16(config + at as u64 + 8, control | 1 << 15) };
    }
    println!("apple-pcie-link: Bluetooth express capability at {at:#x}, function reset={flr}");
    // Linux waits 100 ms inside the function reset and the driver another 100 ms, because the device
    // fails if its BARs are touched too early. With 100 ms in all, BAR0 answered and the first BAR2
    // read took an external abort (results/apple-m2/bluetooth/run-1).
    dross_rt::thread::sleep(Duration::from_millis(250));
    if io::read32(config) != IDENTITY {
        return Err(Error::NotFound);
    }
    let bar0_size = place_bar(config, 0x10, BAR0_BUS, BT_WINDOWS[2].2)?;
    let bar2_size = place_bar(config, 0x18, BAR2_BUS, BT_WINDOWS[1].2)?;
    if bar0_size < 0x8000 || bar2_size < 0x400000 {
        return Err(Error::NotSupported);
    }
    io::write32(root + 0x20, ROOT_MEMORY);
    io::device_fence();
    // apple_pcie_add_device: the Bluetooth requester (bus 1, 00.1) shares DART stream 0.
    // Its own entry again after a power cycle, else the first free one.
    let entry = |i: &u64| io::read32(port + apple::RID2SID as u64 + 4 * i);
    let slot = (0..apple::RID2SID_ENTRIES as u64)
        .find(|i| entry(i) == (1 << 31) | 0x101)
        .or_else(|| (0..apple::RID2SID_ENTRIES as u64).find(|i| entry(i) & (1 << 31) == 0))
        .ok_or(Error::NoResources)?;
    io::write32(port + apple::RID2SID as u64 + 4 * slot, (1 << 31) | 0x101);
    io::device_fence();
    let route = io::read32(port + apple::RID2SID as u64 + 4 * slot);
    // Memory decoding and bus mastering, INTx off: completions are polled.
    // SAFETY: COMMAND in the owned Bluetooth ECAM page.
    unsafe { store16(config + 4, 6 | 1 << 10) };
    println!(
        "apple-pcie-link: Bluetooth BAR0 {bar0_size:#x} at {BAR0_BUS:#x}, BAR2 {bar2_size:#x} at {BAR2_BUS:#x}; root memory={:#x} RID2SID[{slot}]={route:#x} command={:#x}",
        io::read32(root + 0x20),
        io::read32(config + 4) & 0xffff
    );
    if route != (1 << 31) | 0x101 || io::read32(root + 0x20) != ROOT_MEMORY {
        return Err(Error::Busy);
    }
    Ok(())
}

impl<P: PinCtrl> Native<P> {
    /// Maps the Bluetooth DMA region. The kernel's map check needs both
    /// functions' inherited configuration, so this precedes every BAR, route
    /// and bus-master change.
    pub(super) fn bluetooth_map(&mut self) -> Option<Region> {
        self.bt_firmware.as_ref()?;
        let result = (|| -> Result<Region, Error> {
            let memory = Memory::create(DMA_BYTES, vm::CONTIGUOUS)?;
            let view = memory.map(0, DMA_BYTES, vm::READ | vm::WRITE)?;
            self.dma.as_mut().ok_or(Error::NotFound)?.map_extra(&memory, DMA_BYTES, DMA_IOVA)?;
            Ok(Region { view, _memory: memory })
        })();
        match result {
            Ok(region) => {
                println!("apple-pcie-link: Bluetooth DMA {DMA_BYTES:#x} bytes at IOVA {DMA_IOVA:#x}");
                Some(region)
            }
            Err(error) => {
                println!("apple-pcie-link: Bluetooth DMA map failed {error:?}; Bluetooth stays off");
                None
            }
        }
    }

    /// Brings the function up and starts the Bluetooth thread. Wi-Fi keeps
    /// running whatever happens here.
    pub(super) fn bluetooth_start(&mut self, region: Region) {
        if let Err(error) = self.bluetooth_inner(region) {
            println!("apple-pcie-link: Bluetooth STOP {error:?}");
        }
    }

    fn bluetooth_inner(&mut self, region: Region) -> Result<(), Error> {
        let firmware = self.bt_firmware.take().ok_or(Error::NotFound)?;
        // SAFETY: init passes the module as a Memory handle we now own.
        let memory = unsafe { Memory::from_raw(firmware.into_raw()) };
        let size = sys::mem_size(memory.as_handle().as_raw())?;
        let map = memory.map(0, size, vm::READ)?;
        // SAFETY: the read-only mapping is kept for the life of the process.
        let module: &'static [u8] = unsafe { core::slice::from_raw_parts(map.address() as *const u8, size as usize) };
        core::mem::forget((map, memory));
        let (Some(code), Some(ptb)) = (part(module, 1), part(module, 2)) else {
            println!("apple-pcie-link: Bluetooth firmware module incomplete");
            return Err(Error::InvalidArgs);
        };
        let mut windows = core::mem::take(&mut self.bt_windows);
        if windows.len() != BT_WINDOWS.len() {
            return Err(Error::NotFound);
        }
        let bar0_window = windows.pop().unwrap();
        let bar2_window = windows.pop().unwrap();
        let config = Mapped::map(windows.pop().unwrap(), BT_WINDOWS[0].1, BT_WINDOWS[0].2)?.address;
        let (port, root) = (self.pages[0].view.address(), self.pages[2].view.address());
        let bus = BluetoothBus {
            config,
            bar2: Mapped::map(bar2_window, BT_WINDOWS[1].1, BT_WINDOWS[1].2)?,
            bar0: Mapped::map(bar0_window, BT_WINDOWS[2].1, BT_WINDOWS[2].2)?,
        };
        let va = region.view.address() as usize;
        core::mem::forget(region);
        let loader = Loader {
            code,
            ptb,
            calibration: self.bt_cal.take().unwrap_or_default(),
            bf_calibration: self.bt_bf_cal.take().unwrap_or_default(),
            address: self.bt_address,
        };
        println!(
            "apple-pcie-link: Bluetooth firmware code={} ptb={} calibration={} beamforming={} address={}",
            code.len(), ptb.len(), loader.calibration.len(), loader.bf_calibration.len(), loader.address.is_some()
        );
        let services = self.bt_services.take().map(Shared);
        dross_rt::thread::spawn(dross_rt::thread::ANY_CPU, move || run(bus, (port, root), va, loader, services.map(|s| s.0)))?;
        Ok(())
    }
}

/// A handle moved to the Bluetooth thread, its only user from then on.
struct Shared(OwnedHandle);
// SAFETY: a kernel handle is usable from any thread of the process.
unsafe impl Send for Shared {}

struct Loader {
    code: &'static [u8],
    ptb: &'static [u8],
    calibration: Vec<u8>,
    bf_calibration: Vec<u8>,
    address: Option<[u8; 6]>,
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

fn run(bus: BluetoothBus, (port, root): (u64, u64), va: usize, loader: Loader, services: Option<OwnedHandle>) {
    use super::chip_power::Function;
    let chip = &super::wifi::CHIP;
    chip.set_wanted(Function::Bluetooth, true);
    // While Bluetooth bring-up can still fault this process, let Wi-Fi join and prove its
    // connection first, so each boot still shows whether Wi-Fi is unaffected.
    let now = sys::clock();
    if now < START_NS {
        println!("apple-pcie-link: Bluetooth starts at {} s uptime", START_NS / 1_000_000_000);
        dross_rt::thread::sleep_until(Deadline::at_monotonic_ns(START_NS));
    }
    // The root port and its routes are written here once; Wi-Fi's thread only reads them at this point.
    if let Err(error) = configure(bus.config, port, root) {
        println!("apple-pcie-link: Bluetooth STOP {error:?}");
        chip.set_wanted(Function::Bluetooth, false);
        return;
    }
    // After a chip power cycle the power owner re-applies this set-up before releasing us.
    chip.on_restore(
        |config, port, root| match configure(config, port, root) {
            Ok(()) => true,
            Err(error) => {
                println!("apple-pcie-link: Bluetooth set-up after power cycle failed {error:?}");
                false
            }
        },
        bus.config,
    );
    let mut server = match services.map(Server::register) {
        Some(Ok(server)) => {
            println!("apple-pcie-link: Bluetooth serving bluetooth/control");
            Some(server)
        }
        Some(Err(error)) => {
            println!("apple-pcie-link: Bluetooth control service not registered: {error:?}");
            None
        }
        None => None,
    };
    let mut controller: Option<Controller<HostBackend<RingLink>>> = None;
    loop {
        let generation = chip.generation();
        session(bus, va, &loader, &mut controller, &mut server, generation);
        // The chip is about to lose power (or the transport failed and waits for that): no more
        // DMA from this function, then tell the power owner.
        while chip.generation() == generation {
            dross_rt::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: COMMAND in the owned Bluetooth ECAM page; memory decoding stays, bus mastering goes.
        unsafe { store16(bus.config + 4, 2 | 1 << 10) };
        let next = chip.generation();
        chip.quiesced(Function::Bluetooth, next);
        println!("apple-pcie-link: Bluetooth quiesced for power cycle {next}");
        while !chip.wait_powered(next, sys::clock() + 60_000_000_000) {}
        println!("apple-pcie-link: Bluetooth restarting after power cycle {next}");
    }
}

/// One life of the firmware: boot it, serve until the power generation changes
/// or the transport fails.
fn session(
    bus: BluetoothBus,
    va: usize,
    loader: &Loader,
    controller: &mut Option<Controller<HostBackend<RingLink>>>,
    server: &mut Option<Server>,
    generation: u32,
) {
    use super::chip_power::Function;
    let chip = &super::wifi::CHIP;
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
            println!("apple-pcie-link: Bluetooth start failed {error:?}");
            return;
        }
    };
    println!("apple-pcie-link: Bluetooth transport up in {} ms", (sys::clock() - started) / 1_000_000);
    if let Err(error) = device.setup(&firmware) {
        println!("apple-pcie-link: Bluetooth set-up failed {error:?}");
        return;
    }
    let backend = HostBackend::new(RingLink(device), BackendKind::AppleBcm4387, loader.address);
    let controller = match controller {
        Some(controller) => {
            *controller.backend() = backend;
            controller
        }
        None => controller.insert(Controller::new(backend)),
    };
    let mut wanted = true;
    while chip.generation() == generation {
        if let Err(error) = controller.backend().link().0.poll() {
            println!("apple-pcie-link: Bluetooth transport failed {error:?}");
            return;
        }
        controller.backend().poll(sys::clock());
        for notice in controller.backend().notices() {
            match notice {
                Notice::Ready(info) => println!(
                    "apple-pcie-link: Bluetooth HCI ready: version={} revision={:#x} LMP={} company={:#x} subversion={:#x} ACL {}x{} LE ACL {}x{} public_address={}",
                    info.version.hci_version, info.version.hci_subversion, info.version.lmp_version,
                    info.version.company_id, info.version.lmp_subversion, info.buffer.acl_packets,
                    info.buffer.acl_length, info.le_buffer.acl_packets, info.le_buffer.acl_length,
                    info.public_address_set
                ),
                // Counts only: the device list goes to control clients, not the log.
                Notice::Discovered { le, classic } => {
                    println!("apple-pcie-link: Bluetooth discovery: {le} LE and {classic} BR/EDR devices")
                }
                Notice::Failed(failure) => println!("apple-pcie-link: Bluetooth host failure {failure:?}"),
            }
        }
        let served = server.as_mut().map_or(0, |s| s.poll(controller).requests);
        // Bluetooth switched off lets the power owner cut the chip's supply when Wi-Fi is off too.
        let on = controller.backend().power() != Power::Off;
        if on != wanted {
            wanted = on;
            chip.set_wanted(Function::Bluetooth, on);
        }
        let quick = served != 0 || controller.backend().busy();
        dross_rt::thread::sleep(Duration::from_millis(if quick { 2 } else { 20 }));
    }
}
