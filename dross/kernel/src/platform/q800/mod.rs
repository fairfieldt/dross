//! Direct boot on QEMU's 68040 Quadra 800. The scheduler and bootstrap
//! process are the same as on the other Dross boards.
use crate::{
    arch::StackBounds, cpu, mem, paging, sched,
    ipc::{ChannelEnd, Message}, memory::Memory, object::{Entry, Object},
    resource::{Kind, Resource},
};
use alloc::{format, string::String, sync::Arc, vec::Vec};
use bootinfo::{MemoryMap, Region, RegionKind};

#[path = "../fdt/log.rs"]
pub mod log;
#[path = "../fdt/pm.rs"]
pub mod pm;
pub mod audio;
pub mod display;
pub mod esp;
pub mod input;
pub mod timer;

const SCC: usize = 0x5000_c020;
const PAGE: u64 = 4096;
const STACK_PAGES: usize = 16;
const SCC_PAGE: u64 = (SCC as u64) & !(PAGE - 1);

#[repr(C)]
struct Boot {
    ram_end: u32,
    initrd: u32,
    initrd_len: u32,
}

unsafe extern "C" {
    fn quadra_boot(info: u32, boot: *mut Boot) -> bool;
    fn serial_init();
    fn q800_enable_mmu(srp: u32, urp: u32);
    static __writable: u8;
}

#[macro_export]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}

pub fn uart_put(b: u8) {
    unsafe {
        while ((SCC + 2) as *const u8).read_volatile() & 4 == 0 {
            core::hint::spin_loop();
        }
        ((SCC + 6) as *mut u8).write_volatile(b);
    }
}

// Specifically delegated SCC page; not a general Physical resource.
pub fn device_memory_allowed(physical: u64, length: u64) -> bool {
    (physical == SCC_PAGE && length == PAGE) || audio::range_allowed(physical, length) || esp::allows(physical, length)
}
pub fn physical_dma_supported() -> bool { false }
pub fn physical_dma_below_4g() -> bool { false }

pub mod power {
    pub fn set_restart_reason(_: u64) -> Result<(), dross_abi::Error> {
        Err(dross_abi::Error::NotSupported)
    }
    pub fn reset() -> ! { off(false) }
    pub fn soft_off() -> ! { off(true) }
    pub fn off(_: bool) -> ! {
        crate::log_ring::finish();
        crate::cpu::halt_forever()
    }
}

#[unsafe(no_mangle)]
extern "C" fn q800_boot(info: u32) -> ! {
    unsafe { serial_init() };
    display::configure();
    crate::println!("Dross/m68k: shared kernel on QEMU Quadra 800 (68040)");
    crate::println!("DROSS_SOURCE_SHA={}", env!("DROSS_SOURCE_SHA"));
    let mut boot = Boot { ram_end: 0, initrd: 0, initrd_len: 0 };
    assert!(unsafe { quadra_boot(info, &raw mut boot) }, "invalid q800 bootinfo");
    let end = u64::from(boot.ram_end);
    let image_end = (u64::from(info) + PAGE).next_multiple_of(PAGE);
    let bundle = u64::from(boot.initrd);
    let bundle_end = (bundle + u64::from(boot.initrd_len)).next_multiple_of(PAGE);
    let region = |start, end, kind| Region {
        start, pages: (end - start) / PAGE, kind,
        efi_type: if kind == RegionKind::Usable { 7 } else { 0 },
    };
    let regions = [
        region(0, image_end, RegionKind::Kernel),
        region(image_end, bundle, RegionKind::Usable),
        region(bundle, bundle_end, RegionKind::Kernel),
        region(bundle_end, end, RegionKind::Usable),
    ];
    let info = MemoryMap { entries: &regions, phys_limit: end };
    mem::init(&info);
    let (srp, urp) = paging::init_kernel_space(end, 0x10000, &raw const __writable as u64, &raw const __writable as u64);
    unsafe { q800_enable_mmu(srp as u32, urp as u32) };
    crate::heap::init();
    mem::record_ram(&info);
    display::init_console();
    crate::println!("display: {}x{} bgr, stride {} px, offset {:#x}, VRAM {:#x}", display::WIDTH, display::HEIGHT, display::STRIDE, display::OFFSET, display::VRAM_BASE);
    let base = mem::alloc_stack(STACK_PAGES);
    let stack = StackBounds { limit: base, top: base + (STACK_PAGES as u64) * PAGE };
    let state = (boot, stack);
    unsafe { crate::arch::run_on_stack(core::ptr::null_mut(), stack, boot_cpu, &raw const state as u64) }
}

extern "C" fn boot_cpu(arg: u64) -> ! {
    let (boot, stack) = unsafe { &*(arg as *const (Boot, StackBounds)) };
    crate::time::init(timer::HZ);
    let pc = cpu::prepare(0, 0, *stack);
    cpu::enter(pc);
    cpu::publish(pc);
    sched::init_cpu();
    crate::smp::set_online(1);
    timer::init();
    let input = input::init();
    let start = u64::from(boot.initrd);
    let bytes = unsafe { core::slice::from_raw_parts(mem::virt(start) as *const u8, boot.initrd_len as usize) };
    let directory = boot_bundle::directory::Directory::parse(bytes).expect("q800 boot bundle");
    crate::census::note_boot_modules(bytes.len() as u64);
    let module = |m: &boot_bundle::directory::Module| Memory::module(start + m.offset as u64, m.size as u64);
    crate::random::initialize(directory.find("entropy.seed").map(|m| module(&m)));
    let init = Arc::new(module(&directory.find("init").expect("no init in q800 bundle")));
    // The Dross bundle's packaging time, not a fresh reading from a Quadra RTC.
    let epoch = directory.find("boot-epoch").and_then(|m| {
        core::str::from_utf8(&bytes[m.offset..m.offset + m.size]).ok()?.trim().parse::<u64>().ok()
    }).unwrap_or(0);
    crate::time::set_boot_epoch(epoch);
    let mut text = String::from("platform q800\ncpus 1\n");
    let mut handles = Vec::new();
    let mut add = |name: &str, object| {
        text.push_str(&format!("@{name}\n"));
        handles.push(Entry::new(object));
    };
    for m in directory.iter().filter(|m| !matches!(m.name, "init" | "entropy.seed" | "boot-epoch")) {
        add(&format!("module/{}", m.name), Object::Memory(Arc::new(module(&m))));
    }
    add("serial", Object::Memory(Arc::new(Memory::device(SCC_PAGE, PAGE))));
    add("resource/system", Object::Resource(Arc::new(Resource::root(Kind::System, dross_abi::telemetry::SYSTEM_SLOTS))));
    add("display", Object::Memory(Arc::new(Memory::display(display::VRAM_BASE, display::SIZE))));
    text.push_str("@audio\n");
    handles.push(Entry::with_rights(
        Object::Memory(Arc::new(audio::memory())),
        dross_abi::rights::READ | dross_abi::rights::WRITE | dross_abi::rights::MAP
            | dross_abi::rights::DUPLICATE | dross_abi::rights::TRANSFER,
    ));
    text.push_str("@esp\n");
    handles.push(Entry::new(Object::Memory(Arc::new(Memory::device(esp::BASE, esp::BYTES)))));
    for (name, entry) in input.entries() {
        text.push_str(&format!("@{name}\n"));
        handles.push(entry);
    }
    text.push_str(&format!(
        "boot-epoch {epoch}\ndisplay-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-offset {}\ndisplay-format bgr\n",
        display::WIDTH, display::HEIGHT, display::STRIDE, display::OFFSET
    ));
    let (tx, rx) = ChannelEnd::pair();
    tx.write(Message::new(text.into_bytes(), handles)).map_err(|(error, _)| error).expect("init bootstrap");
    crate::process::spawn("init", &init, 0, Some(Entry::new(Object::Channel(rx)))).expect("q800 init");
    crate::println!("boot ok: 68040 shared scheduler starting init");
    sched::idle()
}
