//! Device-tree/SBI platform entry for RV32GC + Sv32 (QEMU `virt` and future RV32 boards).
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

use crate::{
    mem,
    object::{Entry, Object},
    paging,
    resource::{Kind, Resource},
};
use alloc::{sync::Arc, vec::Vec};
use core::arch::{asm, global_asm};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use dross_abi::layout::DIRECT_MAP;

/// What a bundle's init gets beyond its modules: the console UART (`uart-*`) and board devices.
pub fn boot_resources(
    fdt: &fdt::Fdt<'_>,
    _profiles: Option<&[u8]>,
    _rotation: Option<bootinfo::splash::Rotation>,
    text: &mut alloc::string::String,
    handles: &mut Vec<Entry>,
) {
    let uart = fdt
        .chosen()
        .stdout()
        .or_else(|| fdt.find_compatible(&["ns16550a", "sifive,uart0"]))
        .expect("console UART");
    let base = uart.reg().unwrap().next().unwrap().starting_address as usize as u64;
    let source = uart.interrupts().unwrap().next().unwrap() as u64;
    let sifive = uart
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "sifive,uart0"));
    let hypervisor = fdt.root().model().contains("qemu");
    text.push_str(&alloc::format!(
        "hypervisor {}\nuart-base {base}\nuart-source {source}\nuart-sifive {}\n@resource/uart\n@resource/uart-irq\n",
        u32::from(hypervisor),
        u32::from(sifive)
    ));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Physical,
        base: base & !4095,
        size: 4096,
    }))));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource {
        kind: Kind::Irq,
        base: source,
        size: 1,
    }))));
    let mut devices = devices::bootstrap(fdt);
    text.push_str(core::str::from_utf8(&devices.bytes).expect("device bootstrap"));
    handles.append(&mut devices.handles);
    if let Some(fb) = simple_framebuffer(fdt) {
        let page = fb.base & !4095;
        let offset = fb.base - page;
        let size = (offset + fb.size).next_multiple_of(4096);
        let format = match fb.format {
            bootinfo::PixelFormat::Rgb => "rgb",
            bootinfo::PixelFormat::Bgr => "bgr",
            bootinfo::PixelFormat::Bgr10 => "x2r10g10b10",
        };
        crate::println!(
            "rv32: display {}x{} (stride {}, {format}) at {:#x}",
            fb.width,
            fb.height,
            fb.stride,
            fb.base
        );
        handles.push(Entry::new(Object::Memory(Arc::new(
            crate::memory::Memory::display(page, size),
        ))));
        text.push_str(&alloc::format!(
            "@display\ndisplay-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-offset {offset}\ndisplay-format {format}\n",
            fb.width, fb.height, fb.stride
        ));
    }
    if let Some(node) = fdt.find_compatible(&["dross,i8042-mmio"]) {
        if let Some(region) = node.reg().and_then(|mut r| r.next()) {
            let base = region.starting_address as usize as u64;
            let size = (region.size.unwrap_or(4096) as u64).next_multiple_of(4096);
            crate::println!("rv32: i8042 MMIO at {base:#x} ({size} bytes)");
            I8042_PHYS.store(base & !4095, Ordering::Relaxed);
            handles.push(Entry::new(Object::Memory(Arc::new(
                crate::memory::Memory::device(base, size),
            ))));
            text.push_str("@i8042\n");
        }
    }
}

/// A linear framebuffer left running by firmware (`simple-framebuffer` FDT node).
/// FDT `stride` is in bytes; `bootinfo::Framebuffer::stride` is in 4-byte pixels.
fn simple_framebuffer(fdt: &fdt::Fdt<'_>) -> Option<bootinfo::Framebuffer> {
    let node = fdt.find_compatible(&["simple-framebuffer"])?;
    if matches!(
        node.property("status").and_then(|p| p.as_str()),
        Some(s) if s != "okay" && s != "ok"
    ) {
        return None;
    }
    let region = node.reg().and_then(|mut regions| regions.next()).or_else(|| {
        let phandle = node.property("memory-region")?.as_usize()?;
        fdt.find_phandle(phandle as u32)?.reg()?.next()
    })?;
    let number = |name: &str| node.property(name)?.as_usize().map(|value| value as u32);
    let format = match node.property("format")?.as_str()? {
        "a8r8g8b8" | "x8r8g8b8" => bootinfo::PixelFormat::Bgr,
        "a8b8g8r8" | "x8b8g8r8" => bootinfo::PixelFormat::Rgb,
        "x2r10g10b10" => bootinfo::PixelFormat::Bgr10,
        _ => return None,
    };
    let (width, height, stride) = (number("width")?, number("height")?, number("stride")?);
    let size = (stride as u64) * (height as u64);
    if stride % 4 != 0 || stride / 4 < width || size > region.size? as u64 {
        return None;
    }
    Some(bootinfo::Framebuffer {
        base: region.starting_address as usize as u64,
        size,
        width,
        height,
        stride: stride / 4,
        format,
    })
}

pub fn sbi(ext: u32, fid: u32, a: [u32; 6]) -> (i32, u32) {
    let status: i32;
    let value: u32;
    unsafe {
        asm!(
            "ecall",
            in("a7") ext,
            in("a6") fid,
            inlateout("a0") a[0] => status,
            inlateout("a1") a[1] => value,
            in("a2") a[2],
            in("a3") a[3],
            in("a4") a[4],
            in("a5") a[5],
            options(nostack)
        );
    }
    (status, value)
}

#[repr(C, align(4096))]
struct Root([u32; 1024]);

#[unsafe(no_mangle)]
static mut BOOT_ROOT: Root = Root([0; 1024]);

/// Permanent `KERNEL_ROOT` satp value (without identity map), loaded by secondary harts once in high VA.
#[unsafe(no_mangle)]
static AP_SATP: AtomicU32 = AtomicU32::new(0);

static UART_VA: AtomicU64 = AtomicU64::new(0);
static UART_PHYS: AtomicU64 = AtomicU64::new(0);
static I8042_PHYS: AtomicU64 = AtomicU64::new(0);
static UART_KIND: AtomicU64 = AtomicU64::new(0);
static UART_WAIT_TICKS: AtomicU64 = AtomicU64::new(1);

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static __kernel_end: u8;
    fn rv_secondary();
}

global_asm!(
    r#"
.section .text.entry, "ax"
.global _start
_start:
    .option push
    .option norvc
    j rv_start
    .word 0
    .quad 0x400000
    .quad (__kernel_end - 0x40000000) - _start
    .quad 0
    .word 2
    .word 0
    .quad 0
    .ascii "RISCV\0\0\0"
    .word 0x05435352
    .word 0
    .option pop

rv_start:
    fence.i
    mv tp, zero
    csrci sstatus, 2
    li t0, 0x6000
    csrs sstatus, t0
    mv s0, a0
    mv s1, a1

    // Zero .bss at physical addresses before enabling Sv32.
    lw t0, .Lbss_start_pa
    lw t1, .Lbss_end_pa
1:  bgeu t0, t1, 2f
    sw zero, 0(t0)
    addi t0, t0, 4
    j 1b

2:  // Fill BOOT_ROOT with 128 x 4 MiB superpages covering 0x8000_0000..0xa000_0000
    // at both identity (VPN1 512..640) and direct-map (VPN1 768..896) slots.
    lw t0, .Lboot_root_pa
    li t1, 0x200000cf
    li t2, 0x00100000
    li t3, 128
    li t4, 0x800
    add t4, t0, t4
    li t5, 0xc00
    add t5, t0, t5
3:  sw t1, 0(t4)
    sw t1, 0(t5)
    add t1, t1, t2
    addi t4, t4, 4
    addi t5, t5, 4
    addi t3, t3, -1
    bnez t3, 3b

    // Enable Sv32 (mode = 1 in bit 31).
    srli t0, t0, 12
    li t1, 0x80000000
    or t0, t0, t1
    csrw satp, t0
    sfence.vma

    lw t0, .Lrv_start_high
    jr t0

.global rv_secondary
rv_secondary:
    fence.i
    mv tp, zero
    csrci sstatus, 2
    lw t0, .Lboot_root_pa
    srli t0, t0, 12
    li t1, 0x80000000
    or t0, t0, t1
    csrw satp, t0
    sfence.vma
    lw t0, .Lrv_ap_high
    jr t0

.balign 4
.Lbss_start_pa:
    .word __bss_start - 0x40000000
.Lbss_end_pa:
    .word __bss_end - 0x40000000
.Lboot_root_pa:
    .word BOOT_ROOT - 0x40000000
.Lrv_start_high:
    .word rv_start_high
.Lrv_ap_high:
    .word rv_ap_high

.section .text
rv_start_high:
    la sp, BOOT_STACK
    li t0, 65536
    add sp, sp, t0
    la t0, rv_early_fault
    csrw stvec, t0
    mv a0, s0
    mv a1, s1
    call rv_boot
4:  wfi
    j 4b

rv_ap_high:
    // Switch from BOOT_ROOT (identity+direct) to permanent KERNEL_ROOT (which maps STACK_BASE).
    la t0, AP_SATP
    lw t0, 0(t0)
    csrw satp, t0
    sfence.vma
    mv sp, a1
    li t0, 0x6000
    csrs sstatus, t0
    la t0, rv_early_fault
    csrw stvec, t0
    call rv_ap
    j 4b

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
    let base = UART_VA.load(Ordering::Relaxed);
    if base == 0 {
        return;
    }
    let sifive = UART_KIND.load(Ordering::Relaxed) == 1;
    let budget = UART_WAIT_TICKS.load(Ordering::Relaxed);
    let started = crate::platform::ticks();
    loop {
        unsafe {
            if sifive {
                if (base as usize as *const u32).read_volatile() & 0x8000_0000 == 0 {
                    (base as usize as *mut u32).write_volatile(b as u32);
                    return;
                }
            } else if ((base + 5) as usize as *const u8).read_volatile() & 0x20 != 0 {
                (base as usize as *mut u8).write_volatile(b);
                return;
            }
        }
        if crate::platform::ticks().wrapping_sub(started) >= budget {
            return;
        }
        core::hint::spin_loop();
    }
}

#[macro_export]
#[cfg(target_arch = "riscv32")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}

pub mod power {
    pub fn set_restart_reason(reason: u64) -> Result<(), dross_abi::Error> {
        if reason == dross_abi::restart::NORMAL {
            Ok(())
        } else {
            Err(dross_abi::Error::NotSupported)
        }
    }

    const SRST: u32 = 0x53525354;
    const COLD_REBOOT: u32 = 1;
    const WARM_REBOOT: u32 = 2;

    pub fn reset() -> ! {
        crate::log_ring::finish();
        for kind in [COLD_REBOOT, WARM_REBOOT] {
            let _ = super::sbi(SRST, 0, [kind, 0, 0, 0, 0, 0]);
        }
        crate::println!("rv32: restart unavailable: the firmware refused SBI cold and warm reboot; halted");
        crate::cpu::halt_forever()
    }

    pub fn soft_off() -> ! {
        off(true)
    }

    pub fn off(ok: bool) -> ! {
        crate::log_ring::finish();
        let _ = super::sbi(SRST, 0, [0, if ok { 0 } else { 1 }, 0, 0, 0, 0]);
        crate::println!(
            "rv32: shutdown unavailable; halted ({})",
            if ok { "success" } else { "failure" }
        );
        crate::cpu::halt_forever()
    }
}

#[unsafe(no_mangle)]
extern "C" fn rv_boot(hart: u32, dtb: u32) -> ! {
    let boot_root_pa = core::ptr::addr_of_mut!(BOOT_ROOT) as usize as u64 - DIRECT_MAP;
    paging::init_early(boot_root_pa);

    let dtb_va = mem::virt(dtb as u64) as usize as *mut u8;
    // SAFETY: OpenSBI placed the FDT in RAM covered by the direct map.
    let fdt = unsafe { boot::tree(dtb_va, 2 * 1024 * 1024) };

    crate::random::set_seed_csr(fdt.cpus().all(|cpu| {
        let isa = |name| {
            cpu.properties()
                .find(|p| p.name == name)
                .map(|p| p.value)
                .unwrap_or(&[])
        };
        isa("riscv,isa-extensions")
            .split(|&b| b == 0)
            .any(|e| e == b"zkr" || e == b"zk")
            || isa("riscv,isa")
                .split(|&b| b == b'_' || b == 0)
                .any(|e| e == b"zkr" || e == b"zk")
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
        .or_else(|| fdt.find_compatible(&["ns16550a", "sifive,uart0"]))
        .expect("console UART");
    let base = uart.reg().unwrap().next().unwrap().starting_address as usize as u64;
    let sifive = uart
        .compatible()
        .is_some_and(|c| c.all().any(|s| s == "sifive,uart0"));
    UART_PHYS.store(base, Ordering::Relaxed);
    UART_KIND.store(u64::from(sifive), Ordering::Relaxed);
    UART_VA.store(paging::map_mmio(base, 4096), Ordering::Relaxed);

    crate::println!("rv32: {} boot hart {}", fdt.root().model(), hart);
    let source = uart.interrupts().unwrap().next().unwrap() as u32;
    let kernel_end_pa = core::ptr::addr_of!(__kernel_end) as usize as u64 - DIRECT_MAP;
    let hooks = Hooks {
        console: (base, source, sifive),
    };
    boot::run(
        boot::Boot {
            fdt: &fdt,
            tree: dtb as u64,
            image: (paging::RAM_BASE, kernel_end_pa),
            ram_limit: paging::RAM_BASE + paging::DIRECT_BYTES,
            hz,
            cpu: hart,
        },
        &hooks,
    )
}

struct Hooks {
    console: (u64, u32, bool),
}

impl boot::Hooks for Hooks {
    const NAME: &'static str = "rv32";
    const FIRMWARE: &'static str = "SBI";
    const INIT: &'static str = "rv32-init";

    fn paging(&self) {
        let text_start = core::ptr::addr_of!(__text_start) as usize as u64;
        let text_end = core::ptr::addr_of!(__text_end) as usize as u64;
        let rodata_end = core::ptr::addr_of!(__rodata_end) as usize as u64;
        paging::init_kernel_space(mem::ram_end(), text_start, text_end, rodata_end);
        let satp = (1u32 << 31) | ((paging::kernel_root() >> 12) as u32);
        AP_SATP.store(satp, Ordering::Release);
    }

    fn usable(&self, cpu: &fdt::node::FdtNode<'_, '_>) -> bool {
        matches!(
            cpu.property("mmu-type").and_then(|p| p.as_str()),
            Some("riscv,sv32")
        )
    }

    fn id(&self, reg: u64) -> u32 {
        reg as u32
    }

    fn start(&self, reg: u64, start: u64) -> Result<(), i64> {
        let (status, _) = sbi(
            0x48534d,
            0,
            [
                reg as u32,
                rv_secondary as *const () as usize as u32,
                start as u32,
                0,
                0,
                0,
            ],
        );
        if status == 0 {
            Ok(())
        } else {
            Err(status as i64)
        }
    }

    fn summary(&self, cpus: u32, hz: u64) {
        crate::println!("rv32: {cpus} application harts, Sv32, timebase {hz} Hz");
    }

    fn init_image(&self) -> (u64, u64) {
        (0, 0)
    }

    fn console(&self, _: &fdt::Fdt<'_>) -> Option<(u64, u32, bool)> {
        Some(self.console)
    }
}

#[unsafe(no_mangle)]
extern "C" fn rv_ap(hart: u32, start: u32) -> ! {
    boot::ap(hart, start as u64)
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART_PHYS.load(Ordering::Relaxed) & !4095;
    let i8042 = I8042_PHYS.load(Ordering::Relaxed) & !4095;
    (pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || (i8042 != 0 && pa >= i8042 && pa.checked_add(len).is_some_and(|end| end <= i8042 + 4096))
        || devices::allowed(pa, len)
}
