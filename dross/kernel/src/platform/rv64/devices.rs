//! Firmware-described PCIe resources, delegated to the native platform process.
//! Device operation stays in userspace. RAM and PLIC/CPU controls are never
//! included in these physical capabilities.
use crate::{
    ipc::Message,
    mem,
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
static COHERENT_DMA: AtomicBool = AtomicBool::new(false);
pub fn physical_dma_supported() -> bool {
    COHERENT_DMA.load(Ordering::Acquire)
}

static WINDOWS: spin::Mutex<Vec<(u64, u64)>> = spin::Mutex::new(Vec::new());

pub fn allowed(pa: u64, len: u64) -> bool {
    pa.checked_add(len).is_some_and(|end| {
        WINDOWS
            .lock()
            .iter()
            .any(|&(base, size)| pa >= base && end <= base + size)
    })
}

fn cells(bytes: &[u8]) -> Option<u64> {
    if bytes.len() != 8 {
        return None;
    }
    Some(u64::from_be_bytes(bytes.try_into().ok()?))
}

fn grant(
    text: &mut String,
    handles: &mut Vec<Entry>,
    name: &str,
    base: u64,
    size: u64,
) -> Option<()> {
    if base % 4096 != 0
        || size == 0
        || size % 4096 != 0
        || base.checked_add(size).is_none()
        || mem::overlaps_ram(base, size)
    {
        return None;
    }
    WINDOWS.lock().push((base, size));
    text.push_str(&format!("@resource/{name}\n{name} {base:#x} {size:#x}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Physical,
        base,
        size,
    }))));
    Some(())
}

fn pcie_bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut text = String::from("platform none\n");
    let mut handles = Vec::new();
    let Some(host) = fdt.find_compatible(&["sifive,fu740-pcie"]) else {
        return Message::new(text.into_bytes(), handles);
    };
    if host
        .property("status")
        .and_then(|p| p.as_str())
        .is_some_and(|s| s != "okay" && s != "ok")
    {
        return Message::new(text.into_bytes(), handles);
    }
    let prepare = || -> Option<(String, Vec<Entry>)> {
        let regs = host.reg()?.collect::<Vec<_>>();
        if regs.len() != 3 || regs[0].size? < 0x400000 || regs[1].size? < 0x10000 {
            return None;
        }
        // FU740 binding: dbi, config, mgmt. Only DBI/iATU and one config
        // aperture are delegated initially; reset/PHY/clock registers stay out.
        if host.property("reg-names")?.value != b"dbi\0config\0mgmt\0" {
            return None;
        }
        let ranges = host.property("ranges")?.value;
        if ranges.len() % 28 != 0 || ranges.len() / 28 > 8 {
            return None;
        }
        let mut parsed = Vec::new();
        for r in ranges.chunks_exact(28) {
            let flags = u32::from_be_bytes(r[..4].try_into().ok()?);
            // Memory windows only. CPU I/O apertures are not ECAM or VRAM.
            if flags >> 24 & 3 < 2 {
                continue;
            }
            let bus = cells(&r[4..12])?;
            let cpu = cells(&r[12..20])?;
            let size = cells(&r[20..28])?;
            if cpu % 4096 != 0
                || size == 0
                || size % 4096 != 0
                || cpu.checked_add(size).is_none()
                || bus.checked_add(size).is_none()
                || mem::overlaps_ram(cpu, size)
            {
                return None;
            }
            parsed.push((bus, cpu, size));
        }
        let mut text = String::from("platform fu740-pcie\n");
        let mut handles = Vec::new();
        grant(
            &mut text,
            &mut handles,
            "dbi",
            regs[0].starting_address as u64,
            0x400000,
        )?;
        grant(
            &mut text,
            &mut handles,
            "config",
            regs[1].starting_address as u64,
            0x10000,
        )?;
        for (i, (bus, cpu, size)) in parsed.iter().enumerate() {
            grant(&mut text, &mut handles, &format!("window/{i}"), *cpu, *size)?;
            text.push_str(&format!("bus-window/{i} {bus:#x}\n"));
        }
        if host.property("dma-coherent").is_some()
            && host
                .property("dma-ranges")
                .is_none_or(|p| p.value.is_empty())
        {
            text.push_str("@resource/dma-physical\ndma coherent-physical\n");
            handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(
                Kind::PhysicalDma,
                1,
            )))));
        }
        // The host's MSI receiver is one PLIC source, not an x86 MSI vector.
        // Keep controller routing in userspace and delegate only this source.
        let msi = || -> Option<u32> {
            let plic = fdt.find_compatible(&["sifive,plic-1.0.0", "riscv,plic0"])?;
            if host.property("interrupt-parent")?.as_usize()?
                != plic.property("phandle")?.as_usize()?
                || host
                    .property("interrupt-names")?
                    .value
                    .split(|b| *b == 0)
                    .next()?
                    != b"msi"
            {
                return None;
            }
            let interrupts = host.property("interrupts")?.value;
            let source = u32::from_be_bytes(interrupts.get(..4)?.try_into().ok()?);
            (source > 0 && source < 1024).then_some(source)
        };
        if let Some(source) = msi() {
            text.push_str(&format!("@resource/pcie-msi\npcie-msi {}\n", source));
            handles.push(Entry::new(Object::Resource(Arc::new(Resource {
                kind: Kind::Irq,
                base: source as u64,
                size: 1,
            }))));
        }
        text.push_str(&format!("windows {}\n", parsed.len()));
        Some((text, handles))
    };
    if let Some((t, h)) = prepare() {
        COHERENT_DMA.store(t.contains("dma coherent-physical\n"), Ordering::Release);
        text = t;
        handles = h;
    } else {
        WINDOWS.lock().clear();
        crate::println!("rv64: invalid PCIe resources; not delegated");
    }
    Message::new(text.into_bytes(), handles)
}

/// Clock values are snapshots, not authority over PRCI or global reset controls.
fn fu740_clocks(fdt: &fdt::Fdt<'_>) -> Option<bootinfo::fu740::Rates> {
    let prci = fdt.find_compatible(&["sifive,fu740-c000-prci"])?;
    let reg = prci.reg().and_then(|mut r| r.next())?;
    if reg.starting_address as u64 != 0x10000000 || reg.size.is_none_or(|s| s < 4096) {
        return None;
    }
    let hf = prci
        .property("clocks")
        .and_then(|p| p.value.get(..4))
        .map(|p| u32::from_be_bytes(p.try_into().unwrap()) as usize)
        .and_then(|ph| {
            fdt.all_nodes()
                .find(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(ph))
        })
        .filter(|n| {
            n.compatible()
                .is_some_and(|c| c.all().any(|s| s == "fixed-clock"))
        })
        .and_then(|n| n.property("clock-frequency").and_then(|p| p.as_usize()))
        .unwrap_or(0) as u64;
    let read = |off: u64| {
        dross_abi::io::device_fence();
        let v = unsafe { (mem::virt(0x10000000 + off) as *const u32).read_volatile() };
        dross_abi::io::device_fence();
        v
    };
    Some(bootinfo::fu740::rates(
        hf,
        read(0x1c),
        read(0x20),
        read(0x28),
        read(0x50),
        read(0x54),
        read(0x58),
        read(0x5c),
    ))
}

struct I2cMmio;
const I2C_BASE: u64 = 0x10030000;
impl fu740_board::i2c::Registers for I2cMmio {
    fn read(&mut self, offset: usize) -> u8 {
        dross_abi::io::device_fence();
        let v = unsafe { (mem::virt(I2C_BASE + offset as u64) as *const u32).read_volatile() };
        dross_abi::io::device_fence();
        v as u8
    }
    fn write(&mut self, offset: usize, value: u8) {
        dross_abi::io::device_fence();
        unsafe { (mem::virt(I2C_BASE + offset as u64) as *mut u32).write_volatile(value as u32) };
        dross_abi::io::device_fence();
    }
    fn deadline(&self, ms: u64) -> u64 { crate::time::now_ns().saturating_add(ms * 1_000_000) }
    fn expired(&mut self, deadline: u64) -> bool { crate::time::now_ns() >= deadline }
}

/// The DA9063's clock as Unix time, like x86's `rtc_seconds`; None if there is no
/// such clock or it has never been set. Runs before anything is granted the bus,
/// whose controller state it restores. Every wait is bounded by the I2C driver.
pub fn rtc_seconds(fdt: &fdt::Fdt<'_>) -> Option<u64> {
    use fu740_board::{i2c::I2c, sensors};
    let hz = fu740_clocks(fdt)?.peripheral?;
    let node = fdt.find_node("/soc/i2c@10030000")?;
    if node.property("status").and_then(|p| p.as_str()).is_some_and(|s| s != "okay" && s != "ok") {
        return None;
    }
    let mut bus = I2c::claim(I2cMmio, hz).ok()?;
    // RTC_READ is clear only while the counters update, so a second try suffices.
    let time = (0..3).find_map(|_| sensors::da9063(&mut bus).ok()?.time);
    bus.stop().ok()?;
    let time = time.filter(|t| t.year >= 2020)?;
    crate::println!(
        "rv64: RTC {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        time.year, time.month, time.day, time.hour, time.minute, time.second
    );
    Some(sensors::to_epoch(time))
}

/// Add enabled on-chip devices independently of the optional PCIe host.
pub fn bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut message = pcie_bootstrap(fdt);
    let Some(clocks) = fu740_clocks(fdt) else {
        return message;
    };
    let mut text = String::from_utf8(core::mem::take(&mut message.bytes)).unwrap();
    let mut handles = core::mem::take(&mut message.handles);
    text.push_str("soc fu740\n");
    let plic = fdt
        .find_compatible(&["sifive,plic-1.0.0", "riscv,plic0"])
        .and_then(|n| n.property("phandle").and_then(|p| p.as_usize()));
    for (path, name, expected, size, hz) in [
        (
            "/soc/ethernet@10090000",
            "gem",
            0x10090000,
            8192,
            clocks.gem,
        ),
        (
            "/soc/spi@10050000",
            "spi0",
            0x10050000,
            4096,
            clocks.peripheral,
        ),
        (
            "/soc/i2c@10030000",
            "i2c0",
            0x10030000,
            4096,
            clocks.peripheral,
        ),
        (
            "/soc/gpio@10060000",
            "gpio",
            0x10060000,
            4096,
            clocks.peripheral,
        ),
    ] {
        let Some(node) = fdt.find_node(path) else {
            continue;
        };
        if node
            .property("status")
            .and_then(|p| p.as_str())
            .is_some_and(|s| s != "okay" && s != "ok")
        {
            continue;
        }
        let Some(reg) = node.reg().and_then(|mut r| r.next()) else {
            continue;
        };
        if reg.starting_address as u64 != expected || reg.size.is_none_or(|s| s < size as usize) {
            continue;
        }
        if grant(&mut text, &mut handles, name, expected, size).is_none() {
            continue;
        }
        if let Some(hz) = hz {
            text.push_str(&format!("{name}-hz {hz}\n"));
        }
        let parent = node.property("interrupt-parent").and_then(|p| p.as_usize());
        if parent.is_some() && parent == plic {
            if let Some(source) = node
                .property("interrupts")
                .and_then(|p| p.value.get(..4))
                .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
                .filter(|&s| s > 0 && s < 1024)
            {
                text.push_str(&format!("@resource/{name}-irq\n{name}-irq {source}\n"));
                handles.push(Entry::new(Object::Resource(Arc::new(Resource {
                    kind: Kind::Irq,
                    base: source as u64,
                    size: 1,
                }))));
            }
        }
        if name == "gem" {
            // FU740 GEM is L2 master11 (manual Table72); the inclusive L2 is
            // its coherence hub. Linux RISC-V defaults OF DMA to coherent.
            // Keep this a named platform attestation, honoring explicit DT
            // noncoherence; no generic identity/IOMMU fallback is introduced.
            let coherent = [Some(node), fdt.find_node("/soc"), fdt.find_node("/")]
                .into_iter()
                .flatten()
                .all(|n| n.property("dma-noncoherent").is_none())
                && node
                    .property("dma-ranges")
                    .is_none_or(|p| p.value.is_empty());
            if coherent {
                text.push_str("@resource/gem-dma\ngem-dma-coherent 1\n");
                handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(
                    Kind::PhysicalDma,
                    1,
                )))));
                COHERENT_DMA.store(true, Ordering::Release);
            }
            if let Some(mgmt) = node.reg().and_then(|mut r| r.nth(1)).filter(|r| {
                r.starting_address as u64 == 0x100a0000 && r.size.is_some_and(|s| s >= 4096)
            }) {
                let _ = grant(
                    &mut text,
                    &mut handles,
                    "gem-mgmt",
                    mgmt.starting_address as u64,
                    4096,
                );
            }
            if let Some(hz) = hz {
                text.push_str(&format!("gem-pclk-hz {hz}\n"));
            }
            // Firmware may leave DT's address zero while programming SA1..4.
            for i in 0..4u64 {
                let lo =
                    unsafe { (mem::virt(expected + 0x88 + i * 8) as *const u32).read_volatile() }
                        .to_le_bytes();
                let hi =
                    unsafe { (mem::virt(expected + 0x8c + i * 8) as *const u32).read_volatile() }
                        .to_le_bytes();
                let mac = [lo[0], lo[1], lo[2], lo[3], hi[0], hi[1]];
                if mac.iter().any(|&b| b != 0) && mac[0] & 1 == 0 {
                    text.push_str(&format!(
                        "mac {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\n",
                        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
                    ));
                    break;
                }
            }
        }
    }
    crate::println!(
        "rv64: FU740 clock snapshot: peripheral {:?}, GEM {:?} Hz",
        clocks.peripheral,
        clocks.gem
    );
    Message::new(text.into_bytes(), handles)
}
