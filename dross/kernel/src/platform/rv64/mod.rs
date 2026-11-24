//! Device-tree/SBI platform entry, shared by QEMU and FU740 boards.
mod devices;
#[path = "../fdt/boot.rs"]
mod boot;
#[path = "../fdt/memory.rs"]
mod memory;
#[path = "../fdt/log.rs"]
pub mod log;
#[path = "../fdt/pm.rs"]
pub mod pm;
pub use devices::{physical_dma_below_4g, physical_dma_supported};
/// Module-bundle boots run without board resources here; the embedded programs get them in a message of their own.
/// What a bundle's init gets beyond its modules: the console UART, as `uart-*`, and the board's devices.
pub fn boot_resources(fdt: &fdt::Fdt<'_>, _profiles: Option<&[u8]>, _rotation: Option<bootinfo::splash::Rotation>, text: &mut alloc::string::String, handles: &mut Vec<Entry>) {
    let uart = fdt.chosen().stdout().or_else(|| fdt.find_compatible(&["sifive,uart0", "ns16550a"])).expect("console UART");
    let base = uart.reg().unwrap().next().unwrap().starting_address as u64;
    let source = uart.interrupts().unwrap().next().unwrap() as u64;
    let sifive = uart.compatible().is_some_and(|c| c.all().any(|s| s == "sifive,uart0"));
    text.push_str(&alloc::format!("uart-base {base}\nuart-source {source}\nuart-sifive {}\n@resource/uart\n@resource/uart-irq\n", u32::from(sifive)));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Physical, base: base & !4095, size: 4096 }))));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource { kind: Kind::Irq, base: source, size: 1 }))));
    let mut devices = devices::bootstrap(fdt);
    text.push_str(core::str::from_utf8(&devices.bytes).expect("device bootstrap"));
    handles.append(&mut devices.handles);
}
use crate::{
    mem,
    object::{Entry, Object},
    paging,
    resource::{Kind, Resource},
};
use alloc::{sync::Arc, vec::Vec};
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
// Only the text/rodata and rodata/data boundaries need 4 KiB permissions.
// Uniform 2 MiB chunks use middle-level leaves, including a large embedded init.
struct LowTables([[u64; 512]; 2]);
static mut BOOT_LOW: LowTables = LowTables([[0; 512]; 2]);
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
static ROOT_PA: AtomicU64 = AtomicU64::new(0);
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
    // As at rv_secondary: the boot hart ran firmware from these addresses too.
    fence.i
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
    // This hart's instruction cache can still hold code that firmware had here
    // before the boot hart copied the kernel over it. results/rv64-netboot-20261106/.
    fence.i
    mv tp, zero
    csrci sstatus, 2
    la t0, BOOT_ROOT
    srli t0, t0, 12
    li t1, 0x8000000000000000
    or t0, t0, t1
    csrw satp, t0
    sfence.vma
    // a1: what the boot hart left at the top of this hart's stack.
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
pub fn uart_put(b: u8) {
    let base = UART.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let base = mem::virt(base);
    let sifive = UART_KIND.load(Ordering::Relaxed) == 1;
    let budget = UART_WAIT_TICKS.load(Ordering::Relaxed);
    let started = crate::platform::ticks();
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
        if crate::platform::ticks().wrapping_sub(started) >= budget {
            return;
        }
        core::hint::spin_loop();
    }
}

#[macro_export]
#[cfg(target_arch = "riscv64")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}
pub mod power {
    /// The reason the firmware gets with the next `reset` (`dross_abi::restart`): SBI's cold reboot carries none.
    pub fn set_restart_reason(reason: u64) -> Result<(), dross_abi::Error> {
        if reason == dross_abi::restart::NORMAL { Ok(()) } else { Err(dross_abi::Error::NotSupported) }
    }
    /// SBI's System Reset extension (`SRST`) and its reset types.
    const SRST: u64 = 0x53525354;
    const COLD_REBOOT: u64 = 1;
    const WARM_REBOOT: u64 = 2;
    /// Restarts the machine (a shell's reboot, the launcher's Restart): SBI's cold reboot, else its warm reboot. On the
    /// Unmatched OpenSBI resets the board through the PMIC; its firmware has no shutdown, so a shutdown request (`off`)
    /// halts instead.
    pub fn reset() -> ! {
        crate::log_ring::finish();
        for kind in [COLD_REBOOT, WARM_REBOOT] {
            let _ = super::sbi(SRST, 0, [kind, 0, 0, 0, 0, 0]);
        }
        crate::println!("rv64: restart unavailable: the firmware refused SBI cold and warm reboot; halted");
        crate::cpu::halt_forever()
    }
    /// A power-off request: SBI system reset (shutdown), as for a passed run.
    pub fn soft_off() -> ! { off(true) }
    /// Ends the run, which passed if `ok`.
    pub fn off(ok: bool) -> ! {
        crate::log_ring::finish();
        let _ = super::sbi(SRST, 0, [0, if ok { 0 } else { 1 }, 0, 0, 0, 0]);
        crate::println!(
            "rv64: shutdown unavailable; halted ({})",
            if ok { "success" } else { "failure" }
        );
        crate::cpu::halt_forever()
    }
}
static INIT: &[u8] = include_bytes!(env!("DROSS_RV_INIT"));
#[unsafe(no_mangle)]
extern "C" fn rv_boot(hart: u64, dtb: usize) -> ! {
    // OpenSBI supplied a trusted FDT in physical RAM, which this reaches before paging. It's kept from
    // allocation along with all firmware reservations.
    let fdt = unsafe { boot::tree(dtb as *mut u8, 2 * 1024 * 1024) };
    crate::random::set_seed_csr(fdt.cpus().all(|cpu| {
        let isa = |name| cpu.properties().find(|p| p.name == name).map(|p| p.value).unwrap_or(&[]);
        isa("riscv,isa-extensions").split(|&b| b == 0).any(|e| e == b"zkr" || e == b"zk")
            || isa("riscv,isa").split(|&b| b == b'_' || b == 0).any(|e| e == b"zkr" || e == b"zk")
    }));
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
        let text_end = core::ptr::addr_of!(__text_end) as u64;
        let rodata_end = core::ptr::addr_of!(__rodata_end) as u64;
        assert!(
            end <= 0xc000_0000,
            "kernel exceeds bootstrap page-table capacity"
        );
        let mut boundaries = low.0.iter_mut();
        for block in 1..512 {
            let base = 0x8000_0000 + block as u64 * 0x20_0000;
            if base >= end {
                break;
            }
            let chunk_end = base + 0x20_0000;
            let uniform = if chunk_end <= text_end {
                Some(0xcb)
            } else if base >= text_end && chunk_end <= rodata_end {
                Some(0xc3)
            } else if base >= rodata_end {
                Some(0xc7)
            } else {
                None
            };
            if let Some(permissions) = uniform {
                middle.0[block] = (base >> 12) << 10 | permissions;
                continue;
            }
            let pt = boundaries.next().expect("two kernel permission boundaries");
            for (page, e) in pt.iter_mut().enumerate() {
                let pa = base + page as u64 * 4096;
                let permissions = if pa < text_end {
                    0xcb
                } else if pa < rodata_end {
                    0xc3
                } else {
                    0xc7
                };
                *e = (pa >> 12) << 10 | permissions;
            }
            middle.0[block] = ((pt.as_ptr() as u64) >> 12) << 10 | 1;
        }
        t.0[2] = ((core::ptr::addr_of!(BOOT_MIDDLE) as u64) >> 12) << 10 | 1;
        crate::arch::load_page_root(root);
    }
    ROOT_PA.store(root, Ordering::Release);
    crate::println!("rv64: {} boot hart {}", fdt.root().model(), hart);
    let source = uart.interrupts().unwrap().next().unwrap() as u32;
    let hooks = Hooks { console: (base, source, sifive) };
    boot::run(
        boot::Boot {
            fdt: &fdt,
            tree: dtb as u64,
            image: (0x8000_0000, core::ptr::addr_of!(__kernel_end) as u64),
            ram_limit: 128 << 30,
            hz,
            cpu: hart as u32,
        },
        &hooks,
    )
}
struct Hooks {
    console: (u64, u32, bool),
}
impl boot::Hooks for Hooks {
    const NAME: &'static str = "rv64";
    const FIRMWARE: &'static str = "SBI";
    const INIT: &'static str = "rv-init";
    fn paging(&self) {
        paging::init(ROOT_PA.load(Ordering::Relaxed));
    }
    /// The kernel needs Sv39, which every hart with paging has; FU740's S7 monitor hart has none.
    fn usable(&self, cpu: &fdt::node::FdtNode<'_, '_>) -> bool {
        matches!(cpu.property("mmu-type").and_then(|p| p.as_str()), Some("riscv,sv39" | "riscv,sv48" | "riscv,sv57"))
    }
    fn id(&self, reg: u64) -> u32 {
        reg as u32
    }
    fn start(&self, reg: u64, start: u64) -> Result<(), i64> {
        let (status, _) = sbi(0x48534d, 0, [reg, rv_secondary as *const () as u64, start, 0, 0, 0]);
        if status == 0 { Ok(()) } else { Err(status) }
    }
    fn summary(&self, cpus: u32, hz: u64) {
        crate::println!("rv64: {cpus} application harts, Sv39, timebase {hz} Hz");
    }
    fn init_image(&self) -> (u64, u64) {
        (INIT.as_ptr() as u64, INIT.len() as u64)
    }
    fn console(&self, _: &fdt::Fdt<'_>) -> Option<(u64, u32, bool)> {
        Some(self.console)
    }
}
/// A started hart, on the stack `rv_secondary` set from `start`.
#[unsafe(no_mangle)]
extern "C" fn rv_ap(hart: u64, start: u64) -> ! {
    unsafe {
        crate::arch::load_page_root(ROOT_PA.load(Ordering::Acquire));
    }
    boot::ap(hart as u32, start)
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART.load(Ordering::Relaxed) & !4095;
    (pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || devices::allowed(pa, len)
}
