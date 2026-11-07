//! Native FU740 PCIe/Cedar probe. Requires firmware's `pci enum` first.
#![no_std]
extern crate alloc;
use alloc::{format, vec::Vec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use gpud_platform::{atom, cedar};
use pcid::designware::{self, Host};
mod scanout;
mod acceleration;
mod presenter;
mod pci_broker;
mod clocks;
pub use clocks::ClockSampler;
pub use pci_broker::PciBroker;
pub use presenter::Presenter;
mod usb;
mod usb_host;
pub mod hotplug;
mod storage;
pub use usb_host::UsbHost;

struct Mapping {
    memory: Handle,
    base: u64,
    len: u64,
}
impl Mapping {
    fn new(resource: Handle, phys: u64, len: u64, write: bool) -> Self {
        let memory = sys::mem_physical(resource, phys, len).expect("device memory capability");
        let base = sys::vm_map(
            memory,
            0,
            len,
            0,
            vm::READ | if write { vm::WRITE } else { 0 },
        )
        .expect("device mapping");
        Self { memory, base, len }
    }
    fn read(&self, offset: u32) -> u32 {
        assert!(offset % 4 == 0 && (offset as u64) < self.len);
        designware::fence();
        let result = unsafe { ((self.base + offset as u64) as *const u32).read_volatile() };
        designware::fence();
        result
    }
    /// Every word of the mapping, in one ordered burst.
    fn fill(&self, value: u32) {
        designware::fence();
        for word in 0..self.len / 4 {
            unsafe { ((self.base + word * 4) as *mut u32).write_volatile(value) };
        }
        designware::fence();
    }
    fn write(&self, offset: u32, value: u32) {
        assert!(offset % 4 == 0 && (offset as u64) < self.len);
        designware::fence();
        unsafe {
            ((self.base + offset as u64) as *mut u32).write_volatile(value);
        }
        designware::fence();
    }
    fn byte(&self, offset: usize) -> u8 {
        assert!((offset as u64) < self.len);
        designware::fence();
        let result = unsafe { ((self.base + offset as u64) as *const u8).read_volatile() };
        designware::fence();
        result
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        sys::vm_unmap(self.base, self.len).expect("unmap device");
        sys::close(self.memory).expect("close device memory");
    }
}
fn pair(boot: &Bootstrap, key: &str) -> (u64, u64) {
    let mut v = boot
        .value(key)
        .expect("resource descriptor")
        .split_whitespace()
        .map(|s| u64::from_str_radix(s.strip_prefix("0x").unwrap(), 16).unwrap());
    (v.next().unwrap(), v.next().unwrap())
}
fn bar_address(host: &mut Host, bdf: u16, bar: u16) -> u64 {
    let lo = host.read32(bdf, 0x10 + 4 * bar).unwrap();
    assert_eq!(lo & 1, 0, "memory BAR required");
    let hi = if lo & 6 == 4 {
        host.read32(bdf, 0x14 + 4 * bar).unwrap()
    } else {
        0
    };
    ((hi as u64) << 32) | (lo as u64 & !15)
}
struct Rom<'a> {
    host: &'a mut Host,
    bdf: u16,
    mmio: &'a Mapping,
    rom: &'a Mapping,
}
impl cedar::RomAccess for Rom<'_> {
    fn config_read(&mut self, offset: u16) -> gpud_platform::Result<u32> {
        self.host
            .read32(self.bdf, offset)
            .map_err(|e| gpud_platform::Error::Invalid(format!("PCI read: {e:?}")))
    }
    fn config_write(&mut self, offset: u16, value: u32) -> gpud_platform::Result<()> {
        self.host
            .write32(self.bdf, offset, value)
            .map_err(|e| gpud_platform::Error::Invalid(format!("PCI write: {e:?}")))
    }
    fn register_read(&mut self, offset: u32) -> u32 {
        self.mmio.read(offset)
    }
    fn register_write(&mut self, offset: u32, value: u32) {
        self.mmio.write(offset, value);
    }
    fn rom_byte(&mut self, offset: usize) -> u8 {
        self.rom.byte(offset)
    }
}
struct AtomCard<'a> {
    mmio: &'a Mapping,
    table: usize,
    offset: usize,
}
impl atom::execute::Hardware for AtomCard<'_> {
    fn read(&mut self, register: u32) -> gpud_platform::Result<u32> {
        if register as u64 >= cedar::REGISTER_BYTES / 4 {
            return Err(gpud_platform::Error::Invalid(format!(
                "ATOM register {register:#x}"
            )));
        }
        Ok(self.mmio.read(register * 4))
    }
    fn write(&mut self, register: u32, value: u32) -> gpud_platform::Result<()> {
        if register as u64 >= cedar::REGISTER_BYTES / 4 {
            return Err(gpud_platform::Error::Invalid(format!(
                "ATOM register {register:#x}"
            )));
        }
        self.mmio.write(register * 4, value);
        Ok(())
    }
    fn now_ns(&mut self) -> u64 {
        sys::clock()
    }
    fn delay_us(&mut self, us: u32) -> gpud_platform::Result<()> {
        if us >= 1000 {
            dross_rt::thread::sleep(dross_rt::deadline::Duration::from_nanos(us as u64 * 1000));
        } else {
            let end = sys::clock() + us as u64 * 1000;
            while sys::clock() < end {
                core::hint::spin_loop();
            }
        }
        Ok(())
    }
    fn location(&mut self, table: usize, offset: usize) {
        self.table = table;
        self.offset = offset;
    }
}
fn probe(boot: &Bootstrap) -> Framebuffer {
    let (dbi_phys, dbi_len) = pair(boot, "dbi");
    let (config_phys, config_len) = pair(boot, "config");
    let dbi = Mapping::new(
        boot.handle("resource/dbi").unwrap(),
        dbi_phys,
        dbi_len,
        true,
    );
    let config = Mapping::new(
        boot.handle("resource/config").unwrap(),
        config_phys,
        config_len,
        true,
    );
    let mut host = unsafe { Host::claim(dbi.base, config.base, config_phys) }
        .expect("firmware PCIe link/iATU; run pci enum in U-Boot before booti");
    let link = dbi.read(0x80);
    println!(
        "rv-gpu: firmware PCIe link gen{} x{}",
        (link >> 16) & 15,
        (link >> 20) & 63
    );
    pci_broker::assign_windows(boot, &mut host);
    let count = boot.value_u64("windows").unwrap() as usize;
    let mut windows = Vec::new();
    for i in 0..count {
        let key = format!("window/{i}");
        let (cpu, size) = pair(boot, &key);
        let bus = boot.value_u64(&format!("bus-window/{i}")).unwrap();
        windows.push((
            bus,
            cpu,
            size,
            boot.handle(&format!("resource/{key}")).unwrap(),
        ));
    }
    let mapping = |address, len, write| {
        let (phys, resource) = windows
            .iter()
            .find_map(|&(bus, cpu, size, resource)| {
                designware::translate(bus, cpu, size, address, len).map(|phys| (phys, resource))
            })
            .expect("BAR outside delegated PCI memory windows");
        Mapping::new(resource, phys, len, write)
    };
    // Follow firmware's assigned bridge buses without changing bus numbers/BARs.
    let mut buses = [false; 256];
    buses[0] = true;
    let mut gpu = None;
    let mut bridges = Vec::new();
    let mut usb = Vec::new();
    for bus in 0..256u16 {
        if !buses[bus as usize] {
            continue;
        }
        for device in 0..32u16 {
            for function in 0..8u16 {
                let bdf = bus << 8 | device << 3 | function;
                let id = host.read32(bdf, 0).expect("PCI config read");
                if id & 0xffff == 0xffff {
                    if function == 0 {
                        break;
                    } else {
                        continue;
                    }
                }
                let class = host.read32(bdf, 8).unwrap() >> 8;
                let header = host.read32(bdf, 12).unwrap() >> 16 & 255;
                println!(
                    "rv-gpu: PCI {:02x}:{:02x}.{} {:04x}:{:04x} class {:06x}",
                    bus,
                    device,
                    function,
                    id & 0xffff,
                    id >> 16,
                    class
                );
                if class >> 8 == 0x0604 {
                    if let Some(port) = pcid::port::read(|at| host.read32(bdf, at).unwrap()) {
                        println!("rv-gpu: PCI {:02x}:{:02x}.{} {port}", bus, device, function);
                    }
                    let routing = host.read32(bdf, 0x18).unwrap();
                    let secondary = (routing >> 8 & 255) as usize;
                    let subordinate = (routing >> 16 & 255) as usize;
                    bridges.push((bdf,secondary,subordinate));
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                    }
                }
                if id == cedar::ID {
                    gpu = Some(bdf);
                }
                if class == 0x0c0330 {
                    usb.push(bdf);
                }
                if function == 0 && header & 128 == 0 {
                    break;
                }
            }
        }
    }
    for bdf in usb {
        if host.read32(bdf, 4).unwrap() & 2 == 0 {
            println!("rv-gpu: xHCI {bdf:04x} memory decoding disabled; registers skipped");
            continue;
        }
        let registers = mapping(bar_address(&mut host, bdf, 0), 4096, false);
        let version = registers.read(0);
        let caplen = version & 255;
        assert!(
            caplen >= 0x20 && caplen <= 0x100 && caplen % 4 == 0,
            "xHCI capability length"
        );
        let hcs = registers.read(4);
        println!(
            "rv-gpu: xHCI {bdf:04x} version {:04x}, {} slots, {} ports, 64-bit DMA {}, command {:#010x}, status {:#010x}",
            version >> 16,
            hcs & 255,
            hcs >> 24,
            registers.read(0x10) & 1,
            registers.read(caplen),
            registers.read(caplen + 4)
        );
        println!("rv-gpu: xHCI registers inspected; DMA and controller start not enabled");
    }
    let bdf = gpu.expect("Cedar 1002:68f9 not found");
    // Interleaved reads exercise config-aperture retargeting.
    assert_eq!(host.read32(0, 0).unwrap() & 0xffff, 0xf15e);
    assert_eq!(host.read32(bdf, 0).unwrap(), cedar::ID);
    assert_ne!(
        host.read32(bdf, 4).unwrap() & 2,
        0,
        "PCI memory decoding disabled"
    );
    let mmio_bus = bar_address(&mut host, bdf, 2);
    let vram_bus = bar_address(&mut host, bdf, 0);
    println!("rv-gpu: Cedar register BAR {mmio_bus:#x}, VRAM BAR {vram_bus:#x}");
    let mmio = mapping(mmio_bus, cedar::REGISTER_BYTES, true);
    let state = cedar::snapshot(|offset| mmio.read(offset));
    assert_ne!(state.vram_mib, u32::MAX, "registers not reachable");
    println!(
        "rv-gpu: Cedar VRAM {} MiB, MC framebuffer {:#010x}",
        state.vram_mib, state.framebuffer_location
    );
    for (i, display) in state.displays.iter().enumerate() {
        println!(
            "rv-gpu: CRTC{i} control {:#010x}, graphics {}, format {:#010x}, surface {:#x}, pitch {}",
            display.control,
            display.graphics_enable,
            display.format,
            display.surface,
            display.pitch
        );
    }
    let (vram_cpu, vram_resource) = windows
        .iter()
        .find_map(|&(bus, cpu, size, resource)| {
            designware::translate(bus, cpu, size, vram_bus, VRAM_APERTURE).map(|phys| (phys, resource))
        })
        .expect("VRAM BAR outside delegated PCI memory windows");
    let vram = mapping(vram_bus, 4096, false);
    println!("rv-gpu: VRAM aperture first dword {:#010x}", vram.read(0));
    println!("rv-gpu: native PCIe and Cedar register probe PASS");
    let rom_bar = host.read32(bdf, 0x30).unwrap();
    assert_ne!(rom_bar & !0x7ff, 0, "ROM BAR not assigned by firmware");
    let rom_map = mapping((rom_bar & !0x7ff) as u64, 128 * 1024, false);
    let rom_bytes = cedar::read_rom(&mut Rom {
        host: &mut host,
        bdf,
        mmio: &mmio,
        rom: &rom_map,
    })
    .expect("read Cedar ROM");
    assert_eq!(
        host.read32(bdf, 0x30).unwrap(),
        rom_bar,
        "ROM decoding restoration"
    );
    assert_eq!(
        cedar::snapshot(|offset| mmio.read(offset)),
        state,
        "GPU probe state restoration"
    );
    println!("rv-gpu: ROM {} bytes, CRC32 {:08x}", rom_bytes.len(), atom::crc32(&rom_bytes));
    let image = atom::Image::parse(&rom_bytes, 0x1002, 0x68f9).expect("validate this card's ROM");
    let info = gpud_platform::vbios::atom_info(image.bytes()).unwrap();
    println!("rv-gpu: ATOM BIOS {}", info.part_number);
    let clocks = image.default_clocks().expect("ATOM default clocks");
    println!(
        "rv-gpu: ATOM default engine {} kHz, memory {} kHz",
        clocks.engine_10khz as u64 * 10,
        clocks.memory_10khz as u64 * 10
    );
    let init = image.command(0).unwrap().expect("ASIC_Init table");
    println!(
        "rv-gpu: ASIC_Init {}.{}, {} bytes, workspace {} dwords, parameters {} bytes",
        init.table.format,
        init.table.revision,
        init.table.bytes.len(),
        init.workspace_dwords,
        init.parameter_bytes
    );
    println!("rv-gpu: native PCIe and Cedar ROM probe PASS");
    let plan = atom::execute::Plan::compile(&image, 0).expect("ATOM command preflight");
    plan.validate_parameters(16).expect("ATOM frame preflight");
    println!(
        "rv-gpu: ATOM preflight passed for {} tables",
        plan.table_count()
    );
    let command = host.read32(bdf, 4).unwrap() as u16;
    host.write16(bdf, 4, command & !4)
        .expect("disable PCI bus mastering");
    let mut params = [0u32; 16];
    params[0] = clocks.engine_10khz;
    params[1] = clocks.memory_10khz;
    let mut hardware = AtomCard {
        mmio: &mmio,
        table: 0,
        offset: 0,
    };
    println!("rv-gpu: running ASIC_Init with PCI bus mastering disabled");
    let result = plan.execute(&mut hardware, &mut params);
    if let Err(e) = &result {
        println!(
            "rv-gpu: ATOM failed in table {} at {:#x}: {e}",
            hardware.table, hardware.offset
        );
    }
    host.write16(bdf, 4, command & !4)
        .expect("keep PCI bus mastering disabled");
    let stats = result.expect("ASIC_Init");
    println!(
        "rv-gpu: ASIC_Init completed: {} instructions, {} register writes, {} ms",
        stats.instructions,
        stats.writes,
        stats.elapsed_ns / 1_000_000
    );
    let after = cedar::snapshot(|offset| mmio.read(offset));
    println!(
        "rv-gpu: initialized VRAM {} MiB, MC framebuffer {:#010x}",
        after.vram_mib, after.framebuffer_location
    );
    assert!(
        after.vram_mib >= 32 && after.vram_mib <= 8192,
        "Cedar memory size after initialization"
    );
    let test = mapping(vram_bus + 16 * 1024 * 1024, 4096, true);
    let saved: Vec<u32> = (0..1024).map(|i| test.read(i * 4)).collect();
    for i in 0..1024 {
        test.write(i * 4, 0xa5c30000u32 ^ i);
    }
    let passed = (0..1024).all(|i| test.read(i * 4) == 0xa5c30000u32 ^ i);
    for (i, &value) in saved.iter().enumerate() {
        test.write(i as u32 * 4, value);
    }
    assert!(passed, "Cedar VRAM CPU write/readback");
    println!("rv-gpu: Cedar ASIC initialization and VRAM readback PASS");
    let connectors = atom::display::connectors(&image).expect("ATOM connector wiring");
    for c in &connectors {
        println!(
            "rv-gpu: connector {:#06x}, encoder {:#06x}, device {:#x}, DDC {:?}, HPD {:?}",
            c.object, c.encoder, c.device, c.i2c, c.hpd
        );
    }
    let hdmi = connectors
        .iter()
        .find(|c| c.hdmi())
        .expect("HDMI connector in ROM");
    let line = hdmi
        .i2c
        .filter(|v| v & 0x80 != 0)
        .expect("hardware HDMI DDC");
    let i2c = image
        .command(54)
        .unwrap()
        .expect("ProcessI2cChannelTransaction");
    assert_eq!(
        (i2c.table.format, i2c.table.revision),
        (1, 1),
        "I2C command ABI"
    );
    let i2c = atom::execute::Plan::compile(&image, 54).expect("I2C command preflight");
    let edid = read_edid(&i2c, &mut hardware, line);
    let cta = if edid.is_some_and(|edid| edid[126] > 0) {
        match atom::ddc::read_cta_extension(&i2c, &mut hardware, line) {
            Ok(cta) => {
                for (i, chunk) in cta.chunks_exact(16).enumerate() {
                    println!("rv-gpu: CTA {:02x} {:02x?}", i * 16, chunk);
                }
                Some(cta)
            }
            Err(error) => { println!("rv-gpu: CTA read unavailable: {error:?}"); None }
        }
    } else { None };
    let mode = edid
        .and_then(|edid| atom::display::Timing::preferred(&edid).ok())
        .filter(|&mode| scanout::supports(&image, mode))
        .unwrap_or_else(|| {
            println!("rv-gpu: no usable EDID; using the default display mode");
            atom::display::Timing::fallback()
        });
    let audio = cta.and_then(|cta| match atom::audio::HdmiAudio::new(
        &rom_bytes, 0x1002, 0x68f9, hdmi, mode, &cta,
    ) {
        Ok(audio) => Some(audio),
        Err(error) => { println!("rv-gpu: HDMI audio unavailable: {error:?}"); None }
    });
    let pitch = (mode.width as u32 + 63) & !63;
    let bytes = (pitch as u64 * mode.height as u64 * 4 + 4095) & !4095;
    assert!(bytes <= 16 * 1024 * 1024, "bounded scanout allocation");
    let offset = 32 * 1024 * 1024;
    assert!(
        offset + bytes <= after.vram_mib as u64 * 1024 * 1024,
        "scanout within detected VRAM"
    );
    let surface = mapping(vram_bus + offset, bytes, true);
    let gpu_address = ((after.framebuffer_location as u64 & 0xffff) << 24) + offset;
    scanout::start(
        &image,
        &mut hardware,
        hdmi,
        mode,
        &surface,
        gpu_address,
        pitch,
    );
    let ancestors = bridges.into_iter().filter(|&(_,s,e)|s <= (bdf>>8) as usize && (bdf>>8) as usize <= e)
        .map(|(bridge,_,_)|(bridge,host.read32(bridge,4).unwrap() as u16)).collect();
    let acceleration = acceleration::Acceleration::start(
        mmio, gpu_address - offset, after.vram_mib as u64 * 1024 * 1024, mapping, vram_bus,
    );
    let clocks=acceleration.clock_sampler(rom_bytes);
    Framebuffer {
        audio,
        clocks,
        bus:acceleration::BusAuthority::new(PciBroker::from_claimed(host,dbi,config),bdf,ancestors),
        staging:None,
        quarantined:false,
        interrupt:None,
        vram_resource,
        vram_cpu,
        gpu_base: gpu_address - offset,
        vram_bytes: after.vram_mib as u64 * 1024 * 1024,
        acceleration,
        surface,
        width: mode.width as u32,
        height: mode.height as u32,
        pitch,
    }
}

/// The sink's EDID base block, or None when nothing answers on DDC or the block
/// is invalid. A missing monitor is a normal state for this board.
fn read_edid(
    i2c: &atom::execute::Plan<'_>,
    hardware: &mut AtomCard<'_>,
    line: u8,
) -> Option<[u8; 128]> {
    let mut args = [0; 16];
    // One-byte write sets the display's EDID address pointer to zero.
    args[0] = 50;
    args[1] = 1 | (0xa0 << 16) | ((line as u32) << 24);
    if let Err(error) = i2c.execute(hardware, &mut args) {
        println!("rv-gpu: HDMI DDC offset failed: {error}");
        return None;
    }
    println!("rv-gpu: HDMI DDC offset status {}", (args[0] >> 8) & 255);
    if (args[0] >> 8) & 255 != 1 {
        return None;
    }
    args.fill(0);
    args[0] = 50;
    args[1] = (128 << 8) | (0xa0 << 16) | ((line as u32) << 24);
    let mut edid = [0; 128];
    if let Err(error) = i2c.execute_scratch(hardware, &mut args, &mut edid) {
        println!("rv-gpu: HDMI DDC read failed: {error}");
        return None;
    }
    println!("rv-gpu: HDMI DDC read status {}", (args[0] >> 8) & 255);
    if (args[0] >> 8) & 255 != 1 {
        return None;
    }
    for (i, chunk) in edid.chunks_exact(16).enumerate() {
        println!("rv-gpu: EDID {:02x} {:02x?}", i * 16, chunk);
    }
    if edid[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
        || edid.iter().fold(0u8, |s, &v| s.wrapping_add(v)) != 0
    {
        return None;
    }
    println!("rv-gpu: native HDMI EDID read PASS");
    Some(edid)
}

/// Cedar's VRAM BAR; only this much of VRAM can be mapped by the CPU.
pub const VRAM_APERTURE: u64 = 256 << 20;
/// What the rendering driver needs once this process has brought up the display.
pub struct DriverGrant {
    pub mmio: Handle,
    pub mmio_bytes: u64,
    pub vram_resource: Handle,
    pub vram_cpu: u64,
    pub vram_gpu: u64,
    pub vram_bytes: u64,
    pub interrupt: Handle,
    pub staging_bytes: u64,
    pub scanout_offset: u64,
    pub sclk_khz: u64,
}
/// The only display authority passed to the compositor is this mapped surface.
pub struct Framebuffer {
    audio: Option<atom::audio::HdmiAudio>,
    clocks:ClockSampler,
    acceleration: acceleration::Acceleration,
    bus:acceleration::BusAuthority,
    staging:Option<acceleration::PinnedMapping>,
    quarantined:bool,
    interrupt:Option<(pci_broker::MsiVector,Handle,u16,u16)>,
    vram_resource:Handle,
    vram_cpu:u64,
    gpu_base:u64,
    vram_bytes:u64,
    surface: Mapping,
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
}
impl Framebuffer {
    pub fn audio_sink(&self) -> bool { self.audio.is_some() }
    /// Start only after the HDA owner is ready; serialize all display MMIO.
    pub fn audio_start(&mut self) -> gpud_platform::Result<[u8; 128]> {
        let audio = self.audio.as_mut().ok_or_else(|| gpud_platform::Error::Unsupported("HDMI audio sink".into()))?;
        let mut hardware = AtomCard { mmio: self.acceleration.mmio(), table: 0, offset: 0 };
        audio.start(&mut hardware)?;
        Ok(audio.cta())
    }
    /// The HDA owner must stop RUN and disable its bus mastering first.
    pub fn audio_stop(&mut self) -> gpud_platform::Result<()> {
        if let Some(audio) = self.audio.as_mut() {
            let mut hardware = AtomCard { mmio: self.acceleration.mmio(), table: 0, offset: 0 };
            audio.stop(&mut hardware)?;
        }
        Ok(())
    }
    pub fn audio_status(&self) -> gpud_platform::Result<atom::audio::Status> {
        let audio = self.audio.as_ref().ok_or_else(|| gpud_platform::Error::Unsupported("HDMI audio sink".into()))?;
        let mut hardware = AtomCard { mmio: self.acceleration.mmio(), table: 0, offset: 0 };
        audio.status(&mut hardware)
    }
    pub fn clock_sampler(&self)->ClockSampler {self.clocks.clone()}
    /// Whether scanout is on the second surface, for a check reading what's on screen.
    /// Trace only: the clocks in kHz, engine then memory.
    pub fn clocks_khz(&self)->Option<(u64,u64)> {
        self.clocks.sample().ok().map(|c| (c.engine_10khz as u64*10,c.memory_10khz as u64*10))
    }
    /// Trace only: the display's memory arbitration and update registers, as they stand.
    pub fn display_registers(&self)->[(u32,u32);11] {
        [0x6b0c,0x6b18,0x6b1c,0xbf0,0xbf4,0x6ef8,0x6848,0x6e34,0x6e90,0x2004,0x6e70].map(|r| (r,self.acceleration.mmio().read(r)))
    }
    pub fn showing_second_surface(&self)->bool {
        self.acceleration.mmio().read(0x6810)==(self.gpu_base+(32<<20)+self.bytes()) as u32
    }
    /// A CPU view of the surface after this one, which the driver flips to.
    pub fn second_surface(&self)->Handle {
        sys::mem_physical(self.vram_resource,self.vram_cpu+(32<<20)+self.bytes(),self.bytes()).expect("second scanout surface")
    }
    pub fn pci_broker(&self)->PciBroker {self.bus.broker.clone()}
    /// Synchronous bounded copy between disjoint local VRAM pages.
    pub fn copy_pages(&mut self, source_offset: u64, destination_offset: u64, pages: u32) -> Result<(),cedar_engine::Error> {
        self.acceleration.copy_pages(source_offset,destination_offset,pages)
    }
    /// Map explicit coherent RAM through the upstream Radeon GART, then
    /// enable bus mastering. Caller serializes this with USB PCI setup/stop.
    pub fn prepare_staging(&mut self,authority:Handle)->Result<(),cedar_engine::Error> {
        if self.staging.is_some() {return Ok(());}
        let (staging,bus)=acceleration::PinnedMapping::allocate(authority,self.bytes()).map_err(|_|cedar_engine::Error(-12))?;
        if let Err(error)=self.acceleration.map_host(bus,self.bytes() as u32) {
            // BME has never been enabled for this allocation.
            staging.reclaim();
            return Err(error);
        }
        self.bus.enable();
        self.staging=Some(staging);
        Ok(())
    }
    /// Route Cedar's MSI to a new notification.
    fn route_msi(&mut self,boot:&Bootstrap)->Result<Handle,cedar_engine::Error> {
        let notification=sys::notify_create().map_err(|_|cedar_engine::Error(-12))?;
        let vector=self.bus.broker.msi_vector(boot,notification,1).map_err(|_|cedar_engine::Error(-12))?;
        let bdf=self.bus.bdf;
        let (cap,control)={
            let mut host=self.bus.broker.lock();
            let mut cap=host.read32(bdf,0x34).unwrap()&0xfc;
            let mut found=None;
            for _ in 0..48 {
                if cap<0x40 {break;}
                let header=host.read32(bdf,cap as u16).unwrap();
                if header&255==5 {found=Some((cap as u16,(header>>16) as u16));break;}
                cap=header>>8&0xfc;
            }
            let (cap,control)=found.ok_or(cedar_engine::Error(-19))?;
            host.write32(bdf,cap+4,vector.address as u32).unwrap();
            let data=if control&0x80!=0 {host.write32(bdf,cap+8,(vector.address>>32) as u32).unwrap();cap+12}else{cap+8};
            host.write16(bdf,data,vector.data).unwrap();
            host.write16(bdf,cap+2,(control&!0x70)|1).unwrap();
            (cap,control)
        };
        self.interrupt=Some((vector,notification,cap,control));
        Ok(notification)
    }
    /// Stop this process's engine and hand the rings, GART and interrupts to
    /// the rendering driver. Scanout keeps running; teardown stays here.
    pub fn grant_driver(&mut self,boot:&Bootstrap)->Result<DriverGrant,cedar_engine::Error> {
        if self.staging.is_some() || self.interrupt.is_some() {return Err(cedar_engine::Error(-22));}
        self.acceleration.stop()?;
        self.bus.enable();
        let notification=self.route_msi(boot)?;
        let same=dross_abi::rights::READ|dross_abi::rights::WRITE|dross_abi::rights::MAP|dross_abi::rights::TRANSFER;
        let sclk_khz=self.clocks.sample().map_or(0,|clocks|clocks.engine_10khz as u64*10);
        Ok(DriverGrant{
            mmio:sys::dup(self.acceleration.mmio().memory,same).map_err(|_|cedar_engine::Error(-12))?,
            mmio_bytes:self.acceleration.mmio().len,
            vram_resource:self.vram_resource,
            vram_cpu:self.vram_cpu,
            vram_gpu:self.gpu_base,
            vram_bytes:self.vram_bytes,
            interrupt:sys::dup(notification,dross_abi::rights::WAIT|dross_abi::rights::TRANSFER).map_err(|_|cedar_engine::Error(-12))?,
            staging_bytes:self.bytes(),
            scanout_offset:32<<20,
            sclk_khz,
        })
    }
    /// Take fences from the IH ring over MSI. Needs bus mastering, so call this
    /// after `prepare_staging`. On failure fences stay polled.
    pub fn prepare_interrupts(&mut self,boot:&Bootstrap)->Result<(),cedar_engine::Error> {
        if self.staging.is_none() || self.interrupt.is_some() {return Err(cedar_engine::Error(-22));}
        let notification=self.route_msi(boot)?;
        self.acceleration.start_interrupts(notification)?;
        self.acceleration.copy_pages(20<<20,21<<20,1)?;
        let counts=self.acceleration.interrupt_counts();
        if counts[0]==0 {return Err(cedar_engine::Error(-110));}
        println!("rv-gpu: Cedar RLC, IH ring and MSI DMA trap PASS: vector {}, counts {counts:?}",self.interrupt.as_ref().unwrap().0.data);
        Ok(())
    }
    /// Load the CP firmware and run the GFX ring. Fences interrupt if
    /// `prepare_interrupts` ran first, and poll otherwise.
    pub fn prepare_graphics(&mut self)->Result<(),cedar_engine::Error> {
        self.acceleration.start_gfx()?;
        println!("rv-gpu: Cedar CP firmware, GFX ring and IB PASS: counts {:?}",self.acceleration.interrupt_counts());
        Ok(())
    }
    /// Hardware cursor. Only CRTC0 scans out, so one cursor is all there is.
    pub fn start_cursor(&mut self) {
        self.acceleration.start_cursor();
        self.acceleration.set_cursor(1,100,50);
        let (control,address,position)=self.acceleration.cursor_registers();
        assert_eq!((control&1,position),(1,93<<16|47),"Cedar cursor registers");
        self.acceleration.set_cursor(0,0,0);
        println!("rv-gpu: Cedar hardware cursor PASS: control {control:#x}, surface {address:#x}");
    }
    pub fn set_cursor(&mut self,shape:u32,x:i32,y:i32) {self.acceleration.set_cursor(shape,x,y);}
    pub fn staging_memory(&self)->Option<Handle> { self.staging.as_ref().map(|s|s.memory.memory) }
    /// Correctness-only host DMA acceptance: upload and full readback using
    /// the same pinned RAM/GART mapping the compositor will receive.
    pub fn test_host_staging(&mut self) {
        assert!(self.staging.as_ref().expect("prepare staging").memory.len>=1<<20);
        for i in 0..(1<<18) {self.staging.as_ref().unwrap().memory.write(i*4,0x975a_20c3 ^ i.wrapping_mul(0x83c1_9a75));}
        if let Err(error)=self.acceleration.upload(0,256,20<<20) {
            self.dma_failed();panic!("Cedar GART upload {error:?}");
        }
        for i in 0..(1<<18) {self.staging.as_ref().unwrap().memory.write(i*4,0);}
        if let Err(error)=self.acceleration.readback(20<<20,0,256) {
            self.dma_failed();panic!("Cedar GART readback {error:?}");
        }
        let passed=(0..(1<<18)).all(|i|self.staging.as_ref().unwrap().memory.read(i*4)==0x975a_20c3 ^ i.wrapping_mul(0x83c1_9a75));
        if !passed {self.dma_failed();panic!("Cedar coherent host DMA full readback");}
        println!("rv-gpu: Cedar upstream GART, coherent RAM upload and 1 MiB complete readback PASS");
    }
    fn dma_failed(&mut self) {
        self.quarantined=true;
        self.acceleration.status();
        let _=self.acceleration.stop();
        // Do not alter shared bridge commands while USB may be active.
        self.bus.disable_device();
        println!("rv-gpu: Cedar failed DMA; ring disabled, PCI BME off, backing quarantined");
    }
    pub fn memory(&self) -> Handle {
        self.surface.memory
    }
    pub fn bytes(&self) -> u64 {
        self.surface.len
    }
}
impl Drop for Framebuffer {
    fn drop(&mut self) {
        if let Err(error) = self.audio_stop() {
            println!("rv-gpu: HDMI audio restoration failed: {error:?}");
        }
        self.acceleration.stop_cursor();
        let stopped=self.acceleration.stop();
        // The display keeps scanning this after the system halts: a picture left here looks like a live desktop.
        // Only once the engine is stopped, so that nothing draws over it.
        if stopped.is_ok() {
            scanout::show_halted(&self.surface, self.width, self.height, self.pitch);
        }
        self.bus.disable();
        if let Some((vector,notification,cap,control))=self.interrupt.take() {
            self.bus.broker.lock().write16(self.bus.bdf,cap+2,control&!1).unwrap();
            vector.release();
            sys::close(notification).unwrap();
        }
        if let Some(staging)=&self.staging {
            // A timeout quarantines backing in the kernel pin ledger.
            if stopped.is_ok() && !self.quarantined {
                staging.reclaim();
                println!("rv-gpu: Cedar engine halted, PCI BME off and coherent DMA reclaimed PASS");
            } else {
                println!("rv-gpu: Cedar DMA backing remains quarantined after BME off");
            }
        }
    }
}
#[derive(Clone, Copy)]
pub struct BootResources<'a> {
    pub platform: &'a Bootstrap,
    pub system: Handle,
    pub dma: Option<Handle>,
    pub resource: Handle,
    pub irq_resource: Handle,
    pub base: u64,
    pub source: u32,
    pub sifive: bool,
}
/// Kernel bootstrap and hardware bring-up shared by the probe and desktop image.
pub fn run(channel: Handle, after: impl FnOnce(Option<Framebuffer>, BootResources) -> i32) -> i32 {
    run_inner(channel, after, Probe::Graphics)
}
/// Dedicated controller acceptance image; does not change the desktop's startup.
pub fn run_usb_hotplug(channel: Handle) -> i32 {
    run_inner(channel, |_, _| 0, Probe::Hotplug)
}
pub fn run_usb(channel: Handle) -> i32 {
    run_inner(channel, |_, _| 0, Probe::Usb)
}
pub fn run_storage(channel: Handle) -> i32 {run_inner(channel,|_,_|0,Probe::Storage)}
#[derive(Clone,Copy,PartialEq)]
enum Probe { Graphics, Usb, Storage, Hotplug }
fn run_inner(
    channel: Handle,
    after: impl FnOnce(Option<Framebuffer>, BootResources) -> i32,
    mode: Probe,
) -> i32 {
    let mut first = alloc::vec![0u8; dross_abi::MSG_BYTES];
    let mut handles = alloc::vec![Handle(0); dross_abi::MSG_HANDLES];
    let (n, nh) =
        sys::channel_read(channel, &mut first, &mut handles, dross_rt::FOREVER).unwrap();
    // An embedded init gets the UART as a descriptor, then a bootstrap. A bundle's gets one bootstrap with its modules.
    let (boot, system, resource, irq_resource, base, source, sifive) = if (n, nh) == (16, 4) {
        (Bootstrap::read(channel).unwrap(), handles[1], handles[2], handles[3],
         u64::from_le_bytes(first[..8].try_into().unwrap()),
         u32::from_le_bytes(first[8..12].try_into().unwrap()),
         u32::from_le_bytes(first[12..16].try_into().unwrap()) != 0)
    } else {
        let boot = Bootstrap::parse(&first[..n], &handles[..nh]);
        let (system, resource, irq) = (boot.handle("resource/system").unwrap(), boot.handle("resource/uart").unwrap(), boot.handle("resource/uart-irq").unwrap());
        let (base, source) = (boot.value_u64("uart-base").unwrap(), boot.value_u64("uart-source").unwrap() as u32);
        let sifive = boot.value_u64("uart-sifive") == Some(1);
        (boot, system, resource, irq, base, source, sifive)
    };
    drop(first);
    if mode==Probe::Hotplug {
        // USB alone: this test doesn't depend on the GPU or what firmware made of it.
        let mut input=UsbHost::start_storage(&boot,None,1600,1200);
        hotplug::acceptance(&mut input);
        input.stop();
        sys::system_exit(system,0)
    }
    let framebuffer = if boot.value("platform") == Some("fu740-pcie") {
        Some(probe(&boot))
    } else {
        println!("rv-gpu: no FU740 PCIe host; probe skipped");
        None
    };
    if mode!=Probe::Graphics && framebuffer.is_some() {
        usb::test(&boot);
        println!("rv-platform: SPI clock {:?}, GEM clock {:?}, MAC {:?}",boot.value_u64("spi0-hz"),boot.value_u64("gem-pclk-hz"),boot.value("mac"));
        let mut input=if mode==Probe::Storage {UsbHost::start_storage(&boot,None,1600,1200)}else{UsbHost::start(&boot,None,1600,1200)};
        if mode==Probe::Storage {storage::acceptance(&mut input);}
        let end=sys::after_ms(2000);
        while sys::clock()<end {input.poll();input.wait(sys::after_ms(10));}
        input.stop();
    }
    let code = after(
        framebuffer,
        BootResources {
            platform: &boot,
            system,
            dma: boot.handle("resource/dma-physical"),
            resource,
            irq_resource,
            base,
            source,
            sifive,
        },
    );
    for (_, handle) in boot.handles {
        if ![system, resource, irq_resource].contains(&handle) {
            sys::close(handle).unwrap();
        }
    }
    sys::close(channel).unwrap();
    if (n, nh) == (16, 4) {
        sys::close(handles[0]).unwrap();
    }
    sys::close(resource).unwrap();
    sys::close(irq_resource).unwrap();
    sys::system_exit(system, code as u64)
}
