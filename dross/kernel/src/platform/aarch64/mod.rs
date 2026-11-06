//! QEMU virt: Linux-format Image, device tree, PSCI, GICv3, generic timer, PL011.
mod devices;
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
    paging::{self, ACCESSED, AP_READ_ONLY, ATTR_DEVICE_BLOCK, ATTR_NORMAL, NOT_GLOBAL, PXN, SHAREABLE, TABLE, UXN, VALID},
    process,
    resource::{Kind, Resource},
    sched,
};
use alloc::{sync::Arc, vec::Vec};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use dross_abi::io;
/// QEMU virt's RAM window, which nothing else in the machine overlaps, whether or not RAM fills it.
const RAM_BASE: u64 = 0x4000_0000;
const RAM_LIMIT: u64 = 0x40_0000_0000;
/// Physical to linked address of the image: 0x40200000 runs at 0xffffffff80200000.
const IMAGE_OFFSET: u64 = 0xffff_ffff_8000_0000 - RAM_BASE;
const IMAGE_L3_TABLES: usize = 32;
#[repr(C, align(4096))]
struct Table([u64; 512]);
#[repr(C, align(4096))]
struct Tables([[u64; 512]; IMAGE_L3_TABLES]);
#[unsafe(no_mangle)]
static mut IDENTITY_L0: Table = Table([0; 512]);
static mut IDENTITY_L1: Table = Table([0; 512]);
#[unsafe(no_mangle)]
static mut KERNEL_L0: Table = Table([0; 512]);
static mut DIRECT_L1: Table = Table([0; 512]);
static mut DEVICE_L1: Table = Table([0; 512]);
static mut IMAGE_L1: Table = Table([0; 512]);
static mut IMAGE_L2: Table = Table([0; 512]);
static mut IMAGE_L3: Tables = Tables([[0; 512]; IMAGE_L3_TABLES]);
static mut EMPTY_L0: Table = Table([0; 512]);
static UART: AtomicU64 = AtomicU64::new(0);
// Set before the first UART write, independently of time/per-CPU init.
static UART_WAIT_TICKS: AtomicU64 = AtomicU64::new(1);
static PSCI_SMC: AtomicBool = AtomicBool::new(false);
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
    // The Linux arm64 Image header: 4 KiB pages, placed at RAM + 2 MiB.
    b a64_start
    .word 0
    .quad 0x200000
    .quad __image_size
    .quad 2
    .quad 0
    .quad 0
    .quad 0
    .ascii "ARM\x64"
    .word 0
a64_start:
    msr daifset, #15
    msr tpidr_el1, xzr
    mov x19, x0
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
    bl a64_build_tables
    bl a64_mmu_on
    ldr x0, =a64_high
    br x0
a64_high:
    adrp x0, A64_BOOT_STACK
    add x0, x0, :lo12:A64_BOOT_STACK
    add sp, x0, #65536
    mov x0, x19
    bl a64_boot
a64_hang:
    wfe
    b a64_hang
.global a64_secondary
a64_secondary:
    msr daifset, #15
    msr tpidr_el1, xzr
    mov x19, x0
    bl a64_mmu_on
    ldr x0, =a64_secondary_high
    br x0
a64_secondary_high:
    mov sp, x19
    mrs x0, mpidr_el1
    bl a64_ap
    b a64_hang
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
    // Attribute 0: normal write-back. 1: device nGnRE.
    mov x0, #0x04ff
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
/// writes is in the zeroed BSS. Maps the identity GiB for turning the MMU on, then RAM, device registers and the image.
#[unsafe(no_mangle)]
extern "C" fn a64_build_tables() {
    const BLOCK: u64 = VALID | ACCESSED | PXN | UXN;
    fn link(entry: *mut u64, table: u64) {
        unsafe { entry.write(table | VALID | TABLE) };
    }
    unsafe {
        let identity_l0 = core::ptr::addr_of_mut!(IDENTITY_L0) as *mut u64;
        let identity_l1 = core::ptr::addr_of_mut!(IDENTITY_L1) as *mut u64;
        link(identity_l0, identity_l1 as u64);
        identity_l1
            .add((RAM_BASE >> 30) as usize)
            .write(RAM_BASE | VALID | ACCESSED | SHAREABLE | ATTR_NORMAL | NOT_GLOBAL);

        let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
        let direct = core::ptr::addr_of_mut!(DIRECT_L1) as *mut u64;
        link(root.add(256), direct as u64);
        let mut gib = RAM_BASE >> 30;
        while gib < RAM_LIMIT >> 30 {
            direct.add(gib as usize).write(gib << 30 | BLOCK | SHAREABLE | ATTR_NORMAL);
            gib += 1;
        }
        let device = core::ptr::addr_of_mut!(DEVICE_L1) as *mut u64;
        link(root.add(257), device as u64);
        device.write(BLOCK | ATTR_DEVICE_BLOCK);

        let image_l1 = core::ptr::addr_of_mut!(IMAGE_L1) as *mut u64;
        let image_l2 = core::ptr::addr_of_mut!(IMAGE_L2) as *mut u64;
        let image_l3 = core::ptr::addr_of_mut!(IMAGE_L3) as *mut u64;
        link(root.add(511), image_l1 as u64);
        link(image_l1.add(510), image_l2 as u64);
        let text_end = core::ptr::addr_of!(__text_end) as u64;
        let rodata_end = core::ptr::addr_of!(__rodata_end) as u64;
        let end = core::ptr::addr_of!(__kernel_end) as u64;
        let first = core::ptr::addr_of!(_start_marker) as u64;
        let mut pa = first;
        let mut page = 0;
        while pa < end {
            if page % 512 == 0 {
                let block = page / 512;
                if block == IMAGE_L3_TABLES {
                    a64_image_too_large();
                }
                link(image_l2.add(1 + block), image_l3.add(block * 512) as u64);
            }
            let permissions = if pa < text_end {
                AP_READ_ONLY | UXN
            } else if pa < rodata_end {
                AP_READ_ONLY | PXN | UXN
            } else {
                PXN | UXN
            };
            image_l3.add(page).write(pa | VALID | TABLE | ACCESSED | SHAREABLE | ATTR_NORMAL | permissions);
            pa += 4096;
            page += 1;
        }
        // Nothing here is seen through the caches until the MMU comes on.
        let start = core::ptr::addr_of!(__bss_start) as u64;
        let stop = core::ptr::addr_of!(__bss_end) as u64;
        a64_invalidate(start, stop);
    }
}
unsafe extern "C" {
    #[link_name = "_start"]
    static _start_marker: u8;
    static __bss_start: u8;
    static __bss_end: u8;
    fn a64_invalidate(start: u64, end: u64);
}
fn a64_image_too_large() -> ! {
    loop {
        unsafe { asm!("wfe") };
    }
}
pub fn uart_put(b: u8) {
    let base = UART.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let budget = UART_WAIT_TICKS.load(Ordering::Relaxed);
    let started = cpu::rdtsc();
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
#[macro_export]
#[cfg(target_arch = "aarch64")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}
fn psci(function: u64, a: u64, b: u64, c: u64) -> i64 {
    let status: i64;
    unsafe {
        if PSCI_SMC.load(Ordering::Relaxed) {
            asm!("smc #0", inlateout("x0") function as i64 => status, in("x1") a, in("x2") b, in("x3") c, clobber_abi("C"));
        } else {
            asm!("hvc #0", inlateout("x0") function as i64 => status, in("x1") a, in("x2") b, in("x3") c, clobber_abi("C"));
        }
    }
    status
}
pub mod qemu {
    pub fn reset(_: &str, ok: bool, _: u64) -> ! { exit(ok) }
    /// QEMU exits zero whichever way a PSCI shutdown went, so the log says which.
    pub fn exit(ok: bool) -> ! {
        // A failure may have left the console's lock held for good. Otherwise take it: without it, another CPU's
        // output can land inside this line, which runners look for.
        if ok {
            crate::println!("aarch64: shutdown (success)");
        } else {
            crate::log::emergency(format_args!("aarch64: shutdown (failure)"));
        }
        super::psci(0x8400_0008, 0, 0, 0);
        crate::cpu::halt_forever()
    }
}
#[repr(C, align(4096))]
struct InitImage<T: ?Sized>(T);
static INIT: &InitImage<[u8]> = &InitImage(*include_bytes!(env!("DROSS_A64_INIT")));
static AP_INDEX: AtomicU64 = AtomicU64::new(0);
static AP_READY: AtomicU64 = AtomicU64::new(0);
fn image_phys(va: u64) -> u64 {
    va - IMAGE_OFFSET
}
fn empty_root() -> u64 {
    image_phys(core::ptr::addr_of!(EMPTY_L0) as u64)
}
#[unsafe(no_mangle)]
extern "C" fn a64_boot(dtb: u64) -> ! {
    unsafe {
        crate::arch::load_page_root(empty_root());
    }
    // QEMU supplied a trusted FDT in RAM, in the direct map from here on. Consume private
    // firmware entropy before creating a shared view; the range is kept from allocation below.
    let address = mem::virt(dtb) as *mut u8;
    let total = u32::from_be(unsafe { core::ptr::read_unaligned((address as usize + 4) as *const u32) }) as usize;
    assert!((40..=2 * 1024 * 1024).contains(&total), "FDT size");
    let seed = bootinfo::fdt_seed::take(unsafe { core::slice::from_raw_parts_mut(address, total) }).ok().flatten();
    if let Some(seed) = seed { let _ = crate::random::initialize_bytes(seed); }
    let fdt = unsafe { fdt::Fdt::from_ptr(address as *const u8) }.expect("FDT");
    let hz: u64;
    unsafe {
        asm!("mrs {}, cntfrq_el0", out(reg) hz);
    }
    assert!(hz > 0);
    UART_WAIT_TICKS.store(hz.div_ceil(10), Ordering::Relaxed);
    let uart = fdt
        .chosen()
        .stdout()
        .or_else(|| fdt.find_compatible(&["arm,pl011"]))
        .expect("console UART");
    let base = uart.reg().unwrap().next().unwrap().starting_address as u64;
    UART.store(mem::map_mmio(base, 4096), Ordering::Relaxed);
    PSCI_SMC.store(
        fdt.find_compatible(&["arm,psci-1.0", "arm,psci-0.2", "arm,psci"])
            .and_then(|n| n.property("method"))
            .and_then(|p| p.as_str())
            == Some("smc"),
        Ordering::Relaxed,
    );
    crate::println!("aarch64: {} boot", fdt.root().model());
    let end = image_phys(core::ptr::addr_of!(__kernel_end) as u64);
    memory::init(&fdt, dtb, (RAM_BASE, end), RAM_LIMIT);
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
        crate::heap::audit_test();
        crate::paging::audit_test();
        crate::account::audit_test();
        crate::process::audit_prepare();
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
        assert_eq!(status, 0, "PSCI CPU_ON");
        let until = cpu::rdtsc() + hz;
        while AP_READY.load(Ordering::Acquire) == 0 {
            assert!(cpu::rdtsc() < until, "AP startup timeout");
            core::hint::spin_loop();
        }
        crate::smp::set_online(index + 1);
    }
    crate::println!(
        "aarch64: {} CPUs, VMSAv8-64 48-bit, counter {} Hz",
        crate::smp::online(),
        hz
    );
    if boot::start(&fdt) { sched::idle(); }
    let init = &INIT.0;
    let image = Arc::new(Memory::module(image_phys(init.as_ptr() as u64), init.len() as u64));
    let (mine, theirs) = ChannelEnd::pair();
    let source = devices::interrupt_of(&uart).expect("UART interrupt");
    let handles = alloc::vec![
        Entry::new(Object::Memory(image.clone())),
        Entry::new(Object::Resource(Arc::new(Resource::root(Kind::System, 1)))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base: base & !4095,
            size: 4096
        }))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Irq,
            base: source as u64,
            size: 1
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
    let index = AP_INDEX.load(Ordering::Acquire) as u32;
    cpu::init(index, cpu::mpidr_affinity(mpidr));
    sched::init_cpu();
    crate::irq::init_cpu();
    AP_READY.store(1, Ordering::Release);
    sched::idle()
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART.load(Ordering::Relaxed);
    let uart = (uart - paging::DEVICE_MAP) & !4095;
    (pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || devices::allowed(pa, len)
}
