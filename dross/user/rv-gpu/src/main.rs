//! Native FU740 PCIe/Cedar probe. Requires firmware's `pci enum` first.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::{format, vec::Vec};
use dross_abi::vm;
use dross_rt::{Handle, bootstrap::Bootstrap, println, sys};
use gpud_platform::cedar;
use pcid::designware::{self, Host};
dross_rt::main!(main);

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
fn probe(boot: &Bootstrap) {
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
                    let routing = host.read32(bdf, 0x18).unwrap();
                    let secondary = (routing >> 8 & 255) as usize;
                    let subordinate = (routing >> 16 & 255) as usize;
                    if secondary > bus as usize && secondary <= subordinate {
                        buses[secondary] = true;
                    }
                }
                if id == cedar::ID {
                    gpu = Some(bdf);
                }
                if function == 0 && header & 128 == 0 {
                    break;
                }
            }
        }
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
    let mmio = mapping(mmio_bus, cedar::REGISTER_BYTES, false);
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
    let vram = mapping(vram_bus, 4096, false);
    println!("rv-gpu: VRAM aperture first dword {:#010x}", vram.read(0));
    println!("rv-gpu: native PCIe and Cedar register probe PASS");
}
fn main(channel: Handle) -> i32 {
    let mut initial = [0u8; 32];
    let mut handles = [Handle(0); 8];
    let (n, nh) =
        sys::channel_read(channel, &mut initial, &mut handles, dross_rt::FOREVER).unwrap();
    assert_eq!((n, nh), (16, 4));
    let boot = Bootstrap::read(channel).unwrap();
    if boot.value("platform") == Some("fu740-pcie") {
        probe(&boot);
    } else {
        println!("rv-gpu: no FU740 PCIe host; probe skipped");
    }
    for (_, handle) in boot.handles {
        sys::close(handle).unwrap();
    }
    sys::close(channel).unwrap();
    sys::close(handles[0]).unwrap();
    sys::close(handles[2]).unwrap();
    sys::close(handles[3]).unwrap();
    sys::system_exit(handles[1], 0)
}
