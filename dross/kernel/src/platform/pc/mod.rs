//! The PC as a platform for the 32-bit kernel: a BIOS machine with two 8259s, an 8254 and nothing newer, started by
//! a Multiboot loader (GRUB from the machine's disk, or QEMU's `-kernel`). It exists for the Sony VAIO PCG-C1MSX
//! (`dross/vaio/HARDWARE.md`), whose Transmeta Crusoe has no local APIC, no PAE and no SSE.
//!
//! The loader puts the image at 1 MiB with paging off. `_start` maps the first 512 MiB with 4 MiB pages, at their
//! own addresses for the jump and at `DIRECT_MAP` for good, and the kernel runs there from then on. The one module
//! the loader brings is the boot bundle: init and everything it starts (`rv64/pack.py`).
#[path = "../fdt/log.rs"]
pub mod log;
pub mod cpufreq;
mod longrun;
mod firmware;
mod framebuffer;
mod memory;
mod multiboot;
mod serial;
mod vga;
pub mod wakes;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::StackBounds;
use crate::ipc::{ChannelEnd, Message};
use crate::memory::Memory;
use crate::object::{Entry, Object};
use crate::resource::{Kind, Resource};
use crate::{cpu, mem, paging, process, sched};
use dross_abi::layout::DIRECT_MAP;

/// Bytes of the stack `_start` runs `pc_boot` on, until the boot CPU has a guarded one.
const BOOT_STACK_BYTES: usize = 32 << 10;
/// Pages of the boot CPU's stack, which becomes its idle thread's.
const STACK_PAGES: usize = 16;

global_asm!(
    r#"
    .section .boot, "ax"
    .balign 4
    // The Multiboot header: page-aligned modules, the memory map, and a say in the video mode. With an ELF image
    // the five address words are unused. The mode asked for is text, 80 by 25, which is what a loader sets unless
    // its configuration asks for graphics (GRUB's gfxpayload).
    .long 0x1BADB002
    .long 0x00000007
    .long -(0x1BADB002 + 0x00000007)
    .long 0, 0, 0, 0, 0
    .long 1, 80, 25, 0
    .global _start
_start:
    cli
    cld
    movl %eax, %esi
    movl %ebx, %ebp
    // A loader clears what the image has no bytes for, but nothing promises it.
    movl $(__bss_start - {vma}), %edi
    movl $(__bss_end - {vma}), %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl
    // Present, writable 4 MiB pages.
    movl $(BOOT_ROOT - {vma}), %edi
    movl $0x83, %eax
    xorl %ecx, %ecx
1:  movl %eax, (%edi, %ecx, 4)
    movl %eax, {direct}(%edi, %ecx, 4)
    addl $0x400000, %eax
    incl %ecx
    cmpl ${pages}, %ecx
    jb 1b
    // 4 MiB pages on, then paging with write protection in the kernel too.
    movl %cr4, %eax
    orl $0x10, %eax
    movl %eax, %cr4
    movl %edi, %cr3
    movl %cr0, %eax
    orl $0x80010000, %eax
    movl %eax, %cr0
    movl $pc_start_high, %eax
    jmp *%eax
    .text
pc_start_high:
    movl $(BOOT_STACK + {stack}), %esp
    subl $8, %esp
    pushl %ebp
    pushl %esi
    xorl %ebp, %ebp
    call pc_boot
2:  hlt
    jmp 2b
    .bss
    .balign 4096
    .global BOOT_ROOT
BOOT_ROOT:
    .space 4096
BOOT_STACK:
    .space {stack}
    .text
"#,
    vma = const DIRECT_MAP,
    direct = const (DIRECT_MAP >> 22) * 4,
    pages = const paging::DIRECT_BYTES >> 22,
    stack = const BOOT_STACK_BYTES,
    options(att_syntax)
);

unsafe extern "C" {
    static __kernel_end: u8;
    static __text_end: u8;
    static __rodata_end: u8;
    static BOOT_ROOT: u8;
}

/// One byte of the log, to the serial port if there is one and to the text screen while it is the kernel's. The
/// loader's framebuffer gets it through its console (`log`), and until that starts, from `framebuffer`.
pub fn uart_put(b: u8) {
    serial::put(b);
    vga::put(b, log::in_emergency());
    framebuffer::put(b);
}

#[macro_export]
#[cfg(target_arch = "x86")]
macro_rules! println {($($a:tt)*)=>{$crate::log::print(format_args!($($a)*))};}

/// No DMA-remapping hardware exists for these machines: a driver's DMA is explicit trust (`Kind::PhysicalDma`).
pub fn physical_dma_supported() -> bool {
    true
}
/// All of memory is below 4 GiB.
pub fn physical_dma_below_4g() -> bool {
    false
}

/// Where memory the BIOS's map doesn't mention may still be RAM: a Transmeta CPU's Code Morphing Software keeps
/// the top of installed memory (16 MB of 256) and its BIOS leaves that out of the map rather than reserving it.
static HIDDEN_RAM: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Device memory a program may map: anything these tables can name that isn't RAM, the map's or hidden.
pub fn device_memory_allowed(pa: u64, len: u64) -> bool {
    let Some(end) = pa.checked_add(len).filter(|&end| end <= 1 << 32) else { return false };
    let (hidden, hidden_end) = (HIDDEN_RAM[0].load(Ordering::Relaxed), HIDDEN_RAM[1].load(Ordering::Relaxed));
    !mem::overlaps_ram(pa, len) && !(pa < hidden_end && end > hidden)
}

/// The lowest address a PCI memory window may be given: past all RAM, the hidden part too.
fn device_memory_floor() -> u64 {
    HIDDEN_RAM[1].load(Ordering::Relaxed)
}

pub mod pm {
    //! No sleep states yet, and no firmware-owned configuration space.
    pub fn idle_safe_point() {}
    /// No CPU is ever parked for a sleep state here (`watch::check`).
    pub fn cpus_parked() -> bool {
        false
    }
    pub fn configuration_mmio_owned(_: u64, _: u64) -> bool {
        false
    }
    pub fn system_suspend_wire(_: &[u8]) -> Result<u64, dross_abi::Error> {
        Err(dross_abi::Error::NotFound)
    }
    /// Ports the kernel drives itself, which no program gets: the two interrupt controllers, the timer (its
    /// channel 0 is the scheduler's clock, and one mode port serves all three channels), and the interrupt
    /// controllers' edge/level registers.
    pub fn controller_io_owned(base: u64, count: u64) -> bool {
        const OWNED: [(u64, u64); 4] = [(0x20, 2), (0x40, 4), (0xa0, 2), (0x4d0, 2)];
        OWNED.iter().any(|&(first, ports)| base < first + ports && base + count > first)
    }
}

pub mod power {
    //! Ending a run. Under QEMU, its debug-exit device. On the machine: ACPI S5 to power off, and to restart the
    //! FADT's reset register if it has one, then the keyboard controller's reset line, then port 0xcf9, then a
    //! fault the CPU can't deliver. `end=cycle` ends a run with the machine switched off and on again by the
    //! clock's alarm instead: a cold start, for what a warm restart doesn't clear (on the VAIO, the BIOS's "0211:
    //! Keyboard error" after a system has set up the USB devices; vaio/HARDWARE.md, "Restarts").
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    use crate::cpu::{inb, inw, outb, outl, outw};

    /// The FADT reset register if it is an I/O port: bit 63, port << 8 | value.
    static RESET: AtomicU64 = AtomicU64::new(0);
    /// S5's PM1 control writes: PM1a port in bits 0-15, PM1b port (0 for none) in 16-31, SLP_TYPa in 32-39, SLP_TYPb
    /// in 40-47, and bit 63 set.
    static SOFT_OFF: AtomicU64 = AtomicU64::new(0);
    /// How the firmware is told to hand over power management: bit 31, the command port << 8 | the value to write.
    static ACPI_ENABLE: AtomicU32 = AtomicU32::new(0);
    /// The cycle's switch-off (`end=cycle`): S4 where the FADT says the clock's alarm wakes the machine from it, else
    /// S5, in SOFT_OFF's layout.
    static CYCLE_SLEEP: AtomicU64 = AtomicU64::new(0);
    /// What the cycle's wake needs: the PM1a event block's port in bits 0-15 and its length in 16-23, the FADT's
    /// DAY_ALRM in 24-31 and MON_ALRM in 32-39, the sleep state (4 or 5) in 40-47, and bit 63 set.
    static CYCLE_WAKE: AtomicU64 = AtomicU64::new(0);
    /// Seconds from the switch-off to the alarm.
    const CYCLE_SECONDS: u32 = 10;
    /// PM1 status's and enable's bits: the clock's alarm (RTC_STS, RTC_EN) and the wake (WAK_STS).
    const RTC_EVENT: u16 = 1 << 10;
    const WAKE_STATUS: u16 = 1 << 15;
    /// PM1 control's bit that says the hand-over is done.
    const SCI_EN: u16 = 1;
    const SLP_TYP_SHIFT: u16 = 10;
    const SLP_TYP_MASK: u16 = 7 << SLP_TYP_SHIFT;
    const SLP_EN: u16 = 1 << 13;

    pub fn set_reset(port: u16, value: u8) {
        RESET.store(1 << 63 | (port as u64) << 8 | value as u64, Ordering::Relaxed);
    }
    pub fn set_soft_off(pm1a: u16, pm1b: u16, type_a: u8, type_b: u8) {
        if pm1a != 0 {
            let value = 1 << 63 | (type_b as u64) << 40 | (type_a as u64) << 32 | (pm1b as u64) << 16 | pm1a as u64;
            SOFT_OFF.store(value, Ordering::Relaxed);
        }
    }
    /// The cycle's sleep state (4 or 5), its PM1 control writes as `set_soft_off`'s, and its wake's registers.
    pub fn set_cycle(state: u8, pm1a: u16, pm1b: u16, type_a: u8, type_b: u8, event: u16, event_length: u8, day: u8, month: u8) {
        if pm1a != 0 && event != 0 && event_length >= 4 {
            let sleep = 1 << 63 | (type_b as u64) << 40 | (type_a as u64) << 32 | (pm1b as u64) << 16 | pm1a as u64;
            CYCLE_SLEEP.store(sleep, Ordering::Relaxed);
            let wake = 1 << 63 | (state as u64) << 40 | (month as u64) << 32 | (day as u64) << 24 | (event_length as u64) << 16 | event as u64;
            CYCLE_WAKE.store(wake, Ordering::Relaxed);
        }
    }
    pub fn set_acpi_enable(port: u16, value: u8) {
        ACPI_ENABLE.store(1 << 31 | (port as u32) << 8 | value as u32, Ordering::Relaxed);
    }
    /// The reason the firmware gets with the next `reset` (`dross_abi::restart`): nothing here can carry one.
    pub fn set_restart_reason(reason: u64) -> Result<(), dross_abi::Error> {
        if reason == dross_abi::restart::NORMAL { Ok(()) } else { Err(dross_abi::Error::NotSupported) }
    }

    /// QEMU's `isa-debug-exit` at port 0xf4 ends it with status 33 for success, 35 for failure. Only for a guest:
    /// nothing on the machine is known to be at the port.
    fn debug_exit(success: bool) {
        if crate::cpu::Features::detect().hypervisor {
            // SAFETY: the debug-exit port, which only a hypervisor has.
            unsafe { outl(0xf4, if success { 0x10 } else { 0x11 }) };
        }
    }

    /// The command line's `restart=cycle` (or `end=cycle`): every restart is `cycle`, the machine switched off and
    /// on again by the clock's alarm, not a warm restart.
    static CYCLE_ON_RESTART: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

    pub fn set_cycle_on_restart() {
        CYCLE_ON_RESTART.store(true, Ordering::Relaxed);
    }

    /// Restarts the machine (a shell's reboot, the launcher's Restart): warm, or with `restart=cycle` by `cycle`.
    pub fn reset() -> ! {
        if CYCLE_ON_RESTART.load(Ordering::Relaxed) {
            cycle()
        }
        warm_reset()
    }

    fn warm_reset() -> ! {
        crate::log_ring::finish();
        crate::arch::disable_interrupts();
        // SAFETY: each of these is a reset request on a PC; the first that works ends everything. The firmware's
        // own register comes first; then the keyboard controller's pulse of the reset line, once its input buffer
        // is empty; then the reset control register many chipsets have.
        unsafe {
            let described = RESET.load(Ordering::Relaxed);
            if described != 0 {
                outb((described >> 8) as u16, described as u8);
                crate::time::delay_us(100_000);
            }
            for _ in 0..100_000 {
                if inb(0x64) & 2 == 0 {
                    break;
                }
            }
            outb(0x64, 0xfe);
            crate::time::delay_us(100_000);
            outb(0xcf9, 0x02);
            outb(0xcf9, 0x06);
            crate::time::delay_us(100_000);
            // Last, what every PC answers by resetting: an exception with no table to deliver it or the double
            // fault after it.
            crate::cpu::fault_without_handlers();
        }
        crate::println!("pc: restart unavailable: no reset request worked; halted");
        crate::cpu::halt_forever()
    }

    /// Powers the machine off (ACPI S5) once the log is out. Where the firmware doesn't describe S5, or the machine
    /// is still running a second later, it halts: the screen keeps the log.
    pub fn soft_off() -> ! {
        crate::log_ring::finish();
        crate::arch::disable_interrupts();
        let s5 = SOFT_OFF.load(Ordering::Relaxed);
        if s5 != 0 {
            take_power_management(s5 as u16, "power-off");
            sleep(s5);
            crate::time::delay_us(1_000_000);
            crate::println!("pc: still running a second after ACPI S5; halted");
        } else {
            crate::println!("pc: no ACPI S5 described; halted (safe to switch off)");
        }
        crate::cpu::halt_forever()
    }

    /// A BIOS that still has power management to itself (no ACPI service has taken it) needn't act on the sleep
    /// registers. Takes it first, as ACPI says to, and gives the BIOS three seconds to say it is done.
    fn take_power_management(pm1a: u16, why: &str) {
        let enable = ACPI_ENABLE.load(Ordering::Relaxed);
        // SAFETY: PM1a control, and the firmware's own command port with the value it names for this.
        unsafe {
            if enable != 0 && inw(pm1a) & SCI_EN == 0 {
                outb((enable >> 8) as u16, enable as u8);
                let mut waited = 0;
                while inw(pm1a) & SCI_EN == 0 && waited < 300 {
                    crate::time::delay_us(10_000);
                    waited += 1;
                }
                if inw(pm1a) & SCI_EN != 0 {
                    crate::println!("pc: the firmware handed over power management for the {why}");
                } else {
                    crate::println!("pc: the firmware kept power management for 3 s after being asked for it");
                }
            }
        }
    }

    /// Writes a sleep state's PM1 control values (SOFT_OFF's layout): SLP_TYP first, then SLP_EN with it, as ACPI
    /// orders the writes; PM1b (if any) with PM1a.
    fn sleep(writes: u64) {
        let ports = [(writes as u16, (writes >> 32) as u8), ((writes >> 16) as u16, (writes >> 40) as u8)];
        // SAFETY: the PM1 control ports and sleep types the firmware describes; this ends everything.
        unsafe {
            for enable in [0, SLP_EN] {
                for (port, kind) in ports.into_iter().filter(|(port, _)| *port != 0) {
                    let kept = inw(port) & !(SLP_TYP_MASK | SLP_EN);
                    outw(port, kept | ((kind as u16) << SLP_TYP_SHIFT & SLP_TYP_MASK) | enable);
                }
            }
        }
    }

    fn cmos_read(register: u8) -> u8 {
        // SAFETY: the CMOS index and data ports, with interrupts off; bit 7 clear keeps NMIs on.
        unsafe {
            outb(0x70, register);
            inb(0x71)
        }
    }

    fn cmos_write(register: u8, value: u8) {
        // SAFETY: as cmos_read; the registers written are the clock's alarm and register B's alarm bit.
        unsafe {
            outb(0x70, register);
            outb(0x71, value);
        }
    }

    /// Switches the machine off with the clock's alarm set CYCLE_SECONDS ahead and enabled as a wake event, so it
    /// comes on again by itself: ACPI S4 where the FADT says the alarm wakes from it, else S5. The day-of-month and
    /// month alarms (the FADT's DAY_ALRM, MON_ALRM) are set too where the clock has them: left as the BIOS has them,
    /// the alarm may never match (the VAIO's BIOS leaves day 13). Restarts warm if nothing describes that, or if the
    /// machine is still running 3 seconds after.
    pub fn cycle() -> ! {
        crate::log_ring::finish();
        crate::arch::disable_interrupts();
        let (writes, wake) = (CYCLE_SLEEP.load(Ordering::Relaxed), CYCLE_WAKE.load(Ordering::Relaxed));
        if writes == 0 || wake == 0 {
            crate::println!("pc: no ACPI sleep state the clock can wake described; restarting instead");
            warm_reset()
        }
        let (event, length) = (wake as u16, (wake >> 16) as u8);
        let (day_register, month_register, state) = ((wake >> 24) as u8, (wake >> 32) as u8, (wake >> 40) as u8);
        take_power_management(writes as u16, "switch-off");
        for _ in 0..100_000 {
            if cmos_read(0x0a) & 0x80 == 0 {
                break;
            }
        }
        let format = cmos_read(0x0b);
        let now = acpi::rtc::Time {
            second: cmos_read(0x00),
            minute: cmos_read(0x02),
            hour: cmos_read(0x04),
            day: cmos_read(0x07),
            month: cmos_read(0x08),
        };
        let at = acpi::rtc::alarm(now, format, CYCLE_SECONDS);
        cmos_write(0x01, at.second);
        cmos_write(0x03, at.minute);
        cmos_write(0x05, at.hour);
        if day_register != 0 {
            // Register D (0x0d, the usual place) keeps its top two bits: VRT, read-only, and one reserved.
            let kept = if day_register == 0x0d { cmos_read(0x0d) & 0xc0 } else { 0 };
            cmos_write(day_register, kept | at.day);
        }
        if month_register != 0 {
            cmos_write(month_register, at.month);
        }
        cmos_read(0x0c); // clears the flags already raised
        cmos_write(0x0b, format | acpi::rtc::ALARM_ON);
        // SAFETY: PM1a status (write 1 to clear) and enable, the second half of the event block.
        unsafe {
            outw(event, RTC_EVENT | WAKE_STATUS);
            let enable = event + length as u16 / 2;
            outw(enable, inw(enable) | RTC_EVENT);
        }
        crate::println!(
            "pc: switching off (ACPI S{state}); the clock's alarm at {:02x}:{:02x}:{:02x} (day {:#x}) switches the machine on",
            at.hour, at.minute, at.second, at.day
        );
        crate::time::delay_us(500_000);
        sleep(writes);
        crate::time::delay_us(3_000_000);
        crate::println!("pc: still running 3 s after ACPI S{state}; restarting instead");
        warm_reset()
    }

    /// The command line's `end=halt`: every run ends halted with its log on the screen, a passed one too.
    static HALT_AT_END: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

    pub fn set_halt_at_end() {
        HALT_AT_END.store(true, Ordering::Relaxed);
    }

    /// The command line's `end=reset`: every run, passed or failed (a panic too), ends by restarting the machine
    /// once its verdict has been on the screen this many seconds (`end-hold=`, 20 by default). For runs nobody
    /// attends (vaio/xp.py `boot`): the restart goes back through the boot menus to what the machine boots by
    /// default. u64::MAX: not asked for.
    static RESET_AT_END: AtomicU64 = AtomicU64::new(u64::MAX);

    pub fn set_reset_at_end(hold_seconds: u64) {
        RESET_AT_END.store(hold_seconds.min(3600), Ordering::Relaxed);
    }



    /// Ends the run, which passed if `ok`. On the machine a passed run powers off, and a failed one halts with its
    /// last lines on the screen, the only place this machine can show them (`end=halt`: a passed one too;
    /// `end=reset`: either restarts the machine; `end=cycle`: either switches it off and on again).
    pub fn off(ok: bool) -> ! {
        crate::log_ring::finish();
        debug_exit(ok);
        let hold = RESET_AT_END.load(Ordering::Relaxed);
        if hold != u64::MAX {
            let next = if CYCLE_ON_RESTART.load(Ordering::Relaxed) { "switching off and on again" } else { "restarting" };
            crate::println!("pc: the run {}; {next} in {hold} s", if ok { "passed" } else { "failed" });
            for _ in 0..hold {
                crate::time::delay_us(1_000_000);
            }
            reset()
        }
        if ok && !HALT_AT_END.load(Ordering::Relaxed) {
            soft_off()
        }
        crate::println!("pc: the run {}; halted (safe to switch off)", if ok { "passed" } else { "failed" });
        crate::cpu::halt_forever()
    }
}

/// Which boot image slot the loader started (`dross-boot-slot=` on the command line: `boot`, `previous` or `trial`),
/// for init's $dross-boot-slot, as the aarch64 kernel has it from the device tree: boot-update confirms a trial or puts
/// back a failed one by it. On the Sony VAIO GRUB names it when it loads an image from the slots on D: (vaio/xp.py's
/// grub.cfg); `none` for anything else.
fn boot_slot(command_line: &str) -> &str {
    command_line.split_whitespace().filter_map(|word| word.strip_prefix("dross-boot-slot="))
        .find(|slot| matches!(*slot, "boot" | "previous" | "trial")).unwrap_or("none")
}

/// What `pc_boot` leaves for `boot_cpu`.
struct Boot {
    splash_ticks: Option<u64>,
    info: multiboot::Info,
    /// Where memory read through the direct map ends.
    limit: u64,
}

/// From `_start`, on the image's boot stack, with interrupts off and the boot code's page directory.
#[unsafe(no_mangle)]
extern "C" fn pc_boot(magic: u32, info: u32) -> ! {
    serial::init();
    if magic != multiboot::MAGIC {
        vga::init();
        panic!("not started by a Multiboot loader (eax {magic:#x})");
    }
    // SAFETY: the loader's structure, with the direct map `_start` made.
    let info = unsafe { multiboot::Info::at(info) };
    let display = info.framebuffer();
    if display.is_some() {
        framebuffer::expect();
    } else if !info.graphics() {
        vga::init();
    }
    crate::println!("dross {} (32-bit x86)", env!("CARGO_PKG_VERSION"));
    let features = cpu::Features::detect();
    crate::println!(
        "cpu: {} family {} model {} stepping {}, {}",
        features.brand(),
        features.family,
        features.model,
        features.stepping,
        features
    );
    features.require();
    let counter_start = cpu::rdtsc();
    crate::println!("boot: loader {:?}, command line {:?}", info.loader(), info.command_line());
    for word in info.command_line().split_whitespace() {
        match word {
            "end=halt" => power::set_halt_at_end(),
            // end=cycle is end=reset with restart=cycle.
            "end=reset" | "end=cycle" => {
                let hold = info.command_line().split_whitespace().find_map(|w| w.strip_prefix("end-hold=")?.parse().ok());
                power::set_reset_at_end(hold.unwrap_or(20));
                if word == "end=cycle" {
                    power::set_cycle_on_restart()
                }
            }
            // Every restart a switch-off and the clock's alarm (power::cycle): the VAIO's GRUB entries give it, for
            // the BIOS's "0211: Keyboard error" after a warm one (vaio/HARDWARE.md, "Restarts").
            "restart=cycle" => power::set_cycle_on_restart(),
            // The console's large letters on any screen: for a camera reading a small panel (the VAIO's 1280x600
            // gives 80 columns and 18 rows).
            "font=large" => crate::fbcon::use_large_font(),
            _ => {}
        }
    }
    // SAFETY: linker symbols; only their addresses are used.
    let image = (1 << 20, &raw const __kernel_end as u64 - DIRECT_MAP);
    let limit = memory::init(&info, image);
    if features.brand() == "GenuineTMx86" {
        // Installed memory comes in 64 MB steps at least; what the map leaves out below the next one is the Code
        // Morphing Software's.
        HIDDEN_RAM[0].store(limit, Ordering::Relaxed);
        HIDDEN_RAM[1].store(limit.next_multiple_of(64 << 20), Ordering::Relaxed);
        crate::println!("memory: {:#x} to {:#x} is taken as the Code Morphing Software's", limit, limit.next_multiple_of(64 << 20));
    } else {
        HIDDEN_RAM[0].store(limit, Ordering::Relaxed);
        HIDDEN_RAM[1].store(limit, Ordering::Relaxed);
    }
    // SAFETY: as above.
    paging::init(&raw const BOOT_ROOT as u64 - DIRECT_MAP);
    let splash_ticks = display.as_ref().and_then(|fb| framebuffer::start(fb, &info))
        .map(|done| done.saturating_sub(counter_start));
    if display.is_none() && info.graphics() {
        crate::println!("display: the loader left a graphics mode the console cannot draw on; the log has no screen");
    }
    // The image's boot stack has nothing unmapped below it. Go on, and later idle, on a guarded one like every other
    // kernel stack. This frame stays where it is, as nothing returns to it.
    let base = mem::alloc_stack(STACK_PAGES);
    let stack = StackBounds { limit: base, top: base + (STACK_PAGES * 4096) as u64 };
    let state = Boot { info, limit, splash_ticks };
    // SAFETY: a fresh stack of its own.
    unsafe { crate::arch::run_on_stack(core::ptr::null_mut(), stack, boot_cpu, &raw const state as u64) }
}

/// `pc_boot` on the boot CPU's own guarded stack. Ends as its idle thread.
extern "C" fn boot_cpu(state: u64) -> ! {
    // SAFETY: `pc_boot` passed its frame's state, which stays put.
    let boot = unsafe { &*(state as *const Boot) };
    cpu::init();
    // With the IDT loaded, what CPUID alone couldn't settle.
    let hidden = cpu::unhide_features();
    if hidden != 0 {
        crate::println!("cpu: the BIOS hides feature flags {hidden:#010x}; now {}", cpu::Features::detect());
    }
    let transmeta_recovery = cpu::observe_transmeta_recovery();
    cpu::Features::detect().require_atomics();
    #[cfg(feature = "audit-test")]
    cpu::audit_test();
    // SAFETY: linker symbols; only their addresses are used.
    let (text_end, rodata_end) = (&raw const __text_end as u64, &raw const __rodata_end as u64);
    paging::init_kernel_space(boot.limit, DIRECT_MAP + (1 << 20), text_end, rodata_end);
    crate::irq::init();
    // LongRun's window, before the clock is measured: the counter's rate at each end of its range decides where the
    // speed may go (cpufreq.rs).
    crate::board::cpufreq::init();
    let (hz, spread) = crate::pit::calibrate();
    crate::time::init(hz);
    crate::pit::init(hz);
    if let Some(ticks) = boot.splash_ticks {
        crate::println!("display: boot splash painted {} us after CPU checks (before clock init)",
            crate::time::ticks_to_ns(ticks) / 1000);
    }
    crate::println!(
        "time: time stamp counter {}.{:03} MHz against the 8254 (three 20 ms measurements within {} kHz)",
        hz / 1_000_000,
        hz / 1_000 % 1_000,
        spread / 1_000
    );
    let epoch = crate::time::set_clock();
    crate::println!("time: battery clock {}", if epoch == 0 { "unset or not a date" } else { "read" });
    sched::init_cpu();
    crate::irq::enable_timer();
    crate::smp::set_online(1);
    let acpi = firmware::Acpi::find();
    if acpi.is_none() {
        crate::println!("acpi: no tables found; power off will halt");
    }
    #[cfg(feature = "audit-test")]
    {
        crate::heap::audit_test();
        crate::mem::audit_test();
        crate::paging::audit_test();
        crate::account::audit_test();
        crate::process::audit_prepare();
        crate::memory::audit_test();
        crate::sched::audit_test();
        crate::ipc::audit_collection_wait_storage();
        crate::park::audit_test();
        crate::object::audit_test();
        crate::physical_dma::audit_test();
    }
    crate::println!(
        "boot ok: 1 cpu, {} MiB free of {} MiB, {:.1} ms since the kernel's clock started",
        mem::free_bytes() >> 20,
        mem::total_bytes() >> 20,
        crate::time::now_ns() as f64 / 1e6
    );
    start_init(boot, acpi.as_ref(), boot.info.framebuffer().as_ref(), transmeta_recovery);
    sched::idle()
}

/// Unpacks a deflated boot bundle into frames of its own, kept for the kernel's lifetime as the loader's range is.
fn inflate_bundle(size: usize, stream: &[u8]) -> (u64, &'static [u8]) {
    let began = crate::time::now_ns();
    let phys = mem::alloc_phys(size / 4096, 4096, u64::MAX)
        .unwrap_or_else(|| panic!("boot bundle: no {size} contiguous bytes to unpack it into"));
    // SAFETY: frames just allocated, never freed, in the direct map.
    let out = unsafe { core::slice::from_raw_parts_mut(mem::virt(phys) as *mut u8, size) };
    if let Err(e) = boot_bundle::inflate(stream, out) {
        panic!("boot bundle: {e}");
    }
    let us = crate::time::now_ns().saturating_sub(began) / 1000;
    crate::println!("boot: bundle unpacked from {} to {size} bytes in {}.{:03} ms", stream.len(), us / 1000, us % 1000);
    (phys, out)
}

/// A single checked view shared by the early display and start_init.
fn boot_module(info: &multiboot::Info) -> Option<(u64, &'static [u8])> {
    let (start, end, _) = info.modules().next()?;
    assert!(end > start && end <= paging::DIRECT_BYTES, "the boot bundle is past the direct map");
    // SAFETY: the loader's module, kept from allocation and never written.
    let bytes = unsafe { core::slice::from_raw_parts(mem::virt(start) as *const u8, (end - start) as usize) };
    Some((start, bytes))
}

/// Starts init from the boot bundle with its bootstrap message: one line per handle (`@kind/name`) in handle
/// order, then `key value` lines, as on every platform.
fn start_init(
    boot: &Boot,
    acpi: Option<&firmware::Acpi>,
    display: Option<&multiboot::Framebuffer>,
    transmeta_recovery: Option<cpu::TransmetaRecoveryObservation>,
) {
    let Some((start, handed)) = boot_module(&boot.info) else {
        crate::println!("no boot bundle: the loader brought no module, so there is nothing to run");
        power::off(false);
    };
    let (start, bytes) = match boot_bundle::form(handed) {
        Ok(boot_bundle::Form::Plain) => (start, handed),
        Ok(boot_bundle::Form::Deflated { size, stream }) => inflate_bundle(size, stream),
        Err(e) => panic!("boot bundle: {e}"),
    };
    let directory = match boot_bundle::directory::Directory::parse(bytes) {
        Ok(directory) => directory,
        Err(e) => panic!("boot bundle: {e:?}"),
    };
    crate::census::note_boot_modules(bytes.len() as u64);
    let module = |m: &boot_bundle::directory::Module| Memory::module(start + m.offset as u64, m.size as u64);
    let init = directory.find("init").expect("boot bundle: no init module");
    let seed = directory.find("entropy.seed").map(|m| {
        assert!(m.size >= 32, "short entropy seed");
        module(&m)
    });
    // No entropy source exists on these CPUs: the generator runs on the bundle's seed. What the clocks say makes
    // two boots of one bundle differ, and counts for nothing else.
    let mut salt = [0u8; 24];
    salt[..8].copy_from_slice(&crate::time::boot_epoch().to_le_bytes());
    salt[8..16].copy_from_slice(&crate::platform::ticks().to_le_bytes());
    salt[16..].copy_from_slice(&crate::time::tick_hz().to_le_bytes());
    crate::random::salt(&salt);
    crate::random::initialize(seed);
    // A bundle packed for test runs says when; the machine's own clock is the better answer when it has one.
    if crate::time::boot_epoch() == 0 {
        if let Some(m) = directory.find("boot-epoch") {
            let text = core::str::from_utf8(&bytes[m.offset..m.offset + m.size]).expect("boot epoch");
            crate::time::set_boot_epoch(text.trim().parse().expect("boot epoch"));
        }
    }
    let epoch = crate::time::boot_epoch();
    let mut text = String::new();
    let mut handles = Vec::new();
    let mut add = |name: &str, object: Object, text: &mut String| {
        text.push('@');
        text.push_str(name);
        text.push('\n');
        handles.push(Entry::new(object));
    };
    for m in directory.iter().filter(|m| {
        !matches!(m.name, "init" | "entropy.seed" | "boot-epoch" | boot_bundle::boot_profiles::MODULE | bootinfo::splash::MODULE)
    }) {
        add(&alloc::format!("module/{}", m.name), Object::Memory(Arc::new(module(&m))), &mut text);
    }
    for (name, kind, size) in [
        ("system", Kind::System, dross_abi::telemetry::SYSTEM_SLOTS),
        ("physical", Kind::Physical, 1 << 32),
        ("ioport", Kind::IoPort, 0x10000),
        // The interrupt controllers' sixteen lines.
        ("gsi", Kind::Gsi, crate::irq::LINE_COUNT),
        ("dma-physical", Kind::PhysicalDma, 1 << 32),
        // The CPU's performance window (cpufreq.rs), for powerd: CPU_PERFORMANCE's SET, NotSupported without LongRun.
        ("cpu-performance", Kind::CpuPerformance, 1),
    ] {
        add(&alloc::format!("resource/{name}"), Object::Resource(Arc::new(Resource::root(kind, size))), &mut text);
    }
    text.push_str("dma coherent-physical\n");
    if let Some(acpi) = acpi {
        // The ACPI service gets the firmware's own tables, in page-rounded memory with each table's exact range
        // beside it, as on 64-bit PCs.
        let maps = crate::firmware_regions::plan(&acpi.regions).expect("invalid ACPI backing range");
        for (i, map) in maps.iter().enumerate() {
            add(&alloc::format!("acpi/{i}"), Object::Memory(Arc::new(Memory::firmware(map.base, map.size, map.writable))), &mut text);
            text.push_str(&alloc::format!("acpi-map/{i} {:#x} {:#x} {}\n", map.base, map.size, u8::from(map.writable)));
        }
        for (i, &(phys, len, writable)) in acpi.regions.iter().enumerate() {
            let map = maps.iter().position(|m| m.contains(phys, len, writable)).expect("unmapped ACPI table");
            text.push_str(&alloc::format!("acpi-region/{i} {map} {phys:#x} {len:#x}\n"));
        }
        for (physical, table) in acpi.tables().filter(|(_, table)| table.checksum_ok) {
            let signature = core::str::from_utf8(&table.header.signature).unwrap_or("?");
            text.push_str(&alloc::format!("acpi-table/{signature} {physical:#x} {}\n", table.bytes.len()));
        }
        text.push_str(&alloc::format!("rsdp {:#x}\n", acpi.rsdp));
    }
    if let Some(fb) = display {
        let format = match fb.format {
            bootinfo::PixelFormat::Rgb => "rgb",
            bootinfo::PixelFormat::Bgr => "bgr",
            bootinfo::PixelFormat::Bgr10 => "x2r10g10b10",
        };
        crate::println!("display: {}x{} (stride {}, {format}) at {:#x}", fb.width, fb.height, fb.stride, fb.base);
        add("display", Object::Memory(Arc::new(Memory::display(fb.base, fb.size.next_multiple_of(4096)))), &mut text);
        text.push_str(&alloc::format!(
            "display-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-format {format}\n",
            fb.width, fb.height, fb.stride
        ));
    }
    let features = cpu::Features::detect();
    if let Some(observed) = transmeta_recovery {
        let value = |value: Option<u64>| {
            value.map_or_else(
                || String::from("fault"),
                |value| alloc::format!("{value:#018x}"),
            )
        };
        text.push_str(&alloc::format!(
            "transmeta-recovery-cpuid {}\ntransmeta-boot-revision-first {}\ntransmeta-boot-revision-second {}\ntransmeta-recovery-info-first {}\ntransmeta-recovery-info-second {}\n",
            observed.cpuid_active as u8,
            value(observed.boot_revision.first),
            value(observed.boot_revision.second),
            value(observed.recovery_info.first),
            value(observed.recovery_info.second),
        ));
    }
    text.push_str(&alloc::format!(
        "platform pc\ncpus 1\ncpu-vendor {}\nhypervisor {}\nboot-epoch {epoch}\npci-config ports\ndevice-memory-floor {:#x}\nirq-level-lines {:#x}\n",
        features.brand(),
        features.hypervisor as u8,
        device_memory_floor(),
        crate::irq::level_lines()
    ));
    let command_line = boot.info.command_line();
    if !command_line.is_empty() && !command_line.contains('\n') {
        text.push_str(&alloc::format!("command-line {command_line}\n"));
    }
    text.push_str(&alloc::format!("dross-boot-slot {}\n", boot_slot(command_line)));
    let (mine, theirs) = ChannelEnd::pair();
    if let Err((e, _)) = mine.write(Message::new(text.into_bytes(), handles)) {
        panic!("init bootstrap: {e:?}");
    }
    let image = Arc::new(module(&init));
    match process::spawn("init", &image, 0, Some(Entry::new(Object::Channel(theirs)))) {
        Ok(_) => crate::println!("init started"),
        Err(e) => panic!("init: {e:?}"),
    }
    // The kernel's end stays open so init can read the message.
    core::mem::forget(mine);
}
