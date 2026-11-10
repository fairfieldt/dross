//! Device tree resources delegated to userspace drivers. GIC and CPU controls are never included.
use crate::{ipc::Message, object::{Entry, Object}, resource::{Kind, Resource}};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::io;
const TRANSPORT_BYTES: u64 = 0x200;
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

#[path = "display.rs"]
mod display;
const GPU_DEVICE: u32 = 16;

/// The transports as one range of each resource, the DMA grant, and, if there's a GPU to show it, a framebuffer in
/// RAM: as far as programs can tell, the one firmware leaves on the Mac Pro. QEMU's transports share 4 KiB pages,
/// so they don't delegate separately. Empty transports stay in the range; a driver finds nothing behind them.
pub fn resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let firmware_display = if let Some(fb) = super::board::framebuffer(fdt) {
        let page = fb.base & !4095;
        let offset = fb.base - page;
        let size = (offset + fb.size).next_multiple_of(4096);
        let format = match fb.format {
            bootinfo::PixelFormat::Rgb => "rgb",
            bootinfo::PixelFormat::Bgr => "bgr",
            bootinfo::PixelFormat::Bgr10 => "x2r10g10b10",
        };
        handles.push(Entry::new(Object::Memory(Arc::new(crate::memory::Memory::display(page, size)))));
        text.push_str(&format!("@display\ndisplay-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-offset {offset}\ndisplay-format {format}\n", fb.width, fb.height, fb.stride));
        true
    } else { false };
    let mut transports: Vec<(u64, u32)> = Vec::new();
    for node in fdt.all_nodes().filter(|n| {
        n.compatible()
            .is_some_and(|c| c.all().any(|s| s == "virtio,mmio"))
    }) {
        let (Some(reg), Some(source)) =
            (node.reg().and_then(|mut r| r.next()), interrupt_of(&node))
        else {
            continue;
        };
        transports.push((reg.starting_address as u64, source));
    }
    transports.sort_unstable();
    let (Some(&(base, first)), Some(&(last, _))) = (transports.first(), transports.last()) else {
        return;
    };
    let count = transports.len() as u64;
    let contiguous = transports.iter().enumerate().all(|(index, &(address, source))| {
        address == base + index as u64 * TRANSPORT_BYTES && source == first + index as u32
    });
    let page = base & !4095;
    let bytes = (last + TRANSPORT_BYTES).next_multiple_of(4096) - page;
    if !contiguous || crate::mem::overlaps_ram(page, bytes) {
        crate::println!("aarch64: unexpected virtio transports; not delegated");
        return;
    }
    let mapped = crate::mem::map_mmio(base, count * TRANSPORT_BYTES);
    let device = |index: u64| {
        let registers = mapped + index * TRANSPORT_BYTES;
        (io::read32(registers) == 0x7472_6976 && io::read32(registers + 4) == 2).then(|| io::read32(registers + 8))
    };
    if (0..count).all(|index| device(index).is_none_or(|id| id == 0)) {
        return;
    }
    WINDOWS.lock().push((page, bytes));
    text.push_str(&format!("@resource/virtio\n@resource/virtio-irq\nvirtio-base {base}\nvirtio-count {count}\nvirtio-irq {first}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base: page, size: bytes }))));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: first as u64, size: count }))));
    // Virt declares its devices coherent in the tree's root; it has no IOMMU unless asked for one.
    if fdt.find_node("/").is_some_and(|n| n.property("dma-coherent").is_some()) {
        text.push_str("@resource/dma-physical\n");
        handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(Kind::PhysicalDma, 1)))));
        COHERENT_DMA.store(true, Ordering::Release);
    }
    if !firmware_display && (0..count).any(|index| device(index) == Some(GPU_DEVICE)) {
        let (width, height) =
            display::geometry(fdt.chosen().bootargs().unwrap_or("")).unwrap_or(display::DEFAULT);
        // As in a firmware framebuffer's description, the stride counts pixels.
        let stride = width;
        let size = (stride * height) as u64 * 4;
        match crate::memory::Memory::anonymous(size.next_multiple_of(4096), true, false) {
            Ok(memory) => {
                text.push_str(&format!(
                    "@display\ndisplay-width {width}\ndisplay-height {height}\ndisplay-stride {stride}\ndisplay-format bgr\ndisplay-phys {}\n",
                    memory.page_phys(0)
                ));
                handles.push(Entry::new(Object::Memory(Arc::new(memory))));
            }
            Err(error) => crate::println!("aarch64: no framebuffer: {error:?}"),
        }
    }
}

/// The second message to a program embedded in the kernel.
pub fn bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut text = String::from("platform qemu-virt\n");
    let mut handles = Vec::new();
    resources(fdt, &mut text, &mut handles);
    Message::new(text.into_bytes(), handles)
}
