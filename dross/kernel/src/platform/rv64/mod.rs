//! Device-tree/SBI platform entry, shared by QEMU and FU740 boards.
mod devices;
mod boot;
pub use devices::physical_dma_supported;
use crate::{
    cpu,
    ipc::{ChannelEnd, Message},
    mem,
    memory::Memory,
    object::{Entry, Object},
    paging, process,
    resource::{Kind, Resource},
    sched,
};
use alloc::{sync::Arc, vec::Vec};
use bootinfo::{MemoryMap, Region, RegionKind};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU64, Ordering};
pub fn sbi(ext: u64, fid: u64, a: [u64; 6]) -> (i64, u64) {
    let status: i64;
    let value: u64;
    unsafe {
        asm!("ecall",in("a7") ext,in("a6") fid,inlateout("a0") a[0]=>status,inlateout("a1") a[1]=>value,in("a2") a[2],in("a3") a[3],in("a4") a[4],in("a5") a[5],options(nostack));
    }
    (status, value)
}
#[repr(C, align(4096))]
struct Root([u64; 512]);
#[unsafe(no_mangle)]
static mut BOOT_ROOT: Root = Root([0; 512]);
static mut BOOT_MIDDLE: Root = Root([0; 512]);
#[repr(C, align(4096))]
struct LowTables([[u64; 512]; 8]);
static mut BOOT_LOW: LowTables = LowTables([[0; 512]; 8]);
static UART: AtomicU64 = AtomicU64::new(0);
static UART_KIND: AtomicU64 = AtomicU64::new(0);
// Set from firmware before the first UART write, independently of time/per-CPU init.
static UART_WAIT_TICKS: AtomicU64 = AtomicU64::new(1);
unsafe extern "C" {
    static __kernel_end: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    fn rv_secondary();
}
global_asm!(
    r#"
.section .text.entry
.global _start
_start:
    .option push
    .option norvc
    j rv_start
    .word 0
    .quad 0x200000
    .quad __kernel_end - _start
    .quad 0
    .word 2
    .word 0
    .quad 0
    .ascii "RISCV\0\0\0"
    .word 0x05435352
    .word 0
    .option pop
rv_start:
    mv tp, zero
    csrci sstatus, 2
    li t0, 0x6000
    csrs sstatus, t0
    mv s0, a0
    mv s1, a1
    la t0, __bss_start
    la t1, __bss_end
1:  bgeu t0, t1, 2f
    sd zero, 0(t0)
    addi t0, t0, 8
    j 1b
2:  la sp, BOOT_STACK
    li t0, 65536
    add sp, sp, t0
    mv a0, s0
    mv a1, s1
    la t0, rv_early_fault
    csrw stvec, t0
    call rv_boot
3:  wfi
    j 3b
.global rv_secondary
rv_secondary:
    mv tp, zero
    csrci sstatus, 2
    la t0, BOOT_ROOT
    srli t0, t0, 12
    li t1, 0x8000000000000000
    or t0, t0, t1
    csrw satp, t0
    sfence.vma
    mv sp, a1
    li t0, 0x6000
    csrs sstatus, t0
    call rv_ap
    j 3b
.balign 4
rv_early_fault:
    wfi
    j rv_early_fault
.section .bss
.balign 16
BOOT_STACK:
    .space 65536
"#
);
fn uart_put(b: u8) {
    let base = UART.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let base = mem::virt(base);
    let sifive = UART_KIND.load(Ordering::Relaxed) == 1;
    let budget = UART_WAIT_TICKS.load(Ordering::Relaxed);
    let started = cpu::rdtsc();
    loop {
        unsafe {
            if sifive {
                if (base as *const u32).read_volatile() & 0x8000_0000 == 0 {
                    (base as *mut u32).write_volatile(b as u32);
                    return;
                }
            } else if ((base + 5) as *const u8).read_volatile() & 0x20 != 0 {
                (base as *mut u8).write_volatile(b);
                return;
            }
        }
        // An emulated FIFO drain took 43.541 ms; iteration bounds dropped bytes.
        // Keep a finite 100 ms bound: results/merged-gpu-20261106/UART.md.
        if cpu::rdtsc().wrapping_sub(started) >= budget {
            return;
        }
        core::hint::spin_loop();
    }
}

pub mod log {
    pub use crate::log_ring::read_record;
    use core::fmt::{self, Write};
    static LOCK: spin::Mutex<()> = spin::Mutex::new(());
    struct Serial;
    impl Write for Serial {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            for b in s.bytes() {
                if b == b'\n' {
                    super::uart_put(b'\r');
                }
                super::uart_put(b);
            }
            Ok(())
        }
    }
    pub fn print(a: fmt::Arguments) {
        let _lock = LOCK.lock();
        let _ = writeln!(Serial, "{}", a);
        if let Some(mut ring) = crate::log_ring::RING.try_lock() { ring.record(crate::time::now_ns()/1000,a); }
    }
    pub fn emergency(a: fmt::Arguments) {
        let _ = writeln!(Serial, "{}", a);
    }
    pub fn resume_framebuffer() {}
}
#[macro_export]
#[cfg(target_arch = "riscv64")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}
pub mod pm {
    pub fn idle_safe_point() {}
    pub fn configuration_mmio_owned(_: u64, _: u64) -> bool {
        false
    }
    pub fn system_suspend(_: dross_abi::pm::Request) -> Result<u64, dross_abi::Error> {
        Err(dross_abi::Error::NotFound)
    }
}
pub mod qemu {
    pub fn reset(_: &str, ok: bool, _: u64) -> ! { exit(ok) }
    pub fn exit(ok: bool) -> ! {
        let _ = super::sbi(0x53525354, 0, [0, if ok { 0 } else { 1 }, 0, 0, 0, 0]);
        crate::println!(
            "rv64: shutdown unavailable; halted ({})",
            if ok { "success" } else { "failure" }
        );
        crate::cpu::halt_forever()
    }
}
static INIT: &[u8] = include_bytes!(env!("DROSS_RV_INIT"));
static ROOT_PA: AtomicU64 = AtomicU64::new(0);
static AP_INDEX: AtomicU64 = AtomicU64::new(0);
static AP_READY: AtomicU64 = AtomicU64::new(0);
#[unsafe(no_mangle)]
extern "C" fn rv_boot(hart: u64, dtb: usize) -> ! {
    // OpenSBI supplied a mapped, trusted FDT in physical RAM. Parse before
    // installing paging; preserve it and all firmware reservations below.
    // Consume private firmware entropy before creating a shared FDT view.
    // This trusted RAM range is reserved before any user process starts.
    let total = u32::from_be(unsafe { core::ptr::read_unaligned((dtb + 4) as *const u32) }) as usize;
    assert!((40..=2 * 1024 * 1024).contains(&total), "FDT size");
    let seed = bootinfo::fdt_seed::take(unsafe {
        core::slice::from_raw_parts_mut(dtb as *mut u8, total)
    }).ok().flatten();
    if let Some(seed) = seed { let _ = crate::random::initialize_bytes(seed); }
    let fdt = unsafe { fdt::Fdt::from_ptr(dtb as *const u8) }.expect("FDT");
    let hz = fdt
        .find_node("/cpus")
        .unwrap()
        .property("timebase-frequency")
        .unwrap()
        .as_usize()
        .unwrap() as u64;
    assert!(hz > 0);
    UART_WAIT_TICKS.store(hz.div_ceil(10), Ordering::Relaxed);
    let uart = fdt
        .chosen()
        .stdout()
        .or_else(|| fdt.find_compatible(&["sifive,uart0", "ns16550a"]))
        .expect("console UART");
    let base = uart.reg().unwrap().next().unwrap().starting_address as u64;
    let sifive = uart
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "sifive,uart0"));
    UART.store(base, Ordering::Relaxed);
    UART_KIND.store(u64::from(sifive), Ordering::Relaxed);
    let root = core::ptr::addr_of_mut!(BOOT_ROOT) as u64;
    unsafe {
        let t = &mut *core::ptr::addr_of_mut!(BOOT_ROOT);
        // Identity RAM for the linked supervisor image; high aliases for RAM
        // and PMA-defined MMIO. U is never set in either kernel mapping.
        for i in 0..128 {
            // Direct-map aliases never grant execution.
            t.0[256 + i] = ((i as u64) << 28) | 0xc7;
            if i >= 2 {
                t.0[i] = ((i as u64) << 28) | 0xc7;
            }
        }
        let middle = &mut *core::ptr::addr_of_mut!(BOOT_MIDDLE);
        for i in 0..512 {
            middle.0[i] = ((0x8000_0000 + (i as u64) * 0x20_0000) >> 12) << 10 | 0xc7;
        }
        let low = &mut *core::ptr::addr_of_mut!(BOOT_LOW);
        let end = core::ptr::addr_of!(__kernel_end) as u64;
        assert!(
            end <= 0x8120_0000,
            "kernel exceeds bootstrap page-table capacity"
        );
        for (block, pt) in low.0.iter_mut().enumerate() {
            let base = 0x8020_0000 + block as u64 * 0x20_0000;
            if base >= end {
                break;
            }
            for (page, e) in pt.iter_mut().enumerate() {
                let pa = base + page as u64 * 4096;
                let permissions = if pa < (core::ptr::addr_of!(__text_end) as u64) {
                    0xcb
                } else if pa < (core::ptr::addr_of!(__rodata_end) as u64) {
                    0xc3
                } else {
                    0xc7
                };
                *e = (pa >> 12) << 10 | permissions;
            }
            middle.0[block + 1] = ((pt.as_ptr() as u64) >> 12) << 10 | 1;
        }
        t.0[2] = ((core::ptr::addr_of!(BOOT_MIDDLE) as u64) >> 12) << 10 | 1;
        crate::arch::load_page_root(root);
    }
    ROOT_PA.store(root, Ordering::Release);
    crate::println!("rv64: {} boot hart {}", fdt.root().model(), hart);
    let empty = Region {
        start: 0,
        pages: 0,
        kind: RegionKind::Reserved,
        efi_type: 0,
    };
    let mut regions = [empty; 512];
    let mut region_count = 0;
    let mut phys_limit = 0;
    // Exclude all reserved ranges from the allocator, including overlaps.
    let mut kept = [(0u64, 0u64); 128];
    let mut nk = 0;
    let mut reserve = |start: u64, size: u64| {
        assert!(nk < kept.len());
        kept[nk] = (
            start & !4095,
            start.checked_add(size).unwrap().next_multiple_of(4096),
        );
        nk += 1;
    };
    reserve(
        0x8000_0000,
        core::ptr::addr_of!(__kernel_end) as u64 - 0x8000_0000,
    );
    reserve(dtb as u64, fdt.total_size() as u64);
    for r in fdt.memory_reservations() {
        reserve(r.address() as u64, r.size() as u64);
    }
    if let Some(r) = fdt.find_node("/reserved-memory") {
        for n in r.children() {
            if let Some(reg) = n.reg() {
                for r in reg {
                    reserve(r.starting_address as u64, r.size.unwrap_or(0) as u64);
                }
            }
        }
    }
    if let (Some(s), Some(e)) = (
        fdt.find_node("/chosen")
            .unwrap()
            .property("linux,initrd-start")
            .and_then(|p| p.as_usize()),
        fdt.find_node("/chosen")
            .unwrap()
            .property("linux,initrd-end")
            .and_then(|p| p.as_usize()),
    ) {
        reserve(s as u64, (e - s) as u64);
    }
    kept[..nk].sort_unstable();
    for r in fdt.memory().regions() {
        let start = r.starting_address as u64;
        let end = start + r.size.unwrap() as u64;
        assert!(end <= 128 << 30, "RAM exceeds bootstrap direct map");
        phys_limit = phys_limit.max(end);
        let mut cursor = start;
        for &(lo, hi) in &kept[..nk] {
            if hi <= cursor || lo >= end {
                continue;
            }
            if lo > cursor {
                add_region(
                    &mut regions,
                    &mut region_count,
                    cursor,
                    lo.min(end),
                    RegionKind::Usable,
                );
            }
            let reserved_end = hi.min(end);
            add_region(
                &mut regions,
                &mut region_count,
                cursor.max(lo),
                reserved_end,
                RegionKind::Kernel,
            );
            cursor = cursor.max(hi).min(end);
        }
        if cursor < end {
            add_region(
                &mut regions,
                &mut region_count,
                cursor,
                end,
                RegionKind::Usable,
            );
        }
    }
    let info = MemoryMap {
        entries: &regions[..region_count],
        phys_limit,
    };
    mem::init(&info);
    crate::heap::init();
    mem::record_ram(&info);
    paging::init(root);
    crate::time::init(hz);
    cpu::init(0, hart as u32);
    sched::init_cpu();
    crate::irq::init(&fdt);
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
            || node.property("mmu-type").and_then(|p| p.as_str()) != Some("riscv,sv39")
        {
            continue;
        }
        let id = node.property("reg").unwrap().as_usize().unwrap() as u64;
        if id == hart {
            continue;
        }
        let index = crate::smp::online();
        if index == 4 {
            break;
        }
        let stack = mem::alloc_stack(16) + 65536;
        AP_INDEX.store(index as u64, Ordering::Release);
        AP_READY.store(0, Ordering::Release);
        let r = sbi(
            0x48534d,
            0,
            [id, rv_secondary as *const () as u64, stack, 0, 0, 0],
        );
        assert_eq!(r.0, 0, "SBI hart_start");
        let until = cpu::rdtsc() + hz;
        while AP_READY.load(Ordering::Acquire) == 0 {
            assert!(cpu::rdtsc() < until, "AP startup timeout");
            core::hint::spin_loop();
        }
        crate::smp::set_online(index + 1);
    }
    crate::println!(
        "rv64: {} application harts, Sv39, timebase {} Hz",
        crate::smp::online(),
        hz
    );
    if boot::start(&fdt) { sched::idle(); }
    let image = Arc::new(Memory::module(INIT.as_ptr() as u64, INIT.len() as u64));
    let (mine, theirs) = ChannelEnd::pair();
    let source = uart.interrupts().unwrap().next().unwrap() as u32;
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
    descriptor.extend_from_slice(&(u32::from(sifive)).to_le_bytes());
    mine.write(Message::new(descriptor, handles))
        .unwrap_or_else(|_| panic!("bootstrap"));
    // The native execution-test message remains stable. A second, named
    // bootstrap message supplies optional board resources to platform drivers.
    mine.write(devices::bootstrap(&fdt))
        .unwrap_or_else(|_| panic!("platform bootstrap"));
    process::spawn(
        "rv-init",
        &image,
        0,
        Some(Entry::new(Object::Channel(theirs))),
    )
    .unwrap();
    core::mem::forget(mine);
    sched::idle()
}
fn add_region(regions: &mut [Region], count: &mut usize, start: u64, end: u64, kind: RegionKind) {
    if start == end {
        return;
    }
    assert!(*count < regions.len());
    regions[*count] = Region {
        start,
        pages: (end - start) / 4096,
        kind,
        efi_type: if kind == RegionKind::Usable { 7 } else { 0 },
    };
    *count += 1;
}
#[unsafe(no_mangle)]
extern "C" fn rv_ap(hart: u64, _: u64) -> ! {
    unsafe {
        crate::arch::load_page_root(ROOT_PA.load(Ordering::Acquire));
    }
    let index = AP_INDEX.load(Ordering::Acquire) as u32;
    cpu::init(index, hart as u32);
    sched::init_cpu();
    AP_READY.store(1, Ordering::Release);
    sched::idle()
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART.load(Ordering::Relaxed) & !4095;
    (pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || devices::allowed(pa, len)
}
