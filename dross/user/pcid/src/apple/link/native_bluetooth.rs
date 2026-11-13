// SPDX-License-Identifier: GPL-2.0-or-later
//! Bluetooth (01:00.1) beside Wi-Fi: map its DMA region before any bus
//! mastering, then reset the function, place its BARs above the Wi-Fi ones,
//! route its requester to the shared DART stream and run the BCM4387 transport
//! and the shared host (`bt-host`) on their own thread.
use super::*;
use apple_bluetooth::transport::{self, Bus, Kind};
use bt_host::{
    Address, Host, HostEvent, ScanConfig, Transport,
    hci::PacketType,
    host::{Config, DiscoveryConfig, State},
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
const SCAN_MS: u32 = 5000;

/// The DMA region, mapped before any endpoint may master the bus.
pub(super) struct Region {
    view: Mapping,
    _memory: Memory,
}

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
        // The device crashes if its BARs are touched within about 50 ms of the reset.
        dross_rt::thread::sleep(Duration::from_millis(100));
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
        let slot = (0..apple::RID2SID_ENTRIES as u64)
            .find(|i| io::read32(port + apple::RID2SID as u64 + 4 * i) & (1 << 31) == 0)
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
        dross_rt::thread::spawn(dross_rt::thread::ANY_CPU, move || run(bus, va, loader))?;
        Ok(())
    }
}

struct Loader {
    code: &'static [u8],
    ptb: &'static [u8],
    calibration: Vec<u8>,
    bf_calibration: Vec<u8>,
    address: Option<[u8; 6]>,
}

fn run(bus: BluetoothBus, va: usize, loader: Loader) {
    let firmware = transport::Firmware {
        code: loader.code,
        ptb: loader.ptb,
        calibration: &loader.calibration,
        bf_calibration: &loader.bf_calibration,
        address: loader.address,
    };
    // SAFETY: the forgotten region stays mapped here and at DMA_IOVA for the device.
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
    let mut host = Host::new(Config::default()).expect("default Bluetooth host configuration");
    let now = || sys::clock() / 1_000_000;
    let _ = host.start(now());
    let mut scanned = false;
    loop {
        if let Err(error) = device.poll() {
            println!("apple-pcie-link: Bluetooth transport failed {error:?}");
            return;
        }
        while let Some(packet) = device.recv() {
            let kind = match packet.kind {
                Kind::Event => PacketType::Event,
                Kind::Acl => PacketType::Acl,
                _ => continue,
            };
            if let Err(error) = host.handle_packet(now(), kind, &packet.data) {
                println!("apple-pcie-link: Bluetooth packet refused {error:?}");
            }
        }
        host.tick(now());
        while let Some(out) = host.poll_transmit() {
            let kind = if out.kind == PacketType::Acl { Kind::Acl } else { Kind::Command };
            if let Err(error) = device.send(kind, &out.bytes) {
                println!("apple-pcie-link: Bluetooth send failed {error:?}");
            }
        }
        while let Some(event) = host.poll_event() {
            match event {
                HostEvent::Ready(info) => {
                    println!(
                        "apple-pcie-link: Bluetooth HCI ready: version={} revision={:#x} LMP={} company={:#x} subversion={:#x} ACL {}x{} LE ACL {}x{} public_address={}",
                        info.version.hci_version, info.version.hci_subversion, info.version.lmp_version,
                        info.version.company_id, info.version.lmp_subversion, info.buffer.acl_packets,
                        info.buffer.acl_length, info.le_buffer.acl_packets, info.le_buffer.acl_length,
                        info.public_address_set
                    );
                    let mut random = [0u8; 6];
                    let _ = sys::random(&mut random);
                    if let Some(address) = Address::random_static(random) {
                        let _ = host.set_random_address(now(), address);
                    }
                }
                HostEvent::RandomAddressSet if !scanned => {
                    scanned = true;
                    let mut key = [0u8; 16];
                    let _ = sys::random(&mut key);
                    if let Err(error) = host.start_scan(now(), ScanConfig::new(SCAN_MS, None, key)) {
                        println!("apple-pcie-link: Bluetooth scan not started {error:?}");
                    }
                }
                HostEvent::ScanComplete(summary) => {
                    println!(
                        "apple-pcie-link: Bluetooth LE passive scan: reports={} advertisers={} rssi={:?} rejected={} in {} ms",
                        summary.reports, summary.distinct, summary.rssi.map(|r| (r.min, r.median, r.max)),
                        summary.rejected_events, summary.elapsed_ms
                    );
                    // Then the device list: an active LE scan and a BR/EDR inquiry. Nothing is connected.
                    if let Err(error) = host.start_discovery(now(), DiscoveryConfig::new()) {
                        println!("apple-pcie-link: Bluetooth discovery not started {error:?}");
                    }
                }
                HostEvent::DiscoveryComplete { devices, dropped } => {
                    let count = |t: Transport| devices.iter().filter(|d| d.transport == t).count();
                    println!(
                        "apple-pcie-link: Bluetooth discovery: {} LE and {} BR/EDR devices, {} named, {} input, {dropped} dropped",
                        count(Transport::Le), count(Transport::Classic),
                        devices.iter().filter(|d| d.name.is_some()).count(),
                        devices.iter().filter(|d| d.is_input()).count()
                    );
                    for d in &devices {
                        let a = d.address.0;
                        println!(
                            "apple-pcie-link: Bluetooth device {} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} type={} rssi={:?} connectable={} input={} appearance={:x?} class={:x?} name={:?}",
                            if d.transport == Transport::Le { "LE" } else { "BR/EDR" },
                            a[5], a[4], a[3], a[2], a[1], a[0], d.address_type, d.rssi, d.connectable, d.is_input(),
                            d.appearance, d.class_of_device, d.name
                        );
                    }
                }
                HostEvent::Failed(failure) => println!("apple-pcie-link: Bluetooth host failure {failure:?}"),
                _ => {}
            }
        }
        let idle = host.state() == State::Ready && scanned;
        dross_rt::thread::sleep(Duration::from_millis(if idle { 20 } else { 2 }));
    }
}
