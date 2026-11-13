//! Device-tree AArch64 boards entered like Linux: Image, device tree, PSCI, GICv3, generic timer. QEMU virt and the OnePlus 6T.
mod board;
mod devices;
mod map;
mod watchdog;
#[cfg(not(feature = "apple-restart-qualification"))]
mod retained_log;
#[cfg(feature = "apple-restart-qualification")]
mod restart_qualification;
mod qcom;
pub(crate) mod qcom_power;
pub(crate) mod qcom_rmtfs;
mod qcom_mss_io;
mod qcom_mss_irq;
mod qcom_mss_power;
mod qcom_aop;
mod qcom_adsp_power;
pub(crate) mod qcom_adsp_prepare;
pub(crate) mod qcom_adsp_start;
mod qcom_speaker_amp;
mod qcom_usb_power;
pub(crate) mod qcom_bt_uart;
mod qcom_adsp_irqs;
mod qcom_mss_assign;
mod qcom_mss_smem;
mod qcom_adsp_inventory_model;
mod qcom_adsp_inventory;
pub(crate) fn adsp_inventory_acquire(authority: &crate::resource::Resource) -> Result<qcom_adsp_inventory::Pending, dross_abi::Error> {
    qcom_adsp_inventory::acquire(authority)
}
pub(crate) fn adsp_inventory_mmio_owned(base: u64, bytes: u64) -> bool {
    qcom_adsp_inventory::kernel_mmio_owned(base, bytes)
}
pub(crate) mod qcom_pmic;
mod qcom_mss_staging;
mod qcom_mss_session;
pub(crate) use qcom_mss_session::wlfw as qcom_wlfw;
pub(crate) fn mss_start(process:&alloc::sync::Arc<crate::process::Process>,
    authority:&crate::resource::Resource,mba:alloc::sync::Arc<crate::memory::Memory>,
    bundle:alloc::sync::Arc<crate::memory::Memory>)->Result<(),dross_abi::Error>{
    qcom_mss_session::start(process,authority,mba,bundle)
}
mod qcom_gpu_power;
mod qcom_geni_power;
mod qcom_touch;
mod qcom_watchdog;
mod qcom_watchdog_runtime;
mod qcom_ufs_guard;
pub(crate) use qcom_ufs_guard::{UfsHandoffGuard, borrow_ufs_handoff};
pub(crate) mod qcom_pas;
mod qcom_scm;
mod qcom_recovery;
mod qcom_recovery_qualification;
mod gpu;
mod pmgr;
pub(crate) mod pmgr_owner;
mod pcie_inventory;
mod ans_inventory;
mod audio;
mod audio_transport;
mod audio_playback;
pub(crate) mod audio_cutoff;
mod pinctrl;
mod pcie_link_inventory;
mod pcie_link;
pub(crate) mod pcie_dma;
pub(crate) mod sio_admac_deny;
pub(crate) mod irqsave;
pub(crate) mod aic_bindings;
#[path = "../fdt/boot.rs"]
mod boot;
#[path = "../fdt/memory.rs"]
mod memory;
#[path = "../fdt/log.rs"]
pub mod log;
#[path = "../fdt/pm.rs"]
pub mod pm;
pub use devices::{physical_dma_below_4g, physical_dma_supported, posted_mmio, resources as boot_resources};
pub use gpu::{invalidate_translation as device_translation_invalidate, private_dma_budget};
pub use gpu::timestamp as device_timestamp;
/// The Qualcomm watchdog in normal use: fed from the timer interrupt (`qcom_watchdog_runtime`).
pub(crate) fn watchdog_feed(now_ns: u64) {
    qcom_watchdog_runtime::kernel_feed(now_ns);
}
/// The timer deadline that feed needs, in ticks; `u64::MAX` if there is none.
pub(crate) fn watchdog_feed_ticks() -> u64 {
    match qcom_watchdog_runtime::kernel_feed_due() {
        u64::MAX => u64::MAX,
        due => crate::time::ticks_at_ns(due),
    }
}
pub(crate) fn finite_watchdog_mmio_owned(base: u64, bytes: u64) -> bool {
    qcom_watchdog_runtime::kernel_mmio_owned(base, bytes)
}
use crate::{
    cpu, mem,
    paging::{self, ACCESSED, AP_READ_ONLY, ATTR_DEVICE_BLOCK, ATTR_NONCACHED, ATTR_NORMAL, DEVICE_MAP, NOT_GLOBAL, PXN, SHAREABLE, UXN},
};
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
#[cfg(not(feature = "apple-restart-qualification"))]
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
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct SpinStart { mpidr: u64, start: u64 }
// Never reuse a published entry: a CPU may leave its holding pen after the shared boot code has timed it out.
#[unsafe(no_mangle)]
static mut A64_SPIN_STARTS: [SpinStart; cpu::MAX_CPUS] = [SpinStart { mpidr: 0, start: 0 }; cpu::MAX_CPUS];
static SPIN_COUNT: AtomicU64 = AtomicU64::new(0);
unsafe extern "C" {
    static __kernel_end: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    fn a64_secondary();
    fn a64_spin_secondary();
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
// The spin-table ABI supplies zero arguments. Find the immutable start context by this CPU's full MPIDR affinity.
.global a64_spin_secondary
a64_spin_secondary:
    msr daifset, #15
    mrs x11, mpidr_el1
    ldr x12, =0xff00ffffff
    and x11, x11, x12
    adrp x9, A64_SPIN_STARTS
    add x9, x9, :lo12:A64_SPIN_STARTS
    mov x10, #{MAX_CPUS}
3:  ldp x12, x13, [x9], #16
    cbz x13, 4f
    cmp x12, x11
    b.eq 5f
4:  subs x10, x10, #1
    b.ne 3b
    b a64_hang
5:  mov x0, x13
a64_secondary:
    msr daifset, #15
    mov x19, x0
    bl a64_to_el1
    msr tpidr_el1, xzr
    bl a64_mmu_on
    ldr x0, =a64_secondary_high
    br x0
a64_secondary_high:
    // x19: what the boot CPU left at the top of this CPU's stack.
    mov sp, x19
    mrs x0, mpidr_el1
    mov x1, x19
    bl a64_ap
    b a64_hang
// Firmware may enter at EL2. Nothing here uses it, so give EL1 what it needs and go there.
a64_to_el1:
    mrs x9, currentel
    cmp x9, #8
    b.ne 1f
    // No stage 2, virtual exceptions or routing of EL1's IRQ/FIQ/SError to EL2. Preserve E2H and PAuth permissions.
    mrs x9, hcr_el2
    ldr x10, =((1 << 41) | (1 << 40) | (1 << 34))
    and x9, x9, x10
    orr x9, x9, #(1 << 31)
    msr hcr_el2, x9
    // The physical counter and timer, in both of the register's layouts.
    mrs x9, cnthctl_el2
    orr x9, x9, #3
    orr x9, x9, #0xc00
    msr cnthctl_el2, x9
    msr cntvoff_el2, xzr
    msr vttbr_el2, xzr
    // Apple AIC CPUs have no GIC system registers. Check the architectural feature before touching ICC_SRE_EL2.
    mrs x9, id_aa64pfr0_el1
    ubfx x9, x9, #24, #4
    cbz x9, 3f
    // ICC_SRE_EL2: the GIC's system registers, for EL1 too.
    mrs x9, s3_4_c12_c9_5
    orr x9, x9, #1
    orr x9, x9, #8
    msr s3_4_c12_c9_5, x9
    b 2f
3:  // Only Apple CPUs have these FIQ controls; an ordinary CPU with no GIC interface must still reach diagnostics.
    mrs x9, midr_el1
    lsr x9, x9, #24
    cmp x9, #0x61
    b.ne 2f
    mov x9, #2
    msr cntp_ctl_el0, x9
    msr cntv_ctl_el0, x9
    // Route the EL1 virtual timer to FIQ. The unused EL1 physical timer stays disabled.
    mov x9, #1
    msr s3_5_c15_c1_3, x9
    // Deep WFI (CYC_OVRD WFI mode 3, as m1n1's deep_wfi and Aurora's cpuidle-apple set it): a halted core may
    // power down. FP/SIMD registers do not survive it; the idle loop holds none (context.rs saves them on switch).
    mrs x9, s3_5_c15_c5_0
    orr x9, x9, #(3 << 24)
    msr s3_5_c15_c5_0, x9
2:  isb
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
"#,
    MAX_CPUS = const cpu::MAX_CPUS,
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
    let started = crate::platform::ticks();
    if UART_GENI.load(Ordering::Relaxed) {
        return geni_put(base, b, started, budget);
    }
    loop {
        // PL011 flag register: transmit FIFO full.
        if io::read32(base + 0x18) & 0x20 == 0 {
            io::write32(base, b as u32);
            return;
        }
        if crate::platform::ticks().wrapping_sub(started) >= budget {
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
            if crate::platform::ticks().wrapping_sub(started) >= budget {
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
pub mod power {
    use super::*;
    /// The reason the firmware gets with the next `reset` (`dross_abi::restart`), set as Linux's reboot-mode
    /// driver sets it, before the reset. A phone's PMIC carries the bootloader request; nothing else here can.
    pub fn set_restart_reason(reason: u64) -> Result<(), dross_abi::Error> {
        match reason {
            dross_abi::restart::NORMAL => Ok(()),
            dross_abi::restart::BOOTLOADER if super::qcom_pmic::control_admitted() => {
                super::qcom_pmic::restart_reason(qcom_spmi::controls::REASON_BOOTLOADER)
            }
            _ => Err(dross_abi::Error::NotSupported),
        }
    }
    #[cfg(not(feature = "apple-restart-qualification"))]
    const SYSTEM_OFF: u64 = 0x8400_0008;
    #[cfg(not(feature = "apple-restart-qualification"))]
    const SYSTEM_RESET: u64 = 0x8400_0009;
    #[cfg(not(feature = "apple-restart-qualification"))]
    fn say(ok: bool) {
        // Emergency output goes around a line in progress on another CPU, which a healthy system can wait for.
        if ok {
            crate::println!("aarch64: shutdown (success)");
        } else {
            crate::log::emergency(format_args!("aarch64: shutdown (failure)"));
        }
    }
    /// Restarts the machine for the supervisor.
    #[cfg(not(feature = "apple-restart-qualification"))]
    pub fn reset() -> ! {
        say(true);
        psci_reset()
    }
    /// PSCI SYSTEM_RESET, saying nothing.
    #[cfg(not(feature = "apple-restart-qualification"))]
    pub(super) fn psci_reset() -> ! {
        super::watchdog::reboot_if_present();
        psci(SYSTEM_RESET, 0, 0, 0);
        cpu::halt_forever()
    }
    /// QEMU exits zero whichever way a PSCI shutdown went, so the log says which. Off a phone would look dead, so one
    /// that ends there resets instead, once the result has been on the screen long enough to read.
    #[cfg(not(feature = "apple-restart-qualification"))]
    pub fn off(ok: bool) -> ! {
        say(ok);
        if !ok {
            super::retained_log::save();
        }
        if CAN_POWER_OFF.load(Ordering::Relaxed) {
            psci(SYSTEM_OFF, 0, 0, 0);
            cpu::halt_forever()
        }
        let hz: u64;
        unsafe {
            asm!("mrs {}, cntfrq_el0", out(reg) hz);
        }
        let started = crate::platform::ticks();
        while crate::platform::ticks().wrapping_sub(started) < RESULT_HOLD_S.saturating_mul(hz) {
            core::hint::spin_loop();
        }
        psci_reset()
    }
    #[cfg(feature = "apple-restart-qualification")]
    pub fn reset() -> ! { retained("System.reset") }
    #[cfg(feature = "apple-restart-qualification")]
    pub fn off(_ok: bool) -> ! { retained("power.off") }
    // No diagnostics here: recursive early faults must not fault while logging.
    #[cfg(feature = "apple-restart-qualification")]
    pub(super) fn psci_reset() -> ! { cpu::halt_forever() }
    #[cfg(feature = "apple-restart-qualification")]
    fn retained(reason: &str) -> ! {
        crate::arch::disable_interrupts();
        crate::log::retained_emergency(format_args!("restart qualification: {reason} inhibited; retained"));
        cpu::halt_forever()
    }
}
#[repr(C, align(4096))]
struct InitImage<T: ?Sized>(T);
static INIT: &InitImage<[u8]> = &InitImage(*include_bytes!(env!("DROSS_A64_INIT")));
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
        power::psci_reset()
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
    // Firmware supplied a trusted FDT in RAM, already mapped. It's kept from allocation below.
    let fdt = unsafe { boot::tree(mem::virt(dtb) as *mut u8, TREE_LIMIT as usize) };
    #[cfg(feature="cold-progress-fixture")]
    pcie_dma::progress_fixture::assert_qemu(&fdt);
    let hz: u64;
    unsafe {
        asm!("mrs {}, cntfrq_el0", out(reg) hz);
    }
    assert!(hz > 0);
    UART_WAIT_TICKS.store(hz.div_ceil(10), Ordering::Relaxed);
    let mut board = board::Board::read(&fdt, RAM_LIMIT);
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
    let nc = crate::dma_noncached::select(&fdt, board.ram(), dtb, (image,end));
    let nc_bytes = crate::dma_noncached::BYTES;
    if let Some(base) = nc { board.exclude_normal_map(base,base + nc_bytes); }
    map_direct(&board, (image, end));
    if let Some(base) = nc {
        let va = crate::dma_noncached::KERNEL_VA;
        let mapper = map::Mapper { offset: IMAGE_OFFSET.load(Ordering::Relaxed) };
        let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
        // No cacheable alias of these pages has existed in Dross. Discard stale firmware lines before first use.
        unsafe {
            assert!(mapper.map(root,va,base,nc_bytes,ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN));
            asm!("dsb sy", "isb");
            a64_invalidate(va,va + nc_bytes);
            crate::dma_noncached::publish(base);
        }
    }
    #[cfg(not(feature = "apple-restart-qualification"))]
    retained_log::admit(&fdt, &board, |va, pa, bytes| {
        let mapper = map::Mapper { offset: IMAGE_OFFSET.load(Ordering::Relaxed) };
        let root = core::ptr::addr_of_mut!(KERNEL_L0) as *mut u64;
        // SAFETY: the boot CPU alone, before paging::init; a window of its own.
        let mapped = unsafe { mapper.map(root, va, pa, bytes, ACCESSED | SHAREABLE | ATTR_NONCACHED | PXN | UXN) };
        unsafe { asm!("dsb sy", "isb") };
        mapped
    });
    if let Some(framebuffer) = &board.framebuffer {
        start_framebuffer(framebuffer);
    }
    #[cfg(not(feature = "apple-restart-qualification"))]
    crate::println!("DROSS_AARCH64_NORMAL_KERNEL_RESET_FALLBACK_V1");
    #[cfg(feature = "apple-restart-qualification")]
    restart_qualification::admit(&fdt);
    #[cfg(feature="apple-urgent-low-qualification")]
    audio_cutoff::urgent::admit(&fdt);
    crate::println!("aarch64: {} boot, image at {image:#x}", fdt.root().model());
    #[cfg(not(feature = "apple-restart-qualification"))]
    retained_log::report();
    let mpidr: u64;
    unsafe {
        asm!("mrs {}, mpidr_el1", out(reg) mpidr);
    }
    let hooks = Hooks { board: &board };
    boot::run(
        boot::Boot {
            fdt: &fdt,
            tree: dtb,
            image: (image, end),
            ram_limit: RAM_LIMIT,
            hz,
            cpu: cpu::mpidr_affinity(mpidr),
        },
        &hooks,
    )
}
struct Hooks<'a> {
    board: &'a board::Board,
}
impl boot::Hooks for Hooks<'_> {
    const NAME: &'static str = "aarch64";
    const FIRMWARE: &'static str = "PSCI/spin-table";
    const INIT: &'static str = "a64-init";
    fn paging(&self) {
        paging::init(image_phys(core::ptr::addr_of!(KERNEL_L0) as u64), empty_root());
    }
    fn id(&self, reg: u64) -> u32 {
        cpu::mpidr_affinity(reg)
    }
    fn start(&self, reg: u64, start: u64) -> Result<(), i64> {
        if let Some(release) = self.board.spin_table(reg) {
            let target = mem::virt(release) as *mut u64;
            // The FDT reserved and mapped this holding pen. It must still be waiting for its first target.
            if unsafe { target.read_volatile() } != 0 { return Err(-4); }
            let slot = SPIN_COUNT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < cpu::MAX_CPUS as u64).then_some(n + 1)).map_err(|_| -1)?;
            let entry = unsafe { (core::ptr::addr_of_mut!(A64_SPIN_STARTS) as *mut SpinStart).add(slot as usize) };
            unsafe {
                entry.write(SpinStart { mpidr: reg, start });
                // The secondary is still uncached. Publish its context and target to the point of coherency before SEV.
                asm!("dc cvac, {context}", "dsb sy", context = in(reg) entry as u64);
                target.write_volatile(image_phys(a64_spin_secondary as *const () as u64));
                asm!("dc cvac, {target}", "dsb sy", "sev", target = in(reg) target as u64);
            }
            return Ok(());
        }
        match psci(0xc400_0003, reg, image_phys(a64_secondary as *const () as u64), start) {
            0 => Ok(()),
            status => Err(status),
        }
    }
    #[cfg(feature = "audit-test")]
    fn audit(&self) {
        map::audit(paging::kernel_root(), self.board.ram(), self.board.holes());
        qcom_power::audit_test();
        crate::dma_noncached::audit_test(self.board.holes());
    }
    fn summary(&self, cpus: u32, hz: u64) {
        crate::println!(
            "aarch64: {cpus} CPUs, VMSAv8-64 48-bit, counter {hz} Hz, {} boot page tables",
            map::tables_used()
        );
    }
    fn init_image(&self) -> (u64, u64) {
        (image_phys(INIT.0.as_ptr() as u64), INIT.0.len() as u64)
    }
    /// The acceptance program receives through a PL011 if there is one.
    fn console(&self, fdt: &fdt::Fdt<'_>) -> Option<(u64, u32, bool)> {
        let board::Uart::Pl011(base) = self.board.uart else {
            return None;
        };
        // This configures the interrupt's trigger, so it waits for the interrupt controller.
        let source = devices::interrupt_of(&board::console(fdt)?)?;
        Some((base, source, false))
    }
}
/// A started CPU, on the stack `a64_secondary` set from `start`.
#[unsafe(no_mangle)]
extern "C" fn a64_ap(mpidr: u64, start: u64) -> ! {
    unsafe {
        crate::arch::load_page_root(empty_root());
    }
    boot::ap(cpu::mpidr_affinity(mpidr), start)
}

pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let uart = UART.load(Ordering::Relaxed);
    let uart = uart.wrapping_sub(DEVICE_MAP) & !4095;
    (UART.load(Ordering::Relaxed) != 0 && pa >= uart && pa.checked_add(len).is_some_and(|end| end <= uart + 4096))
        || devices::allowed(pa, len)
}
