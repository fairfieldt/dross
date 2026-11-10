//! Starting the other CPUs: INIT, then STARTUP IPIs to a trampoline page below 1 MiB that goes from real mode
//! straight to long mode on the kernel's page tables, then into `ap_main` on a stack of its own.

use acpi::madt::Madt;
use bootinfo::{BootInfo, DIRECT_MAP};
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::cpu::{self, APIC_IDS, MAX_CPUS};
use crate::firmware::Acpi;
use crate::interrupts::IPI_TEST;
use crate::{apic, mem, println, time};

const AP_STACK_PAGES: usize = 16;

global_asm!(
    r#"
.section .rodata.ap_trampoline, "a"
.global AP_START, AP_END, AP_JUMP, AP_GDT, AP_GDTR, AP_LONG, AP_CR3, AP_STACK, AP_ENTRY, AP_ARG, AP_CLAIM
.code16
AP_START:
    cli
    cld
    movw %cs, %ax
    movw %ax, %ds
    movl %cr4, %eax
    orl $0x20, %eax
    movl %eax, %cr4
    movl (AP_CR3 - AP_START), %eax
    movl %eax, %cr3
    movl $0xc0000080, %ecx
    rdmsr
    orl $0x900, %eax
    wrmsr
    lgdtl (AP_GDTR - AP_START)
    movl %cr0, %eax
    orl $0x80000001, %eax
    movl %eax, %cr0
    .byte 0x66, 0xea
AP_JUMP:
    .long 0
    .word 0x08
.balign 8
AP_GDT:
    .quad 0
    .quad 0x00af9a000000ffff
    .quad 0x00cf92000000ffff
AP_GDTR:
    .word 23
    .long 0
.balign 8
AP_CR3:
    .quad 0
AP_STACK:
    .quad 0
AP_ENTRY:
    .quad 0
AP_ARG:
    .quad 0
AP_CLAIM:
    .quad 0
.code64
AP_LONG:
    movw $0x10, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xorl %eax, %eax
    movw %ax, %fs
    movw %ax, %gs
    // AP_ARG is the slot offered: generation << 32 | CPU index. Claim it before reading its stack; a late AP whose
    // slot was retired, or already given to the next CPU, stops here.
    movq AP_ARG(%rip), %rdi
    movq %rdi, %rax
    movq %rdi, %rdx
    btsq $63, %rdx
    lock cmpxchgq %rdx, AP_CLAIM(%rip)
    jne 1f
    movq AP_STACK(%rip), %rsp
    movl %edi, %edi
    movq AP_ENTRY(%rip), %rax
    xorl %ebp, %ebp
    callq *%rax
    ud2
1:
    cli
    hlt
    jmp 1b
AP_END:
.text
"#,
    options(att_syntax)
);

unsafe extern "C" {
    static AP_START: u8;
    static AP_END: u8;
    static AP_JUMP: u8;
    static AP_GDT: u8;
    static AP_GDTR: u8;
    static AP_LONG: u8;
    static AP_CR3: u8;
    static AP_STACK: u8;
    static AP_ENTRY: u8;
    static AP_ARG: u8;
    static AP_CLAIM: u8;
}

/// Offset of a trampoline label from its start.
fn off(label: &u8) -> usize {
    // SAFETY: both are symbols in the same section.
    label as *const u8 as usize - unsafe { &AP_START as *const u8 as usize }
}

static STARTED: AtomicBool = AtomicBool::new(false);
/// The starting AP's TSC as it reports in, and how long its timer self-test took (us, MAX: never fired).
static AP_TSC: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static TIMER_US: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
static ONLINE: AtomicU32 = AtomicU32::new(1);
static IPIS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
#[cfg(feature = "audit-test")]
static AUDIT_SHOOTDOWN_IPI: AtomicU32 = AtomicU32::new(u32::MAX);

extern "sysv64" fn ap_main(index: u64) -> ! {
    let apic_id = cpu::cpuid(1, 0).1 >> 24;
    cpu::init_cpu(index as u32, apic_id);
    apic::init_local();
    assert_eq!(apic::id(), apic_id);
    crate::sched::init_cpu();
    TIMER_US.store(apic::timer_selftest().unwrap_or(u64::MAX), Ordering::Relaxed);
    ONLINE.fetch_add(1, Ordering::AcqRel);
    AP_TSC.store(cpu::rdtsc(), Ordering::Release);
    STARTED.store(true, Ordering::Release);
    crate::sched::idle()
}

/// CPUs up so far (indices 0..online).
pub fn online() -> u32 {
    ONLINE.load(Ordering::Acquire)
}

pub fn ipi_received() {
    #[cfg(feature = "audit-test")]
    if AUDIT_SHOOTDOWN_IPI.compare_exchange(cpu::index(), u32::MAX, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        // Deliberately withhold the IPI acknowledgement until the BSP handles
        // this TLB request. Its interrupt-disabled IPI wait must cooperate.
        crate::paging::shootdown(1);
    }
    IPIS[cpu::index() as usize].fetch_add(1, Ordering::AcqRel);
}

#[cfg(feature = "audit-test")]
pub fn audit_ipi_shootdown() {
    if online() < 2 { return; }
    assert_eq!(cpu::index(), 0);
    assert!(!x86_64::instructions::interrupts::are_enabled());
    AUDIT_SHOOTDOWN_IPI.store(online() - 1, Ordering::Release);
    ipi_check();
    assert_eq!(AUDIT_SHOOTDOWN_IPI.load(Ordering::Acquire), u32::MAX);
    assert!(!cpu::this().sched.flush_pending.load(Ordering::Acquire));
    println!("smp: interrupt-disabled IPI wait serviced AP TLB shootdown");
}

/// Audit builds give the first AP no time on its first try, so that its slot is retired (or claimed late) and the
/// retry starts it.
fn audit_late_start(index: u32, try_: u32) -> bool {
    cfg!(feature = "audit-test") && index == 1 && try_ == 0
}

/// Starts every enabled CPU in the MADT, one at a time. Returns the number online, the BSP included.
pub fn start_aps(info: &BootInfo, acpi: &Acpi) -> u32 {
    let page = info.trampoline;
    assert!(page < 0x10_0000 && page & 0xfff == 0 && info.pml4 < 1 << 32);
    // SAFETY: the loader's trampoline page (identity-mapped) and the trampoline image in .rodata.
    unsafe {
        let len = &AP_END as *const u8 as usize - &AP_START as *const u8 as usize;
        assert!(len <= 4096);
        core::ptr::copy_nonoverlapping(&AP_START as *const u8, (DIRECT_MAP + page) as *mut u8, len);
        let at = |label: &u8| (DIRECT_MAP + page + off(label) as u64) as *mut u8;
        // Linear addresses: the far jump's target and the GDT's base.
        (at(&AP_JUMP) as *mut u32).write_unaligned((page as usize + off(&AP_LONG)) as u32);
        (at(&AP_GDTR).add(2) as *mut u32).write_unaligned((page as usize + off(&AP_GDT)) as u32);
        (at(&AP_CR3) as *mut u64).write(info.pml4);
        (at(&AP_ENTRY) as *mut u64).write(ap_main as *const () as u64);
    }
    let set = |label: &u8, v: u64| unsafe { ((DIRECT_MAP + page + off(label) as u64) as *mut u64).write_volatile(v) };
    // SAFETY: an aligned word in the trampoline page, shared with the starting AP.
    let claim = unsafe { core::sync::atomic::AtomicU64::from_ptr((DIRECT_MAP + page + off(&AP_CLAIM) as u64) as *mut u64) };
    let mut generation = 0u64;
    let reported = |wait_tsc: u64| {
        let deadline = cpu::rdtsc() + wait_tsc;
        while cpu::rdtsc() < deadline {
            if STARTED.load(Ordering::Acquire) {
                return true;
            }
            core::hint::spin_loop();
        }
        STARTED.load(Ordering::Acquire)
    };

    // Match Linux's no-delay rule for AMD family >= 0xf. Deck control images
    // differing only in this delay brought up 8/8 CPUs at 0 us and 1/8 at 10 ms:
    // results/continuing-work-20261107/DECK-CPU-STARTUP.md
    let features = cpu::Features::detect();
    let legacy_init_delay = features.vendor != *b"AuthenticAMD" || features.family < 0xf;
    let bsp = apic::id();
    let madt = Madt::parse(&acpi.madt).unwrap();
    let mut index = 1u32;
    let t0 = cpu::rdtsc();
    for apic_id in madt.cpus().filter(|&id| id != bsp) {
        if index as usize >= MAX_CPUS {
            println!("smp: more than {MAX_CPUS} cpus, ignoring the rest");
            break;
        }
        let mut up = false;
        // A retired slot gets one more try with a fresh one.
        for try_ in 0..2 {
            let stack = mem::alloc_stack(AP_STACK_PAGES);
            generation += 1;
            let slot = generation << 32 | index as u64;
            set(unsafe { &AP_STACK }, stack + (AP_STACK_PAGES * 4096) as u64);
            claim.store(slot, Ordering::Release);
            set(unsafe { &AP_ARG }, slot);
            STARTED.store(false, Ordering::Release);
            apic::send_ipi(apic_id, apic::ICR_INIT);
            if legacy_init_delay { time::delay_us(10_000); }
            for _ in 0..2 {
                apic::send_ipi(apic_id, apic::ICR_STARTUP | page >> 12);
                // Up to 500 ms per STARTUP (an AP takes microseconds; QEMU's TCG longer).
                let wait = if audit_late_start(index, try_) { 0 } else { time::tick_hz() / 2 };
                if reported(wait) {
                    up = true;
                    break;
                }
            }
            if up {
                break;
            }
            if claim.compare_exchange(slot, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                // Retired: the AP can no longer claim this slot or a later one. Stop it too.
                apic::send_ipi(apic_id, apic::ICR_INIT);
                mem::free_stack(stack, AP_STACK_PAGES);
                println!("smp: cpu with apic id {apic_id} did not start (try {})", try_ + 1);
                continue;
            }
            // It claimed the slot and runs on its stack: it is starting, only late.
            println!("smp: cpu with apic id {apic_id} started late (try {})", try_ + 1);
            up = reported(time::tick_hz());
            assert!(up, "smp: cpu with apic id {apic_id} claimed its slot but never reported");
            break;
        }
        if !up {
            continue;
        }
        // The AP's TSC against ours at (nearly) the same moment.
        let skew = AP_TSC.load(Ordering::Acquire) as i64 - cpu::rdtsc() as i64;
        let t = TIMER_US.load(Ordering::Relaxed);
        println!("smp: cpu {index} apic id {apic_id}: tsc {skew:+} vs cpu 0, 1 ms timer took {}", if t == u64::MAX { alloc::string::String::from("forever") } else { alloc::format!("{t} us") });
        index += 1;
    }
    let online = ONLINE.load(Ordering::Acquire);
    println!("smp: {} of {} cpus online in {:.1} ms", online, madt.cpus().count(), time::ms_since(t0));
    online
}

/// Sends a fixed IPI to every other CPU and waits for each to take it.
pub fn ipi_check() {
    let online = ONLINE.load(Ordering::Acquire) as usize;
    let before: [u32;MAX_CPUS]=core::array::from_fn(|i|IPIS[i].load(Ordering::Acquire));
    let t0 = cpu::rdtsc();
    for i in 1..online {
        apic::send_ipi(APIC_IDS[i].load(Ordering::Acquire), IPI_TEST as u64);
    }
    for i in 1..online {
        let mut n = 0;
        while IPIS[i].load(Ordering::Acquire) == before[i] {
            // An AP may need this CPU's TLB acknowledgement before it can
            // reach an interruptible boundary and take the test IPI.
            crate::paging::serve_shootdown();
            assert!(n < 100_000, "cpu{i} did not take its IPI");
            time::delay_us(1);
            n += 1;
        }
    }
    crate::paging::serve_shootdown();
    println!("smp: {} cpus took an IPI in {:.3} ms", online - 1, time::ms_since(t0));
}
