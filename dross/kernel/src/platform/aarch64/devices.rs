//! Device tree resources delegated to userspace drivers. GIC and CPU controls are never included.
use crate::{ipc::Message, object::{Entry, Object}, resource::{Kind, Resource}};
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

/// A node's first interrupt as an INTID, with its trigger configured from the tree. Only shared peripheral interrupts.
pub fn interrupt_of(node: &fdt::node::FdtNode<'_, '_>) -> Option<u32> {
    let cells = node.property("interrupts")?.value;
    let word = |at: usize| Some(u32::from_be_bytes(cells.get(at..at + 4)?.try_into().ok()?));
    if word(0)? != 0 {
        return None;
    }
    let source = 32 + word(4)?;
    crate::irq::configure(source, word(8)? & 3 != 0);
    Some(source)
}

/// One `virtio/N BASE SIZE IRQ` line and two handles per present transport, then the DMA capability.
/// QEMU's transports share 4 KiB pages, so each grant is its whole page.
pub fn bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut text = String::from("platform qemu-virt\n");
    let mut handles = Vec::new();
    let mut count = 0;
    let mut granted: Vec<u64> = Vec::new();
    for node in fdt.all_nodes().filter(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "virtio,mmio"))) {
        let Some(reg) = node.reg().and_then(|mut r| r.next()) else {
            continue;
        };
        let base = reg.starting_address as u64;
        let page = base & !4095;
        let Some(source) = interrupt_of(&node) else {
            continue;
        };
        let mapped = crate::mem::map_mmio(base, 4);
        // "virt" and a device behind this transport.
        if dross_abi::io::read32(mapped) != 0x7472_6976 || dross_abi::io::read32(mapped + 8) == 0 {
            continue;
        }
        text.push_str(&format!("@resource/virtio/{count}\n@resource/virtio-irq/{count}\nvirtio/{count} {base:#x} {source}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base: page, size: 4096 }))));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: source as u64, size: 1 }))));
        if !granted.contains(&page) {
            granted.push(page);
            WINDOWS.lock().push((page, 4096));
        }
        count += 1;
    }
    text.push_str(&format!("virtio-count {count}\n"));
    // Virt declares its devices coherent, in the tree's root; it has no IOMMU unless asked for one.
    if count != 0 && fdt.find_node("/").is_some_and(|n| n.property("dma-coherent").is_some()) {
        text.push_str("@resource/dma-physical\ndma coherent-physical\n");
        handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(Kind::PhysicalDma, 1)))));
        COHERENT_DMA.store(true, Ordering::Release);
    }
    Message::new(text.into_bytes(), handles)
}
