//! Firmware-described PCIe resources for RV32 boards, delegated to userspace.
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

/// Physical DMA buffers stay below 4 GiB.
pub fn physical_dma_below_4g() -> bool {
    true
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
        || base.checked_add(size).is_none_or(|end| end > (1u64 << 32))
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

pub fn bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut text = String::from("platform none\n");
    let mut handles = Vec::new();
    let Some(host) = fdt.find_compatible(&["pci-host-ecam-generic"]) else {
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
        let ranges = host.property("ranges")?.value;
        if ranges.len() % 28 != 0 || ranges.len() / 28 > 8 {
            return None;
        }
        let mut parsed = Vec::new();
        for r in ranges.chunks_exact(28) {
            let flags = u32::from_be_bytes(r[..4].try_into().ok()?);
            // 32-bit memory windows only (skip I/O and >4 GiB 64-bit apertures on RV32).
            if (flags >> 24) & 3 < 2 {
                continue;
            }
            let bus = cells(&r[4..12])?;
            let cpu = cells(&r[12..20])?;
            let size = cells(&r[20..28])?;
            if cpu.checked_add(size).is_none_or(|end| end > (1u64 << 32)) {
                continue;
            }
            if cpu % 4096 != 0
                || size == 0
                || size % 4096 != 0
                || bus.checked_add(size).is_none()
                || mem::overlaps_ram(cpu, size)
            {
                return None;
            }
            parsed.push((bus, cpu, size));
        }
        let mut text = String::from("platform pci-ecam\n");
        let mut handles = Vec::new();
        grant(
            &mut text,
            &mut handles,
            "ecam",
            regs.first()?.starting_address as usize as u64,
            regs[0].size? as u64,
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
        text.push_str(&format!("windows {}\n", parsed.len()));
        Some((text, handles))
    };
    if let Some((t, h)) = prepare() {
        COHERENT_DMA.store(t.contains("dma coherent-physical\n"), Ordering::Release);
        text = t;
        handles = h;
    } else {
        WINDOWS.lock().clear();
        crate::println!("rv32: invalid PCIe resources; not delegated");
    }
    Message::new(text.into_bytes(), handles)
}
