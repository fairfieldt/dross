//! Device-tree AArch64 boards entered like Linux: Image, device tree, PSCI, GICv3, generic timer. QEMU virt and the OnePlus 6T.
mod board;
mod devices;
mod map;
#[path = "../fdt/boot.rs"]
mod boot;
#[path = "../fdt/memory.rs"]
mod memory;
#[path = "../fdt/log.rs"]
pub mod log;
#[path = "../fdt/pm.rs"]
pub mod pm;
pub use devices::{physical_dma_supported, resources as boot_resources};
use crate::{
    cpu,
    ipc::{ChannelEnd, Message},
    mem,
    memory::Memory,
    object::{Entry, Object},
    paging::{self, ACCESSED, AP_READ_ONLY, ATTR_DEVICE_BLOCK, ATTR_NONCACHED, ATTR_NORMAL, DEVICE_MAP, NOT_GLOBAL, PXN, SHAREABLE, UXN},
    process,
    resource::{Kind, Resource},
    sched,
};
use alloc::{sync::Arc, vec::Vec};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use dross_abi::io;
/// How much physical address space the direct map can reach.
const RAM_LIMIT: u64 = 1 << 39;
/// Where the image is linked; it's mapped there wherever it was loaded.
const IMAGE_VA: u64 = 0xffff_ffff_8020_0000;
const FRAMEBUFFER_VA: u64 = 0xffff_fff1_0000_0000;
/// The largest device tree the kernel takes, which is what it maps to read one. QEMU doubles a -dtb's size with free space.
const TREE_LIMIT: u64 = 4 << 20;
/// How long a result stays on the screen before the phone resets.
const RESULT_HOLD_S: u64 = 30;
#[repr(C, align(4096))]
struct Table([u64; 512]);
#[unsafe(no_mangle)]
static mut IDENTITY_L0: Table = Table([0; 512]);
#[unsafe(no_mangle)]
static mut KERNEL_L0: Table = Table([0; 512]);
static mut EMPTY_L0: Table = Table([0; 512]);
/// The linked address of the image less its physical one.
static IMAGE_OFFSET: AtomicU64 = AtomicU64::new(0);
static UART: AtomicU64 = AtomicU64::new(0);
static UART_GENI: AtomicBool = AtomicBool::new(false);
// Set before the first UART write, independently of time/per-CPU init.
static UART_WAIT_TICKS: AtomicU64 = AtomicU64::new(1);
const PSCI_NONE: u8 = 0;
const PSCI_HVC: u8 = 1;
const PSCI_SMC: u8 = 2;
static PSCI: AtomicU8 = AtomicU8::new(PSCI_NONE);
static CAN_POWER_OFF: AtomicBool = AtomicBool::new(false);
unsafe extern "C" {
    static __kernel_end: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    fn a64_secondary();
}
global_asm!(
    r#"
.section .text.entry
.global _start
_start:
    // The Linux arm64 Image header: 4 KiB pages, at RAM + 2 MiB where a loader honors that, and anywhere else as well.
    b a64_start
    .word 0
    .quad 0x200000
    .quad __image_size
    .quad 10
    .quad 0
    .quad 0
    .quad 0
    .ascii "ARM\x64"
    .word 0
a64_start:
    msr daifset, #15
    mov x19, x0
    adr x20, _start
    bl a64_to_el1
    msr tpidr_el1, xzr
    mrs x0, currentel
    cmp x0, #4
    b.ne a64_hang
    // With the MMU off everything here is physical, as PC-relative addresses come out that way, and memory is
    // uncached: drop any lines over the zeroed and built ranges so they aren't seen once the caches are on.
    adrp x0, __bss_start
    add x0, x0, :lo12:__bss_start
    adrp x1, __bss_end
    add x1, x1, :lo12:__bss_end
    bl a64_invalidate
    adrp x0, __bss_start
    add x0, x0, :lo12:__bss_start
    adrp x1, __bss_end
    add x1, x1, :lo12:__bss_end
1:  cmp x0, x1
    b.hs 2f
    stp xzr, xzr, [x0], #16
    b 1b
2:  adrp x0, A64_BOOT_STACK
    add x0, x0, :lo12:A64_BOOT_STACK
    add sp, x0, #65536
    mov x0, x19
    bl a64_build_tables
    bl a64_mmu_on
    ldr x0, =a64_high
    br x0
a64_high:
    adrp x0, A64_BOOT_STACK
    add x0, x0, :lo12:A64_BOOT_STACK
    add sp, x0, #65536
    mov x0, x19
    mov x1, x20
    bl a64_boot
a64_hang:
    wfe
    b a64_hang
.global a64_secondary
a64_secondary:
    msr daifset, #15
    mov x19, x0
    bl a64_to_el1
    msr tpidr_el1, xzr
    bl a64_mmu_on
    ldr x0, =a64_secondary_high
    br x0
a64_secondary_high:
    mov sp, x19
    mrs x0, mpidr_el1
    bl a64_ap
    b a64_hang
// Firmware may enter at EL2. Nothing here uses it, so give EL1 what it needs and go there.
a64_to_el1:
    mrs x9, currentel
    cmp x9, #8
    b.ne 1f
    // EL1 runs AArch64 and doesn't trap to EL2, keeping whichever way E2H has to be.
    mrs x9, hcr_el2
    orr x9, x9, #(1 << 31)
    bic x9, x9, #(1 << 27)
    msr hcr_el2, x9
    // The physical counter and timer, in both of the register's layouts.
    mrs x9, cnthctl_el2
    orr x9, x9, #3
    orr x9, x9, #0xc00
    msr cnthctl_el2, x9
    msr cntvoff_el2, xzr
    msr vttbr_el2, xzr
    // ICC_SRE_EL2: the GIC's system registers, for EL1 too.
    mrs x9, s3_4_c12_c9_5
    orr x9, x9, #1
    orr x9, x9, #8
    msr s3_4_c12_c9_5, x9
    isb
    // EL1h with everything masked.
    mov x9, #0x3c5
    msr spsr_el2, x9
    msr elr_el2, x30
    eret
1:  ret
a64_invalidate:
    mrs x2, ctr_el0
    ubfx x2, x2, #16, #4
    mov x3, #4
    lsl x2, x3, x2
1:  cmp x0, x1
    b.hs 2f
    dc ivac, x0
    add x0, x0, x2
    b 1b
2:  dsb sy
    ret
a64_mmu_on:
    // Attribute 0: normal write-back. 1: device nGnRE. 2: normal non-cacheable.
    movz x0, #0x04ff
    movk x0, #0x44, lsl #16
    msr mair_el1, x0
    // 48-bit addresses and 4 KiB pages in both halves, walks cacheable and inner shareable.
    movz x0, #0x3510
    movk x0, #0xb510, lsl #16
    mrs x1, id_aa64mmfr0_el1
    bfi x0, x1, #32, #3
    msr tcr_el1, x0
    adrp x0, IDENTITY_L0
    add x0, x0, :lo12:IDENTITY_L0
    msr ttbr0_el1, x0
    adrp x0, KERNEL_L0
    add x0, x0, :lo12:KERNEL_L0
    msr ttbr1_el1, x0
    isb
    tlbi vmalle1
    dsb nsh
    isb
    // M C SA SA0 I DZE UCT nTWI nTWE UCI and the reserved-one bits; SPAN stays set until PAN is known.
    movz x0, #0xd81d
    movk x0, #0x34d5, lsl #16
    msr sctlr_el1, x0
    isb
    ret
.ltorg
.section .bss
.balign 16
.global A64_BOOT_STACK
A64_BOOT_STACK:
    .space 65536
"#
);
/// Runs with the MMU off, at the physical load address. It only uses PC-relative addresses, and everything it
/// writes is in the zeroed BSS. Maps what the kernel runs on until it can read the tree: this code's own page at its
/// physical address, device registers, the image, and the tree, none of them firmware's memory.
#[unsafe(no_mangle)]
extern "C" fn a64_build_tables(dtb: u64) {
    let mapper = map::Mapper { offset: 0 };
    let normal = ACCESSED | SHAREABLE | ATTR_NORMAL;
    unsafe {
        let identity = core::ptr::addr_of_mut!(IDENTITY_L0) as *mut u64;
        let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
        let start = core::ptr::addr_of!(_start_marker) as u64;
        let text_end = core::ptr::addr_of!(__text_end) as u64;
        let rodata_end = core::ptr::addr_of!(__rodata_end) as u64;
        let end = core::ptr::addr_of!(__kernel_end) as u64;
        let total = u32::from_be(((dtb + 4) as *const u32).read_volatile()) as u64;
        let tree_start = dtb & !4095;
        let tree_end = (dtb + total.min(TREE_LIMIT)).next_multiple_of(4096);
        let mapped = mapper.map(identity, start, start, 4096, normal | NOT_GLOBAL)
            && mapper.map(root, DEVICE_MAP, 0, 1 << 30, ACCESSED | ATTR_DEVICE_BLOCK | PXN | UXN)
            && mapper.map(root, IMAGE_VA, start, text_end - start, normal | AP_READ_ONLY | UXN)
            && mapper.map(root, IMAGE_VA + (text_end - start), text_end, rodata_end - text_end, normal | AP_READ_ONLY | PXN | UXN)
            && mapper.map(root, IMAGE_VA + (rodata_end - start), rodata_end, end - rodata_end, normal | PXN | UXN)
            && mapper.map(root, mem::virt(tree_start), tree_start, tree_end - tree_start, normal | PXN | UXN);
        if !mapped {
            a64_tables_exhausted();
        }
        // Nothing here is seen through the caches until the MMU comes on.
        let bss = core::ptr::addr_of!(__bss_start) as u64;
        let bss_end = core::ptr::addr_of!(__bss_end) as u64;
        a64_invalidate(bss, bss_end);
    }
}
unsafe extern "C" {
    #[link_name = "_start"]
    static _start_marker: u8;
    static __bss_start: u8;
    static __bss_end: u8;
    fn a64_invalidate(start: u64, end: u64);
}
fn a64_tables_exhausted() -> ! {
    loop {
        unsafe { asm!("wfe") };
    }
}
/// RAM the tree doesn't keep for firmware, and the image, which is RAM whatever the tree says.
fn map_direct(board: &board::Board, image: (u64, u64)) {
    let mapper = map::Mapper { offset: IMAGE_OFFSET.load(Ordering::Relaxed) };
    let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
    let attributes = ACCESSED | SHAREABLE | ATTR_NORMAL | PXN | UXN;
    let mut holes = [(0, 0); 64];
    let holes = &mut holes[..board.holes().len()];
    holes.copy_from_slice(board.holes());
    let mut usable = [(0, 0); 96];
    let count = bootinfo::direct_map::usable(board.ram(), holes, &mut usable).expect("fragmented RAM");
    unsafe {
        for &(start, end) in &usable[..count] {
            assert!(mapper.map(root, mem::virt(start), start, end - start, attributes), "direct map tables");
        }
        assert!(mapper.map(root, mem::virt(image.0), image.0, image.1 - image.0, attributes), "direct map tables");
        asm!("dsb ishst", "isb");
    }
}
/// A firmware framebuffer is firmware's memory, so it's mapped apart from RAM, uncached so the display sees each write.
fn start_framebuffer(framebuffer: &bootinfo::Framebuffer) {
    let mapper = map::Mapper { offset: IMAGE_OFFSET.load(Ordering::Relaxed) };
    let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
    let start = framebuffer.base & !4095;
    let length = (framebuffer.base + framebuffer.size).next_multiple_of(4096) - start;
    let mapped = unsafe { mapper.map(root, FRAMEBUFFER_VA, start, length, ACCESSED | ATTR_NONCACHED | PXN | UXN) };
    assert!(mapped, "framebuffer tables");
    unsafe {
        asm!("dsb ishst", "isb");
    }
    if let Some(console) = crate::fbcon::Console::at(framebuffer, FRAMEBUFFER_VA + (framebuffer.base - start)) {
        log::init_framebuffer(console);
    }
}
pub fn uart_put(b: u8) {
    let base = UART.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let budget = UART_WAIT_TICKS.load(Ordering::Relaxed);
    let started = cpu::rdtsc();
    if UART_GENI.load(Ordering::Relaxed) {
        return geni_put(base, b, started, budget);
    }
    loop {
        // PL011 flag register: transmit FIFO full.
        if io::read32(base + 0x18) & 0x20 == 0 {
            io::write32(base, b as u32);
            return;
        }
        if cpu::rdtsc().wrapping_sub(started) >= budget {
            return;
        }
        core::hint::spin_loop();
    }
}
/// One byte through a Qualcomm GENI serial engine, polled, as Linux's early console does: the transfer's length, the
/// command, the byte, then the command's completion.
fn geni_put(base: u64, b: u8, started: u64, budget: u64) {
    const STATUS: u64 = 0x40;
    const TX_LENGTH: u64 = 0x270;
    const COMMAND: u64 = 0x600;
    const IRQ_STATUS: u64 = 0x610;
    const IRQ_CLEAR: u64 = 0x618;
    const TX_FIFO: u64 = 0x700;
    const COMMAND_ACTIVE: u32 = 1;
    const COMMAND_DONE: u32 = 1;
    const START_TX: u32 = 1 << 27;
    let waiting = |register: u64, bits: u32, set: bool| {
        while (io::read32(base + register) & bits != 0) != set {
            if cpu::rdtsc().wrapping_sub(started) >= budget {
                return false;
            }
            core::hint::spin_loop();
        }
        true
    };
    if !waiting(STATUS, COMMAND_ACTIVE, false) {
        return;
    }
    io::write32(base + TX_LENGTH, 1);
    io::write32(base + COMMAND, START_TX);
    io::write32(base + TX_FIFO, b as u32);
    waiting(IRQ_STATUS, COMMAND_DONE, true);
    io::write32(base + IRQ_CLEAR, io::read32(base + IRQ_STATUS));
}
#[macro_export]
#[cfg(target_arch = "aarch64")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}
/// Goes to firmware if the tree says how. On a phone, `hvc` would go to Qualcomm's hypervisor instead, with unknown effect.
fn psci(function: u64, a: u64, b: u64, c: u64) -> i64 {
    const NOT_SUPPORTED: i64 = -1;
    let status: i64;
    unsafe {
        match PSCI.load(Ordering::Relaxed) {
            PSCI_SMC => asm!("smc #0", inlateout("x0") function as i64 => status, in("x1") a, in("x2") b, in("x3") c, clobber_abi("C")),
            PSCI_HVC => asm!("hvc #0", inlateout("x0") function as i64 => status, in("x1") a, in("x2") b, in("x3") c, clobber_abi("C")),
            _ => status = NOT_SUPPORTED,
        }
    }
    status
}
pub mod qemu {
    use super::*;
    const SYSTEM_OFF: u64 = 0x8400_0008;
    const SYSTEM_RESET: u64 = 0x8400_0009;
    fn say(ok: bool) {
        // Emergency output goes around a line in progress on another CPU, which a healthy system can wait for.
        if ok {
            crate::println!("aarch64: shutdown (success)");
        } else {
            crate::log::emergency(format_args!("aarch64: shutdown (failure)"));
        }
    }
    pub fn reset(_: &str, ok: bool, _: u64) -> ! {
        say(ok);
        restart()
    }
    pub fn restart() -> ! {
        psci(SYSTEM_RESET, 0, 0, 0);
        cpu::halt_forever()
    }
    /// QEMU exits zero whichever way a PSCI shutdown went, so the log says which. Off a phone would look dead, so one
    /// that ends there resets instead, once the result has been on the screen long enough to read.
    pub fn exit(ok: bool) -> ! {
        say(ok);
        if CAN_POWER_OFF.load(Ordering::Relaxed) {
            psci(SYSTEM_OFF, 0, 0, 0);
            cpu::halt_forever()
        }
        let hz: u64;
        unsafe {
            asm!("mrs {}, cntfrq_el0", out(reg) hz);
        }
        let started = cpu::rdtsc();
        while cpu::rdtsc().wrapping_sub(started) < RESULT_HOLD_S.saturating_mul(hz) {
            core::hint::spin_loop();
        }
        restart()
    }
}
#[repr(C, align(4096))]
struct InitImage<T: ?Sized>(T);
static INIT: &InitImage<[u8]> = &InitImage(*include_bytes!(env!("DROSS_A64_INIT")));
static AP_INDEX: AtomicU64 = AtomicU64::new(0);
const AP_LATE: u64 = u64::MAX;
static AP_READY: AtomicU64 = AtomicU64::new(0);
fn image_phys(va: u64) -> u64 {
    va - IMAGE_OFFSET.load(Ordering::Relaxed)
}
fn empty_root() -> u64 {
    image_phys(core::ptr::addr_of!(EMPTY_L0) as u64)
}
/// Any exception until cpu::init replaces the early vectors. Reporting one can fault too if it was the screen's memory.
#[unsafe(no_mangle)]
extern "C" fn a64_early_fault() -> ! {
    static ENTERED: AtomicBool = AtomicBool::new(false);
    if ENTERED.swap(true, Ordering::Relaxed) {
        qemu::restart()
    }
    let (syndrome, address, pc): (u64, u64, u64);
    unsafe {
        asm!("mrs {}, esr_el1", "mrs {}, far_el1", "mrs {}, elr_el1", out(reg) syndrome, out(reg) address, out(reg) pc);
    }
    panic!("fault during early boot: syndrome {syndrome:#x} address {address:#x} pc {pc:#x}")
}
#[unsafe(no_mangle)]
extern "C" fn a64_boot(dtb: u64, image: u64) -> ! {
    unsafe extern "C" {
        fn a64_early_vectors();
    }
    // Firmware's values: a fault with its vectors loops where nobody can see it, and panic reads tpidr_el1.
    unsafe {
        asm!("msr tpidr_el1, xzr", "msr vbar_el1, {}", "isb", in(reg) a64_early_vectors as *const () as u64);
    }
    IMAGE_OFFSET.store(core::ptr::addr_of!(_start_marker) as u64 - image, Ordering::Relaxed);
    unsafe {
        crate::arch::load_page_root(empty_root());
    }
    // Firmware supplied a trusted FDT in RAM, already mapped. Consume private firmware
    // entropy before creating a shared view; the range is kept from allocation below.
    let address = mem::virt(dtb) as *mut u8;
    let total = u32::from_be(unsafe { core::ptr::read_unaligned((address as usize + 4) as *const u32) }) as usize;
    assert!((40..=TREE_LIMIT as usize).contains(&total), "FDT size");
    let tree = unsafe { core::slice::from_raw_parts_mut(address, total) };
    let _ = bootinfo::fdt_nop::strip(tree);
    let seed = bootinfo::fdt_seed::take(tree).ok().flatten();
    if let Some(seed) = seed { let _ = crate::random::initialize_bytes(seed); }
    let fdt = unsafe { fdt::Fdt::from_ptr(address as *const u8) }.expect("FDT");
    let hz: u64;
    unsafe {
        asm!("mrs {}, cntfrq_el0", out(reg) hz);
    }
    assert!(hz > 0);
    UART_WAIT_TICKS.store(hz.div_ceil(10), Ordering::Relaxed);
    let board = board::Board::read(&fdt, RAM_LIMIT);
    PSCI.store(
        match board.psci {
            board::Psci::Smc => PSCI_SMC,
            board::Psci::Hvc => PSCI_HVC,
            board::Psci::None => PSCI_NONE,
        },
        Ordering::Relaxed,
    );
    CAN_POWER_OFF.store(board.can_power_off, Ordering::Relaxed);
    match board.uart {
        board::Uart::Pl011(base) => UART.store(mem::map_mmio(base, 4096), Ordering::Relaxed),
        board::Uart::Geni(base) => {
            UART_GENI.store(true, Ordering::Relaxed);
            UART.store(mem::map_mmio(base, 4096), Ordering::Relaxed);
        }
        board::Uart::None => {}
    }
    let end = image_phys(core::ptr::addr_of!(__kernel_end) as u64);
    map_direct(&board, (image, end));
    if let Some(framebuffer) = &board.framebuffer {
        start_framebuffer(framebuffer);
    }
    crate::println!("aarch64: {} boot, image at {image:#x}", fdt.root().model());
    memory::init(&fdt, dtb, (image, end), RAM_LIMIT);
    paging::init(image_phys(core::ptr::addr_of!(KERNEL_L0) as u64), empty_root());
    crate::time::init(hz);
    let mpidr: u64;
    unsafe {
        asm!("mrs {}, mpidr_el1", out(reg) mpidr);
    }
    let boot_affinity = cpu::mpidr_affinity(mpidr);
    cpu::init(0, boot_affinity);
    sched::init_cpu();
    crate::irq::init(&fdt);
    crate::irq::init_cpu();
    crate::smp::set_online(1);
    #[cfg(feature = "audit-test")]
    {
        map::audit(paging::kernel_root(), board.ram(), board.holes());
        crate::heap::audit_test();
        crate::mem::audit_test();
        crate::paging::audit_test();
        crate::account::audit_test();
        crate::process::audit_prepare();
        crate::memory::audit_test();
        crate::sched::audit_test();
        crate::park::audit_test();
        crate::object::audit_test();
        crate::physical_dma::audit_test();
    }

    let cpus = fdt.find_node("/cpus").unwrap();
    for node in cpus.children() {
        if !node.name.starts_with("cpu@")
            || node
                .property("status")
                .and_then(|p| p.as_str())
                .is_some_and(|s| s != "okay" && s != "ok")
        {
            continue;
        }
        let id = node.property("reg").unwrap().as_usize().unwrap() as u64;
        if cpu::mpidr_affinity(id) == boot_affinity {
            continue;
        }
        let index = crate::smp::online();
        if index as usize == cpu::MAX_CPUS {
            break;
        }
        let stack = mem::alloc_stack(16) + 65536;
        AP_INDEX.store(index as u64, Ordering::Release);
        AP_READY.store(0, Ordering::Release);
        let status = psci(0xc400_0003, id, image_phys(a64_secondary as *const () as u64), stack);
        // A phone with no console shouldn't die because one core refused.
        if status != 0 {
            crate::println!("aarch64: CPU {id:#x} refused to start: PSCI {status}");
            continue;
        }
        let until = cpu::rdtsc() + hz;
        while AP_READY.load(Ordering::Acquire) == 0 && cpu::rdtsc() < until {
            core::hint::spin_loop();
        }
        if AP_READY.load(Ordering::Acquire) == 0 {
            // It may still arrive, so it must not take a later CPU's place.
            AP_INDEX.store(AP_LATE, Ordering::Release);
            crate::println!("aarch64: CPU {id:#x} didn't start; going on without the rest");
            break;
        }
        crate::smp::set_online(index + 1);
    }
    crate::println!(
        "aarch64: {} CPUs, VMSAv8-64 48-bit, counter {} Hz, {} boot page tables",
        crate::smp::online(),
        hz,
        map::tables_used()
    );
    if boot::start(&fdt) { sched::idle(); }
    let init = &INIT.0;
    let image = Arc::new(Memory::module(image_phys(init.as_ptr() as u64), init.len() as u64));
    let (mine, theirs) = ChannelEnd::pair();
    // The acceptance program receives through a PL011 if there is one; base zero tells it there's none.
    let pl011 = match board.uart {
        board::Uart::Pl011(base) => board::console(&fdt).and_then(|node| devices::interrupt_of(&node)).map(|source| (base, source)),
        _ => None,
    };
    let (base, source) = pl011.unwrap_or((0, 0));
    let handles = alloc::vec![
        Entry::new(Object::Memory(image.clone())),
        Entry::new(Object::Resource(Arc::new(Resource::root(Kind::System, 1)))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base: base & !4095,
            size: if base != 0 { 4096 } else { 0 }
        }))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Irq,
            base: source as u64,
            size: if base != 0 { 1 } else { 0 }
        })))
    ];
    let mut descriptor = Vec::new();
    descriptor.extend_from_slice(&base.to_le_bytes());
    descriptor.extend_from_slice(&source.to_le_bytes());
    descriptor.extend_from_slice(&0u32.to_le_bytes());
    mine.write(Message::new(descriptor, handles))
        .unwrap_or_else(|_| panic!("bootstrap"));
    // The native execution-test message remains stable. A second, named
    // bootstrap message supplies optional board resources to platform drivers.
    mine.write(devices::bootstrap(&fdt))
        .unwrap_or_else(|_| panic!("platform bootstrap"));
    process::spawn(
        "a64-init",
        &image,
        0,
        Some(Entry::new(Object::Channel(theirs))),
    )
    .unwrap();
    core::mem::forget(mine);
    sched::idle()
}
#[unsafe(no_mangle)]
extern "C" fn a64_ap(mpidr: u64) -> ! {
    unsafe {
        crate::arch::load_page_root(empty_root());
    }
    let index = AP_INDEX.load(Ordering::Acquire);
    if index == AP_LATE {
        cpu::halt_forever();
    }
    let index = index as u32;
    cpu::init(index, cpu::mpidr_affinity(mpidr));
    sched::init_cpu();
    crate::irq::init_cpu();
    AP_READY.store(1, Ordering::Release);
    sched::idle()
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART.load(Ordering::Relaxed);
    let uart = uart.wrapping_sub(DEVICE_MAP) & !4095;
    (UART.load(Ordering::Relaxed) != 0 && pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || devices::allowed(pa, len)
}
