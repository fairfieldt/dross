// SPDX-License-Identifier: GPL-2.0-or-later
//! Scoped AGX boot inputs. Region names and ABI follow m1n1 cf37927d src/kboot_gpu.c.
//! Only the trusted owner receives firmware tables, ASC control and mailbox.
//! Applications receive neither this capsule nor physical/device authority.
use crate::{
    ipc::{ChannelEnd, Message},
    memory::Memory,
    object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::rights;
use fdt::{Fdt, node::FdtNode};
const OWNER_SCOPE: u64 = 0x8112;
static PRESENT: AtomicBool = AtomicBool::new(false);

const NAMES: [&str; 6] = [
    "ttbs",
    "pagetables",
    "handoff",
    "hw-cal-a",
    "hw-cal-b",
    "globals",
];
const RESERVED: [&str; 6] = [
    "uat-ttbs",
    "uat-pagetables",
    "uat-handoff",
    "hw-cal-a",
    "hw-cal-b",
    "globals",
];
const GRANULE: u64 = 16384;

fn enabled(node: &FdtNode<'_, '_>) -> bool {
    node.property("status")
        .and_then(|p| p.as_str())
        .is_none_or(|s| s == "okay" || s == "ok")
}

fn regions(fdt: &Fdt<'_>, gpu: &FdtNode<'_, '_>) -> Result<[(u64, u64, u64); 6], &'static str> {
    if gpu.property("apple,firmware-abi").map(|p| p.value)
        != Some(&[0, 0, 0, 13, 0, 0, 0, 5, 0, 0, 0, 0])
    {
        return Err("requires firmware ABI 13.5.0");
    }
    let names = gpu
        .property("memory-region-names")
        .ok_or("missing region names")?
        .value;
    let mut names = names.split(|&b| b == 0);
    for expected in NAMES {
        if names.next() != Some(expected.as_bytes()) {
            return Err("unexpected region order");
        }
    }
    if names.next() != Some(&[][..]) || names.next().is_some() {
        return Err("unexpected region names");
    }
    let phandles = gpu
        .property("memory-region")
        .ok_or("missing regions")?
        .value;
    if phandles.len() != 24 {
        return Err("requires six regions");
    }
    let parent = fdt
        .find_node("/reserved-memory")
        .ok_or("missing reservations")?;
    let mut result = [(0, 0, 0); 6];
    for (index, phandle) in phandles.chunks_exact(4).enumerate() {
        let phandle = u32::from_be_bytes(phandle.try_into().unwrap());
        let node = parent
            .children()
            .find(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(phandle as usize))
            .ok_or("GPU region is not reserved")?;
        if !enabled(&node) || node.name != RESERVED[index] || node.property("no-map").is_some() {
            return Err("GPU region is not mapped firmware RAM");
        }
        let mut regs = node.reg().ok_or("missing reserved extent")?;
        let reg = regs.next().ok_or("empty reserved extent")?;
        if regs.next().is_some() {
            return Err("multiple reserved extents");
        }
        let base = reg.starting_address as u64;
        let size = reg.size.ok_or("missing reserved length")? as u64;
        let end = base.checked_add(size).ok_or("reserved extent overflow")?;
        if size == 0 || size > 1 << 20 || (base | size) % GRANULE != 0 || end > 1 << 40 {
            return Err("invalid reserved extent");
        }
        // m1n1 adds these cacheable reservations to the RAM map. Match those
        // existing WB aliases, and never adopt an allocator-owned/unreserved range.
        if !super::memory::ram_nodes(fdt)
            .flat_map(|n| n.reg().into_iter().flatten())
            .any(|r| {
                let start = r.starting_address as u64;
                r.size
                    .and_then(|s| start.checked_add(s as u64))
                    .is_some_and(|limit| base >= start && end <= limit)
            })
        {
            return Err("GPU reservation outside mapped RAM");
        }
        if result[..index]
            .iter()
            .any(|&(start, length, _)| base < start + length && end > start)
        {
            return Err("GPU reservations overlap");
        }
        let used = if index < 3 {
            size
        } else {
            gpu.property(&format!("debug,{}-size", NAMES[index]))
                .and_then(|p| p.as_usize())
                .map(|n| n as u64)
                .filter(|&n| n > 0 && n <= size)
                .ok_or("invalid calibration payload size")?
        };
        result[index] = (base, size, used);
    }
    Ok(result)
}

pub fn resources(fdt: &Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    if !fdt.find_node("/").is_some_and(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    }) {
        return;
    }
    let Some(gpu) = fdt.find_compatible(&["apple,agx-g14g"]).filter(enabled) else {
        return;
    };
    let regions = match regions(fdt, &gpu) {
        Ok(regions) => regions,
        Err(reason) => {
            crate::println!("agx: boot inventory unavailable: {reason}");
            return;
        }
    };
    let Some(asc) = gpu.reg().and_then(|mut regs| regs.next()).filter(|reg| {
        reg.starting_address as u64 == 0x206400000 && reg.size.is_some_and(|size| size >= 4096)
    }) else {
        crate::println!("agx: unexpected ASC control extent");
        return;
    };
    if !gpu
        .reg()
        .and_then(|mut regs| regs.nth(1))
        .is_some_and(|reg| {
            reg.starting_address as u64 == 0x204000000
                && reg.size.is_some_and(|size| size >= 0x1000000)
        })
    {
        crate::println!("agx: unexpected SGX extent");
        return;
    }
    let mailbox = gpu
        .property("mboxes")
        .filter(|p| p.value.len() == 4)
        .and_then(|p| p.as_usize())
        .and_then(|phandle| fdt.find_phandle(phandle as u32))
        .filter(enabled)
        .filter(|node| {
            node.compatible()
                .is_some_and(|c| c.all().any(|s| s == "apple,asc-mailbox-v4"))
                && node.property("#mbox-cells").and_then(|p| p.as_usize()) == Some(0)
        })
        .and_then(|node| {
            let mut regs = node.reg()?;
            let reg = regs.next()?;
            (regs.next().is_none()
                && reg.starting_address as u64 == 0x206408000
                && reg.size.is_some_and(|size| size >= 4096))
            .then_some((reg, super::devices::interrupt_named(&node, "recv-not-empty")))
        });
    let Some((mailbox, mailbox_irq)) = mailbox else {
        crate::println!("agx: unexpected ASC mailbox binding");
        return;
    };
    let Some(cache_line) = crate::cpu::minimum_data_cache_line() else {
        crate::println!("agx: missing admitted-CPU cache line geometry");
        return;
    };
    // Keep one device's grants together. Flattening all SoC devices into init's
    // root bootstrap would exhaust its bounded handle count as drivers grow.
    let mut description = String::from(
        "chip 33042\nfirmware-major 13\nfirmware-minor 5\nfirmware-patch 0\nfirmware-io-policy t8112-g14g-v1\n",
    );
    description.push_str(&format!("cpu-data-cache-line-min {cache_line}\n"));
    let mut grants = Vec::new();
    for (index, (name, (base, size, used))) in NAMES.into_iter().zip(regions).enumerate() {
        description.push_str(&format!(
            "@{name}\n{name}-base {base}\n{name}-size {size}\n{name}-used {used}\n"
        ));
        let readonly = Arc::new(Memory::firmware(base, size, false));
        grants.push(Entry::with_rights(
            Object::Memory(readonly.clone()),
            rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
        ));
        if index < 3 {
            // Retain distinct read-only observation views. The trusted owner
            // publishes prepared roots through the separate writable handles.
            description.push_str(&format!("@{name}-live\n"));
            let (memory, access) = if index == 2 {
                (
                    Arc::new(Memory::firmware(base, size, true)),
                    rights::READ | rights::WRITE,
                )
            } else {
                (readonly, rights::READ)
            };
            grants.push(Entry::with_rights(
                Object::Memory(memory),
                access | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
            ));
            if index < 2 {
                description.push_str(&format!("@{name}-write\n"));
                grants.push(Entry::with_rights(
                    Object::Memory(Arc::new(Memory::firmware(base, size, true))),
                    rights::READ
                        | rights::WRITE
                        | rights::MAP
                        | rights::DUPLICATE
                        | rights::TRANSFER,
                ));
            }
        }
    }
    for (name, reg) in [("asc", asc), ("mailbox", mailbox)] {
        let base = reg.starting_address as u64;
        super::devices::delegate_mmio_window(base, 4096);
        description.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size 4096\n"));
        grants.push(Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base,
            size: 4096,
        }))));
    }
    // The firmware's messages to the owner, completions included, raise this
    // level interrupt while the inbox holds any; the owner waits on it instead
    // of polling. Without it the owner keeps polling.
    if let Some(irq) = mailbox_irq {
        description.push_str(&format!("@mailbox-irq\nmailbox-irq {irq}\n"));
        grants.push(Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Irq,
            base: irq as u64,
            size: 1,
        }))));
    }
    // Query pages are read-only Memory, not writable SGX or global
    // interrupt-controller resources. The reference reads only these registers
    // for G14G identity (Aurora fc0a0695 regs.rs). Core-domain fault registers
    // require separate powered-domain evidence before they can be read.
    for (name, base) in [("gpu-id", 0x204d04000), ("gpu-cores", 0x204d01000)] {
        super::devices::delegate_mmio_window(base, 4096);
        description.push_str(&format!("@{name}\n{name}-base {base}\n{name}-size 4096\n"));
        grants.push(Entry::with_rights(
            Object::Memory(Arc::new(Memory::device(base, 4096))),
            rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
        ));
    }
    // Source fault diagnostics are permitted only after GPU work has powered
    // the core domain. This separate RO page must never enter early ID probing.
    let base = 0x204017000;
    super::devices::delegate_mmio_window(base, 4096);
    description.push_str(&format!(
        "@gpu-fault-after-job\ngpu-fault-after-job-base {base}\ngpu-fault-after-job-size 4096\n"
    ));
    grants.push(Entry::with_rights(
        Object::Memory(Arc::new(Memory::device(base, 4096))),
        rights::READ | rights::MAP | rights::DUPLICATE | rights::TRANSFER,
    ));
    // Physical addresses are intentionally visible only to this trusted owner.
    // The scope labels pinned allocations; it does not supply GPU isolation.
    // init delegates this handle only to apple-agxd, never to applications.
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::PrivateDma,
        base: OWNER_SCOPE,
        size: 1,
    }))));
    description.push_str("@dma\n");
    grants.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::DeviceMaintenance,
        base: OWNER_SCOPE,
        size: 1,
    }))));
    description.push_str("@translation-maintenance\n");
    grants.push(Entry::with_rights(
        Object::Resource(Arc::new(Resource {
            kind: Kind::DeviceTimestamp,
            base: OWNER_SCOPE,
            size: 1,
        })),
        rights::READ | rights::DUPLICATE | rights::TRANSFER,
    ));
    description.push_str("@timestamp\n");
    let (producer, consumer) = ChannelEnd::pair();
    producer
        .write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("GPU bootstrap descriptor"));
    PRESENT.store(true, Ordering::Release);
    handles.push(Entry::new(Object::Channel(consumer)));
    text.push_str("@hardware/apple-agx\n");
    crate::println!(
        "agx: scoped firmware, table, mailbox and memory/translation authority available"
    );
}

/// The actual M2 BO allocator composes normal 64/128/256 MiB allocations from
/// private chunks. Only the validated GPU scope receives the fixed 1 GiB pool;
/// other devices and architectures retain the conservative ABI default.
pub fn private_dma_budget(scope: u64) -> u64 {
    if scope == OWNER_SCOPE && PRESENT.load(Ordering::Acquire) {
        1 << 30
    } else {
        dross_abi::dma::private::MAX_PINNED
    }
}

/// Modern Asahi GET_TIME uses physical-counter nanoseconds, not CNTVCT or
/// dross's scheduler epoch. EL1 access is established by a64_to_el1; EL0's
/// CNTKCTL policy remains unchanged. No register selector is accepted.
pub fn timestamp(scope: u64) -> Result<u64, dross_abi::Error> {
    use crate::platform::device_timestamp::{M2_COUNTER_HZ, m2_physical_ns};
    if scope != OWNER_SCOPE || !PRESENT.load(Ordering::Acquire) {
        return Err(dross_abi::Error::NotSupported);
    }
    let frequency: u64;
    // SAFETY: CNTFRQ is an architectural read; reject an unsupported frequency
    // before the platform-specific physical timestamp instruction below.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency,
            options(nomem, nostack, preserves_flags));
    }
    if frequency != M2_COUNTER_HZ {
        return Err(dross_abi::Error::NotSupported);
    }
    let raw: u64;
    // SAFETY: fixed read only, after exact T8112/G14G capsule/frequency gates.
    // ISB orders the counter read; this never changes counter access controls.
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntpct_el0", out(reg) raw,
            options(nomem, nostack, preserves_flags));
    }
    m2_physical_ns(raw, frequency)
}

/// G14's system-connected UAT observes outer-shareable invalidation. One
/// whole-translation transaction is enough for initial bring-up and later
/// batches. The trusted owner must first publish/clean its table writes.
pub fn invalidate_translation(scope: u64) -> Result<(), dross_abi::Error> {
    if scope != OWNER_SCOPE || !PRESENT.load(Ordering::Acquire) {
        return Err(dross_abi::Error::NotSupported);
    }
    // SAFETY: an EL1-only operation, reached only through the exact dedicated
    // maintenance resource on identified T8112/G14G hardware. SYS encodes
    // TLBI VMALLE1OS without raising the generic kernel's assembler baseline.
    unsafe {
        core::arch::asm!(
            "dsb sy",
            "sys #0, c8, c1, #0, xzr",
            "dsb sy",
            "isb",
            options(nostack)
        );
    }
    Ok(())
}
