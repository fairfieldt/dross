//! Device tree resources delegated to userspace drivers. GIC and CPU controls are never included.
use crate::{ipc::Message, object::{Entry, Object}, resource::{Kind, Resource}};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use boot_bundle::boot_profiles::{J413, Sid2};
use core::sync::atomic::{AtomicBool, Ordering};
use dross_abi::io;
const TRANSPORT_BYTES: u64 = 0x200;
static COHERENT_DMA: AtomicBool = AtomicBool::new(false);
pub fn physical_dma_supported() -> bool {
    COHERENT_DMA.load(Ordering::Acquire)
}
/// T8112 has no RAM below 4 GiB; its only physical-DMA user, ANS2, takes 64-bit addresses.
static WIDE_DMA: AtomicBool = AtomicBool::new(false);
pub fn physical_dma_below_4g() -> bool {
    !WIDE_DMA.load(Ordering::Acquire)
}

static WINDOWS: spin::Mutex<Vec<(u64, u64)>> = spin::Mutex::new(Vec::new());
/// PCIe memory windows. Apple's fabric needs non-posted (nGnRnE) stores for
/// SoC MMIO but posted (nGnRE) stores for PCIe BARs; a non-posted store to a
/// BAR stalls the machine (results/apple-m2/wifi-pcie/run-3).
static POSTED: spin::Mutex<Vec<(u64, u64)>> = spin::Mutex::new(Vec::new());
pub(super) fn delegate_posted_window(base: u64, size: u64) {
    delegate_mmio_window(base, size);
    POSTED.lock().push((base, size));
}
pub fn posted_mmio(pa: u64) -> bool {
    POSTED.lock().iter().any(|&(base, size)| pa >= base && pa < base + size)
}
pub(super) fn delegate_mmio_window(base: u64, size: u64) {
    assert!(base % 4096 == 0 && size % 4096 == 0 && !crate::mem::overlaps_ram(base, size));
    WINDOWS.lock().push((base, size));
}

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
    let apple = node.interrupt_parent().and_then(|parent| parent.compatible())
        .is_some_and(|c| c.all().any(|s| s == "apple,aic2"));
    let source = word(4)?.checked_add(if apple { 0 } else { 32 })?;
    crate::irq::configure(source, word(8)? & 3 != 0);
    Some(source)
}

/// The interrupt a node names `name` in `interrupt-names`, as `interrupt_of` gives its first.
pub fn interrupt_named(node: &fdt::node::FdtNode<'_, '_>, name: &str) -> Option<u32> {
    let names = node.property("interrupt-names")?.value;
    let index = names.split(|&b| b == 0).position(|n| n == name.as_bytes())?;
    interrupt_at(node, index)
}

/// A node's `index`th interrupt (three cells each, as `interrupt_of` reads the first).
pub fn interrupt_at(node: &fdt::node::FdtNode<'_, '_>, index: usize) -> Option<u32> {
    let cells = node.property("interrupts")?.value;
    let word = |at: usize| Some(u32::from_be_bytes(cells.get(at..at + 4)?.try_into().ok()?));
    let at = index * 12;
    if word(at)? != 0 {
        return None;
    }
    let apple = node.interrupt_parent().and_then(|parent| parent.compatible())
        .is_some_and(|c| c.all().any(|s| s == "apple,aic2"));
    let source = word(at + 4)?.checked_add(if apple { 0 } else { 32 })?;
    crate::irq::configure(source, word(at + 8)? & 3 != 0);
    Some(source)
}

#[path = "display.rs"]
mod display;
const GPU_DEVICE: u32 = 16;

/// The transports as one range of each resource, the DMA grant, and, if there's a GPU to show it, a framebuffer in
/// RAM: as far as programs can tell, the one firmware leaves on the Mac Pro. QEMU's transports share 4 KiB pages,
/// so they don't delegate separately. Empty transports stay in the range; a driver finds nothing behind them.
pub fn resources(fdt: &fdt::Fdt<'_>, profiles: Option<&[u8]>, rotation: Option<bootinfo::splash::Rotation>, text: &mut String, handles: &mut Vec<Entry>) {
    let root = fdt.find_node("/");
    let compatible = root.and_then(|n| n.compatible());
    let t8112 = compatible.is_some_and(|c| c.all().any(|s| s == "apple,t8112"));
    let j413 = t8112
        && compatible.is_some_and(|c| c.all().any(|s| s == "apple,j413"))
        && root.and_then(|n| n.property("status"))
            .is_none_or(|p| matches!(p.as_str(), Some("okay" | "ok")));
    let profiles = if j413 || profiles.is_some() {
        match J413::decode(profiles, j413) {
            Ok(plan) => {
                crate::println!("DROSS_J413_BOOT_PROFILES_V1: aop={} jack={} sid2={:?}", plan.aop, plan.jack, plan.sid2);
                plan
            }
            Err(reason) => {
                crate::println!("DROSS_J413_BOOT_PROFILES_V1: rejected: {reason:?}");
                J413::default()
            }
        }
    } else {
        J413::default()
    };
    #[cfg(feature="cold-progress-fixture")]
    super::pcie_dma::progress_fixture::resources(fdt,text,handles);
    if t8112 {
        // Module bundles and platform grants share one bounded startup message.
        // Keep the platform collection in its own message as owners are added;
        // init expands it without changing any individual grant or its rights.
        let mut description = String::from("apple-platform-version 1\n");
        // Which DROSSBOOT slot stage 1 loaded (m1n1_trial): boot, previous or trial; none for RAM boots.
        let slot = fdt.find_node("/chosen").and_then(|n| n.property("dross,boot-slot")).and_then(|p| p.as_str())
            .filter(|s| matches!(*s, "boot" | "previous" | "trial")).unwrap_or("none");
        description.push_str(&format!("dross-boot-slot {slot}\n"));
        let mut grants = Vec::new();
        direct_resources(fdt, profiles, rotation, &mut description, &mut grants);
        isp_resources(fdt, &mut description, &mut grants);
        ans_resources(fdt, &mut description, &mut grants);
        crate::println!("aarch64: platform collection holds {} grants", grants.len());
        text.push_str("@hardware/apple-platform\n");
        handles.push(collection(description, grants, "Apple"));
    } else {
        direct_resources(fdt, profiles, rotation, text, handles);
    }
}

/// A platform's grant collection (`hardware/apple-platform`, `hardware/qcom-platform`): the description and the first
/// MSG_HANDLES grants in one message, then the rest MSG_HANDLES at a time, so its size follows the platform's devices
/// rather than one message's limit (hallow's reached 59 of 64 with the ANS interrupts). Init reads messages until it has
/// every grant the description names (user/init/src/platform.rs). The channel holds CHANNEL_DEPTH messages.
pub(super) fn collection(description: String, mut grants: Vec<Entry>, platform: &str) -> Entry {
    assert!(grants.len() <= dross_abi::MSG_HANDLES * dross_abi::CHANNEL_DEPTH, "{platform} platform collection");
    let (producer, consumer) = crate::ipc::ChannelEnd::pair();
    let rest = grants.split_off(grants.len().min(dross_abi::MSG_HANDLES));
    producer.write(Message::new(description.into_bytes(), grants))
        .unwrap_or_else(|_| panic!("{platform} platform bootstrap descriptor"));
    let mut rest = rest.into_iter().peekable();
    while rest.peek().is_some() {
        let part: Vec<Entry> = rest.by_ref().take(dross_abi::MSG_HANDLES).collect();
        producer.write(Message::new(Vec::new(), part)).unwrap_or_else(|_| panic!("{platform} platform grants"));
    }
    Entry::with_rights(Object::Channel(consumer), dross_abi::rights::READ | dross_abi::rights::WAIT | dross_abi::rights::TRANSFER)
}

fn direct_resources(fdt: &fdt::Fdt<'_>, profiles: J413, rotation: Option<bootinfo::splash::Rotation>, text: &mut String, handles: &mut Vec<Entry>) {
    super::qcom::resources(fdt, text, handles);
    super::qcom_hoki::resources(fdt, text, handles);
    usb_resources(fdt, text, handles);
    super::typec::resources(fdt, text, handles);
    mtp_resources(fdt, text, handles);
    dcp_resources(fdt, text, handles);
    smc_resources(fdt, text, handles);
    super::pmgr::resources(fdt, text, handles);
    super::pcie_inventory::resources(fdt, text, handles);
    super::audio::resources(fdt, text, handles);
    super::audio_transport::resources(fdt, text, handles);
    super::audio_cutoff::resources(fdt,text,handles);
    match profiles.sid2 {
        Sid2::Unrequested => {}
        Sid2::Playback => super::audio_playback::resources(fdt, text, handles),
        Sid2::Deny => super::sio_admac_deny::resources(fdt, text, handles),
    }
    if profiles.jack {
        super::audio_jack::resources(fdt, text, handles);
    }
    if profiles.aop {
        super::aop::resources(fdt, text, handles);
    }
    #[cfg(feature="memory-retirement-fixture")]
    crate::memory::fixture::resources(fdt,text,handles);
    super::pinctrl::resources(fdt, text, handles);
    crate::iommu::pcie_resources(fdt,text,handles);
    super::pcie_link::resources(fdt, text, handles);
    super::watchdog::resources(fdt, text, handles);
    super::cpufreq::init(fdt);
    super::pmgr_survey::init(fdt);
    super::gpu::resources(fdt, text, handles);
    let firmware_display = if let Some(fb) = super::board::framebuffer(fdt) {
        #[cfg(feature="enchilada-wake-peer")]let fb=if crate::fbcon::panel(&fb){bootinfo::Framebuffer{height:2160,size:crate::fbcon::APP_BYTES,..fb}}else{fb};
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
            Ok(mut memory) => {
                if rotation.is_some() {
                    memory.mark_scanout_ram();
                }
                let memory = Arc::new(memory);
                if let Some(rotation) = rotation {
                    let fb = bootinfo::Framebuffer { base: memory.page_phys(0), width, height, stride, size, format: bootinfo::PixelFormat::Bgr };
                    if let Some(console) = crate::fbcon::Console::in_ram(&fb, memory.clone(), rotation) {
                        crate::log::init_framebuffer(console);
                    }
                }
                text.push_str(&format!(
                    "@display\ndisplay-width {width}\ndisplay-height {height}\ndisplay-stride {stride}\ndisplay-format bgr\ndisplay-phys {}\n",
                    memory.page_phys(0)
                ));
                handles.push(Entry::new(Object::Memory(memory)));
            }
            Err(error) => crate::println!("aarch64: no framebuffer: {error:?}"),
        }
    }
}

/// The SMC service owns only its mailbox and firmware SRAM. Clients receive a restricted GPIO protocol.
fn smc_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Some(smc)=fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s|s=="apple,t8112-smc"))) else {return;};
    let mailbox=smc.property("mboxes").and_then(|p|p.as_usize()).and_then(|p|fdt.find_phandle(p as u32)).expect("SMC mailbox");
    assert!(mailbox.compatible().is_some_and(|c|c.all().any(|s|s=="apple,asc-mailbox-v4")));
    let sram=smc.reg().unwrap().nth(1).expect("SMC SRAM");
    let mailbox=mailbox.reg().unwrap().next().unwrap();
    for (name,reg) in [("mailbox",mailbox),("sram",sram)] {
        let base=reg.starting_address as u64;let size=reg.size.unwrap() as u64;
        assert!(base%4096==0 && size%4096==0 && !crate::mem::overlaps_ram(base,size));
        WINDOWS.lock().push((base,size));
        text.push_str(&format!("@resource/apple-smc-{name}\napple-smc-{name}-base {base}\napple-smc-{name}-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource {kind:Kind::Physical,base,size}))));
    }
    if fdt.find_node("/").is_some_and(|n| n.compatible().is_some_and(|c| {
        c.all().any(|s| s == "apple,j413")
            && n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112"))
    })) {
        // Fixed source-qualified board role; absent on every other board.
        text.push_str("apple-smc-chip 33042\napple-smc-board apple,j413\napple-smc-radio-profile j413-gp0d-v1\n");
    }
    // The SPMI controller of the PMIC that holds the boot-stage and shutdown-flag cells, for the SMC owner's
    // restart and power-off sequence.
    if let Some(reg) = fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-spmi")))
        .and_then(|n| n.reg().and_then(|mut r| r.next()))
    {
        let (base, size) = (reg.starting_address as u64, 4096);
        assert!(base % 4096 == 0 && reg.size.is_some_and(|s| s as u64 <= size) && !crate::mem::overlaps_ram(base, size));
        WINDOWS.lock().push((base, size));
        text.push_str(&format!("@resource/apple-smc-spmi\napple-smc-spmi-base {base}\napple-smc-spmi-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    }
}

/// MTP's dedicated ASC, SRAM and FIFO. DART registers stay in the kernel; no other coprocessor is delegated.
fn mtp_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let find = |compatible| fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == compatible))
        && n.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok"));
    let Some(mtp) = find("apple,t8112-mtp") else { return; };
    // The mailbox is selected by the MTP phandle, rather than the first ASC on the machine.
    let mailbox = mtp.property("mboxes").and_then(|p| p.as_usize()).and_then(|p| fdt.find_phandle(p as u32)).expect("MTP mailbox phandle");
    assert!(mailbox.compatible().is_some_and(|c| c.all().any(|s| s == "apple,asc-mailbox-v4")));
    // RTKit management and log messages raise this level interrupt while the inbox holds any;
    // with it the owner sleeps instead of polling the mailbox.
    // Trees without interrupt-names list an ASC mailbox's four in the binding's order: send-empty,
    // send-not-empty, recv-empty, recv-not-empty (J413's MTP mailbox).
    let mailbox_irq = interrupt_named(&mailbox, "recv-not-empty").or_else(|| {
        (mailbox.property("interrupts").map(|p| p.value.len()) == Some(48)).then(|| interrupt_at(&mailbox, 3)).flatten()
    });
    let Some(dock) = find("apple,t8112-dockchannel") else { return; };
    let Some(hid) = dock.children().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,dockchannel-hid"))) else { return; };
    let mut registers = mtp.reg().expect("MTP registers");
    let asc = registers.next().expect("MTP ASC");
    let sram = registers.next().expect("MTP SRAM");
    let iommu = mtp.property("iommus").expect("MTP DART").value;
    assert_eq!(iommu.len(), 8);
    let dart = fdt.find_phandle(u32::from_be_bytes(iommu[..4].try_into().unwrap())).expect("MTP DART phandle");
    assert!(dart.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8110-dart")));
    let dart_base = dart.reg().unwrap().next().unwrap().starting_address as u64;
    let sid = u32::from_be_bytes(iommu[4..].try_into().unwrap());
    let Ok(group) = crate::iommu::register_asc(asc.starting_address as u64 + 0x44, (dart_base, sid), interrupt_of(&dart).expect("MTP fault IRQ")) else { return; };
    let mut physical = |name: &str, base: u64, size: u64| {
        assert!(base % 4096 == 0 && size % 4096 == 0 && !crate::mem::overlaps_ram(base, size));
        WINDOWS.lock().push((base, size));
        text.push_str(&format!("@resource/apple-mtp-{name}\napple-mtp-{name}-base {base}\napple-mtp-{name}-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    };
    physical("asc", asc.starting_address as u64, asc.size.unwrap() as u64);
    physical("sram", sram.starting_address as u64, sram.size.unwrap() as u64);
    let mailbox = mailbox.reg().unwrap().next().unwrap();
    physical("mailbox", mailbox.starting_address as u64, mailbox.size.unwrap() as u64);
    let irq_register = dock.reg().unwrap().next().unwrap();
    physical("dockirq", irq_register.starting_address as u64, irq_register.size.unwrap() as u64);
    // One child-address cell, two parent-address cells, one size cell in the T8112 DockChannel binding.
    let ranges = dock.property("ranges").expect("DockChannel ranges").value;
    assert_eq!(ranges.len(), 16);
    assert_eq!(&ranges[..4], &[0; 4]);
    let parent = u64::from_be_bytes(ranges[4..12].try_into().unwrap());
    let mut regs = hid.reg().unwrap();
    let config = regs.next().unwrap();
    let data = regs.next().unwrap();
    assert_eq!(data.starting_address as u64, config.starting_address as u64 + 0x4000);
    assert!(data.starting_address as u64 + data.size.unwrap() as u64 <= u32::from_be_bytes(ranges[12..].try_into().unwrap()) as u64);
    physical("fifo", parent + config.starting_address as u64, 0x8000);
    let irq = interrupt_of(&dock).expect("MTP DockChannel IRQ");
    text.push_str(&format!("@resource/apple-mtp-irq\n@resource/apple-mtp-dma\napple-mtp-irq {irq}\napple-mtp-dma {group}\napple-mtp-granule 16384\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: irq as u64, size: 1 }))));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: group, size: 1 }))));
    if let Some(irq) = mailbox_irq {
        text.push_str(&format!("@resource/apple-mtp-mailbox-irq\napple-mtp-mailbox-irq {irq}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: irq as u64, size: 1 }))));
    }
}

/// The top of the DCP's device-address window the kernel keeps for display registers.
const DCP_REGISTERS: u64 = 32 << 20;
/// The internal display coprocessor iBoot left running: its ASC and mailbox, and
/// its DART streams adopted on iBoot's tables. Device addresses stay within the
/// window m1n1 allocates from (vm-base 0x8_0000_0000 + 0x1000_0000..0x2000_0000).
fn dcp_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Some(dcp) = fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-dcp"))
        && n.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")) else { return; };
    let mailbox = dcp.property("mboxes").and_then(|p| p.as_usize()).and_then(|p| fdt.find_phandle(p as u32)).expect("DCP mailbox phandle");
    assert!(mailbox.compatible().is_some_and(|c| c.all().any(|s| s == "apple,asc-mailbox-v4")));
    // As the MTP's: the inbox's recv-not-empty level interrupt, so apple-dcpd sleeps instead of polling its mailbox.
    let mailbox_irq = interrupt_named(&mailbox, "recv-not-empty").or_else(|| {
        (mailbox.property("interrupts").map(|p| p.value.len()) == Some(48)).then(|| interrupt_at(&mailbox, 3)).flatten()
    });
    let asc = dcp.reg().and_then(|mut r| r.next()).expect("DCP ASC");
    // The coprocessor's stream, the display pipe's and PIODMA's; each is adopted on its own iBoot root.
    let iommu = dcp.property("iommus").expect("DCP DART").value;
    assert_eq!(iommu.len(), 24);
    let window = (0x8_1000_0000, 0x8_2000_0000);
    let mut groups = [0; 3];
    let mut boot_surface = None;
    let mut registers = String::new();
    for (index, (group, cells)) in groups.iter_mut().zip(iommu.chunks_exact(8)).enumerate() {
        let dart = fdt.find_phandle(u32::from_be_bytes(cells[..4].try_into().unwrap())).expect("DCP DART phandle");
        assert!(dart.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8110-dart")));
        let dart_base = dart.reg().unwrap().next().unwrap().starting_address as u64;
        let sid = u32::from_be_bytes(cells[4..].try_into().unwrap());
        let mut devices = Vec::new();
        // Where the display pipe reads iBoot's framebuffer: the surface to put back when a compositor lets go.
        if index == 1 {
            boot_surface = super::board::framebuffer(fdt)
                .and_then(|fb| crate::iommu::find_adopted(dart_base, sid, fb.base, fb.size));
        } else if index == 0 {
            // The display registers the DCP asks for by index (IOMFB map_reg), and the device
            // address it reaches each at. iBoot's tables map none of them on hallow
            // (results/apple-m2/m2-dcp/probe-2b), so the kernel maps those itself, uncached,
            // in the window's top 32 MiB when apple-dcpd adopts the stream. Zero: unreachable.
            let mut next = window.1 - DCP_REGISTERS;
            for (n, reg) in dcp.reg().into_iter().flatten().skip(1).enumerate() {
                let (base, size) = (reg.starting_address as u64, reg.size.unwrap_or(0) as u64);
                let span = size.next_multiple_of(16384);
                let iova = match crate::iommu::find_adopted(dart_base, sid, base, size) {
                    Some(iova) => iova,
                    None if base % 16384 == 0 && size != 0 && next + span <= window.1 => {
                        devices.push((base, span, next));
                        next += span;
                        next - span
                    }
                    None => 0,
                };
                crate::println!("dcp: disp-{n} {base:#x}+{size:#x} at device address {iova:#x}");
                registers.push_str(&format!("apple-dcp-disp-{n}-base {base}\napple-dcp-disp-{n}-size {size}\napple-dcp-disp-{n}-iova {iova}\n"));
            }
        }
        *group = match crate::iommu::register_adopted_asc(asc.starting_address as u64 + 0x44, (dart_base, sid),
            interrupt_of(&dart).expect("DCP DART fault IRQ"), window, devices) {
            Ok(group) => group,
            Err(error) => { crate::println!("dcp: no DART group: {error:?}"); return; }
        };
    }
    let [group, display, piodma] = groups;
    let mut physical = |name: &str, base: u64, size: u64| {
        assert!(base % 4096 == 0 && size % 4096 == 0 && !crate::mem::overlaps_ram(base, size));
        WINDOWS.lock().push((base, size));
        text.push_str(&format!("@resource/apple-dcp-{name}\napple-dcp-{name}-base {base}\napple-dcp-{name}-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    };
    physical("asc", asc.starting_address as u64, asc.size.unwrap() as u64);
    let mailbox = mailbox.reg().unwrap().next().unwrap();
    physical("mailbox", mailbox.starting_address as u64, mailbox.size.unwrap() as u64);
    text.push_str(&format!("@resource/apple-dcp-dma\napple-dcp-dma {group}\napple-dcp-granule 16384\napple-dcp-iova {}\napple-dcp-iova-end {}\n", window.0, window.1 - DCP_REGISTERS));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: group, size: 1 }))));
    text.push_str(&format!("@resource/apple-dcp-display-dma\napple-dcp-display-dma {display}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: display, size: 1 }))));
    text.push_str(&format!("@resource/apple-dcp-piodma-dma\napple-dcp-piodma-dma {piodma}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: piodma, size: 1 }))));
    if let Some(irq) = mailbox_irq {
        text.push_str(&format!("@resource/apple-dcp-mailbox-irq\napple-dcp-mailbox-irq {irq}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: irq as u64, size: 1 }))));
    }
    // Zero when unknown: apple-dcpd then refuses to hand scanout to a compositor it could not restore from.
    if boot_surface.is_none() { crate::println!("dcp: iBoot framebuffer not found in the display DART"); }
    text.push_str(&format!("apple-dcp-boot-surface {}\n", boot_surface.unwrap_or(0)));
    text.push_str(&registers);
}


/// The internal SSD's ANS2 controller: its coprocessor with mailbox, SART and NVMe registers, and trusted physical DMA.
/// ANS2 has no DART: the NVMMU takes physical addresses from the driver's TCBs, so the driver is trusted with DMA.
/// Its two interrupts, where the tree names them: the NVMe controller's (completions) and the mailbox's recv-not-empty
/// (RTKit's messages), so the driver sleeps instead of polling.
fn ans_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    let Some(node) = fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-nvme-ans2"))
        && n.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")) else { return; };
    let phandle = |name: &str| node.property(name).and_then(|p| p.as_usize()).and_then(|p| fdt.find_phandle(p as u32));
    let first = |n: &fdt::node::FdtNode<'_, '_>| n.reg().and_then(|mut r| r.next()).map(|r| (r.starting_address as u64, r.size.unwrap_or(0) as u64));
    let mut registers = node.reg().expect("ANS registers");
    let nvme = registers.next().map(|r| (r.starting_address as u64, r.size.unwrap_or(0) as u64)).expect("ANS NVMe registers");
    let asc = registers.next().map(|r| (r.starting_address as u64, r.size.unwrap_or(0) as u64)).expect("ANS coprocessor registers");
    let mailbox_node = phandle("mboxes");
    let (Some(mailbox), Some(sart)) = (mailbox_node.as_ref().and_then(first), phandle("apple,sart").as_ref().and_then(first)) else { return; };
    // The mailbox follows the coprocessor's CPU registers in one window, as on every M1-M3 ANS2.
    assert!(mailbox.0 > asc.0 && mailbox.0 - asc.0 <= 0x10000, "ANS mailbox outside the coprocessor window");
    let coprocessor = (asc.0, mailbox.0 + mailbox.1 - asc.0);
    for (name, (base, size)) in [("coprocessor", coprocessor), ("nvme", nvme), ("sart", sart)] {
        assert!(base % 4096 == 0 && size % 4096 == 0 && size > 0 && !crate::mem::overlaps_ram(base, size));
        WINDOWS.lock().push((base, size));
        text.push_str(&format!("@resource/apple-ans-{name}\napple-ans-{name}-base {base}\napple-ans-{name}-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    }
    text.push_str(&format!("@resource/apple-ans-dma\napple-ans-mailbox-offset {}\n", mailbox.0 - asc.0));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(Kind::PhysicalDma, 1)))));
    // As the MTP's: trees without interrupt-names list an ASC mailbox's four in the binding's order.
    let mailbox_irq = mailbox_node.as_ref().and_then(|m| interrupt_named(m, "recv-not-empty").or_else(|| {
        (m.property("interrupts").map(|p| p.value.len()) == Some(48)).then(|| interrupt_at(m, 3)).flatten()
    }));
    for (name, irq) in [("irq", interrupt_of(&node)), ("mailbox-irq", mailbox_irq)] {
        let Some(irq) = irq else { continue };
        text.push_str(&format!("@resource/apple-ans-{name}\napple-ans-{name} {irq}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: irq as u64, size: 1 }))));
    }
    WIDE_DMA.store(true, Ordering::Release);
    COHERENT_DMA.store(true, Ordering::Release);
}

/// The camera ISP, stopped with its firmware loaded by iBoot: the coprocessor block, the page holding its
/// mailbox and GPIO words, the PMGR page of its own power domains (isp_set*, 0x4000..0x4060), its interrupt,
/// and its three DARTs as one group. m1n1 lists the firmware's segments and heap in /reserved-memory with
/// the device address of each (iommu-addresses); the kernel maps those when the driver takes the group.
fn isp_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    const POWER_SYS: u64 = bootinfo::apple_pmgr::BASE + 0x438;
    const POWER_SETS: u64 = bootinfo::apple_pmgr::BASE + 0x4000;
    let Some(isp) = fdt.all_nodes().find(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-isp"))
        && n.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")) else { return; };
    let word = |bytes: &[u8]| u32::from_be_bytes(bytes.try_into().unwrap());
    let long = |bytes: &[u8]| u64::from_be_bytes(bytes.try_into().unwrap());
    let Some(phandle) = isp.property("phandle").filter(|p| p.value.len() == 4).map(|p| word(p.value)) else { return; };
    let mut firmware = Vec::new();
    for node in fdt.find_node("/reserved-memory").into_iter().flat_map(|n| n.children()) {
        let Some(addresses) = node.property("iommu-addresses").map(|p| p.value) else { continue };
        let Some((base, size)) = node.reg().and_then(|mut r| r.next()).map(|r| (r.starting_address as u64, r.size.unwrap_or(0) as u64)) else { continue };
        for entry in addresses.chunks_exact(20).filter(|e| word(&e[..4]) == phandle) {
            let (iova, len) = (long(&entry[4..12]), long(&entry[12..]));
            if len == 0 || len > size || (base | len | iova) % 16384 != 0 || crate::mem::overlaps_ram(base, len) {
                crate::println!("isp: unusable firmware memory {base:#x}+{len:#x} at {iova:#x}");
                return;
            }
            firmware.push((base, len, iova));
        }
    }
    // Text, data and heap, contiguous from device address 0: the top is where the driver's own buffers start.
    firmware.sort_by_key(|&(_, _, iova)| iova);
    let mut top = 0;
    for &(_, len, iova) in &firmware {
        if iova != top { crate::println!("isp: firmware memory is not contiguous at {iova:#x}"); return; }
        top += len;
    }
    if firmware.len() < 3 { crate::println!("isp: no firmware memory from the boot loader"); return; }
    let mut registers = isp.reg().expect("ISP registers");
    let coproc = registers.next().expect("ISP coprocessor");
    let (coproc, coproc_size) = (coproc.starting_address as u64, coproc.size.unwrap_or(0) as u64);
    let words: Vec<u64> = registers.map(|r| r.starting_address as u64).collect();
    let page = words.first().copied().unwrap_or(0) & !0x3fff;
    if words.len() != 3 || words.iter().any(|w| w & !0x3fff != page) { return; }
    let iommu = isp.property("iommus").expect("ISP DARTs").value;
    assert_eq!(iommu.len(), 24);
    let mut streams = Vec::new();
    let mut fault = None;
    for cells in iommu.chunks_exact(8) {
        let dart = fdt.find_phandle(word(&cells[..4])).expect("ISP DART phandle");
        assert!(dart.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8110-dart")));
        streams.push((dart.reg().unwrap().next().unwrap().starting_address as u64, word(&cells[4..])));
        let irq = interrupt_of(&dart).expect("ISP DART fault IRQ");
        assert!(fault.is_none_or(|old| old == irq), "ISP DART fault group");
        fault = Some(irq);
    }
    let Ok(group) = crate::iommu::register_isp(coproc + 0x1400044, POWER_SYS, POWER_SETS, streams, fault.unwrap(), firmware) else { return; };
    let irq = interrupt_of(&isp).expect("ISP IRQ");
    let platform = isp.property("apple,platform-id").map_or(0, |p| word(p.value));
    for (name, base, size) in [("coproc", coproc, coproc_size), ("words", page, 0x4000), ("power", POWER_SETS, 0x1000)] {
        assert!(base % 4096 == 0 && size % 4096 == 0 && size > 0 && !crate::mem::overlaps_ram(base, size));
        WINDOWS.lock().push((base, size));
        text.push_str(&format!("@resource/apple-isp-{name}\napple-isp-{name}-base {base}\napple-isp-{name}-size {size}\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size }))));
    }
    text.push_str(&format!("@resource/apple-isp-irq\n@resource/apple-isp-dma\napple-isp-irq {irq}\napple-isp-dma {group}\n\
apple-isp-heap-top {top}\napple-isp-platform {platform}\napple-isp-mbox {}\napple-isp-gpio {}\napple-isp-mbox2 {}\n",
        words[0] - page, words[1] - page, words[2] - page));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: irq as u64, size: 1 }))));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: group, size: 1 }))));
    crate::println!("isp: firmware memory to {top:#x}, DART group {group}, platform {platform}");
}

/// J413's two DWC3 instances each have separate read/write DART streams. Keep all DART registers privileged.
fn usb_resources(fdt: &fdt::Fdt<'_>, text: &mut String, handles: &mut Vec<Entry>) {
    for (index, node) in fdt.all_nodes().filter(|node| {
        node.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8112-dwc3"))
            && node.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")
    }).enumerate() {
        let core = node.reg().and_then(|mut r| r.next()).expect("Apple USB core");
        let base = core.starting_address as u64;
        assert!(base % 4096 == 0 && core.size.is_some_and(|n| n <= 0x10000));
        let source = interrupt_of(&node).expect("Apple USB interrupt");
        let iommu = node.property("iommus").expect("USB DART streams").value;
        assert_eq!(iommu.len(), 16, "USB needs two DART streams");
        let mut streams = [(0, 0); 2];
        let mut fault_irq = None;
        for (stream, cells) in streams.iter_mut().zip(iommu.chunks_exact(8)) {
            let phandle = u32::from_be_bytes(cells[..4].try_into().unwrap());
            let dart = fdt.find_phandle(phandle).expect("USB DART");
            assert!(dart.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8110-dart")));
            *stream = (dart.reg().and_then(|mut r| r.next()).expect("DART registers").starting_address as u64,
                u32::from_be_bytes(cells[4..].try_into().unwrap()));
            let irq = interrupt_of(&dart).expect("DART fault interrupt");
            assert!(fault_irq.is_none_or(|old| old == irq), "USB DART fault group");
            fault_irq = Some(irq);
        }
        let power = node.property("power-domains").expect("USB power domain").as_usize().expect("USB power phandle") as u32;
        let power = fdt.all_nodes().filter(|n| n.compatible().is_some_and(|c| c.all().any(|s| s == "apple,pmgr")))
            .find_map(|pmgr| {
                let register = pmgr.children().find(|n| n.property("phandle").and_then(|p| p.as_usize()) == Some(power as usize))?;
                Some(pmgr.reg()?.next()?.starting_address as u64 + register.reg()?.next()?.starting_address as u64)
            }).expect("USB PMGR register");
        // The Type-C PHY holds the controller in reset between owners (PIPEHANDLER_AON_GEN, register 0x1c, bit 0).
        let reset = node.property("phys").and_then(|p| p.value.get(..4)).map(|c| u32::from_be_bytes(c.try_into().unwrap()))
            .and_then(|p| fdt.find_phandle(p))
            .filter(|phy| phy.compatible().is_some_and(|c| c.all().any(|s| s == "apple,t8103-atcphy")))
            .and_then(|phy| {
                let names = phy.property("reg-names")?.value;
                let index = names.split(|&b| b == 0).position(|n| n == b"pipehandler")?;
                Some(phy.reg()?.nth(index)?.starting_address as u64 + 0x1c)
            });
        let Ok(group) = crate::iommu::register(base, power, reset, streams, fault_irq.unwrap()) else { continue; };
        WINDOWS.lock().push((base, 0x10000));
        text.push_str(&format!("@resource/apple-usb-{index}-mmio\n@resource/apple-usb-{index}-irq\n@resource/apple-usb-{index}-dma\napple-usb-{index}-base {base}\napple-usb-{index}-irq {source}\napple-usb-{index}-dma {group}\napple-usb-{index}-granule 16384\n"));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base, size: 0x10000 }))));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: source as u64, size: 1 }))));
        handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::SocDma, base: group, size: 1 }))));
    }
}

/// The second message to a program embedded in the kernel.
pub fn bootstrap(fdt: &fdt::Fdt<'_>) -> Message {
    let mut text = String::from("platform qemu-virt\n");
    let mut handles = Vec::new();
    resources(fdt, None, None, &mut text, &mut handles);
    Message::new(text.into_bytes(), handles)
}
