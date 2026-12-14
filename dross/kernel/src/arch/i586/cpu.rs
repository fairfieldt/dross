//! The machine's one CPU: its GDT, its two task state segments (the running one, with the kernel stack a trap from
//! user mode switches to and the I/O permission bitmap; and the one a double fault switches to, for its own stack),
//! the IDT, CPUID, MSRs and the x87 state.
//!
//! A 32-bit kernel runs one CPU. The machines it is for (a Transmeta Crusoe laptop, `dross/vaio/`) have one and no
//! local APIC, so nothing here starts another, and every per-CPU table has one entry.

use core::arch::asm;
use core::arch::x86::__cpuid_count;
use core::fmt;
use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

pub const MAX_CPUS: usize = 1;

pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_CODE: u16 = 0x18 | 3;
pub const USER_DATA: u16 = 0x20 | 3;
const TSS: u16 = 0x28;
/// A thread's own data segment, based at its thread pointer: GDT entry 6, where Linux has its first TLS entry, so
/// a Linux program's `set_thread_area` gets the selector it expects.
pub const USER_TLS: u16 = 0x30 | 3;
const FAULT_TSS: u16 = 0x38;

/// Pages of the stack a double fault runs on, where a kernel stack overflow is reported from.
const FAULT_STACK_PAGES: usize = 4;

pub fn cpuid(leaf: u32, sub: u32) -> (u32, u32, u32, u32) {
    let r = __cpuid_count(leaf, sub);
    (r.eax, r.ebx, r.ecx, r.edx)
}

/// A kernel instruction that may fault, while it is being tried: its address, and where to go on from if it does.
/// Zeros otherwise. The address is checked, so a fault anywhere else stays fatal.
static TRYING: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// For the exception handler: where to resume if the instruction at `eip` is the one being tried.
pub fn recover(eip: u32) -> Option<u32> {
    let tried = TRYING[0].load(Ordering::Relaxed);
    (tried != 0 && tried == eip).then(|| {
        TRYING[0].store(0, Ordering::Relaxed);
        TRYING[1].load(Ordering::Relaxed)
    })
}

/// Reads a model-specific register the CPU may not have: `None` if it refuses (a general protection fault, or an
/// invalid opcode from a CPU with none at all).
pub fn try_rdmsr(msr: u32) -> Option<u64> {
    let (lo, hi, ok): (u32, u32, u32);
    // SAFETY: reading a register changes nothing; a fault at 2 resumes at 3 (`recover`), once the IDT is loaded.
    unsafe {
        asm!(
            "movl $2f, {trying}",
            "movl $3f, {trying}+4",
            "2: rdmsr",
            "movl $1, {ok}",
            "jmp 4f",
            "3: xorl {ok}, {ok}",
            "4: movl $0, {trying}",
            trying = sym TRYING,
            ok = out(reg) ok,
            in("ecx") msr,
            out("eax") lo,
            out("edx") hi,
            options(att_syntax, nostack),
        );
    }
    (ok != 0).then_some((hi as u64) << 32 | lo as u64)
}

/// Writes a model-specific register the CPU may not have, or may not take this value for: false if it refuses.
/// # Safety
/// The value must be one the register, if it exists, is safe to hold.
pub unsafe fn try_wrmsr(msr: u32, value: u64) -> bool {
    let ok: u32;
    // SAFETY: the caller's, for the write; a fault at 2 resumes at 3 (`recover`), once the IDT is loaded.
    unsafe {
        asm!(
            "movl $2f, {trying}",
            "movl $3f, {trying}+4",
            "2: wrmsr",
            "movl $1, {ok}",
            "jmp 4f",
            "3: xorl {ok}, {ok}",
            "4: movl $0, {trying}",
            trying = sym TRYING,
            ok = out(reg) ok,
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(att_syntax, nostack),
        );
    }
    ok != 0
}

/// Whether CMPXCHG8B runs and does what it should, whatever CPUID says of it.
pub fn works_cmpxchg8b() -> bool {
    let mut value = 0u64;
    let ok: u32;
    // SAFETY: an exchange on this function's own variable; a fault at 2 resumes at 3 (`recover`), once the IDT is
    // loaded.
    unsafe {
        asm!(
            "movl $2f, {trying}",
            "movl $3f, {trying}+4",
            "2: lock cmpxchg8b ({value})",
            "movl $1, {ok}",
            "jmp 4f",
            "3: xorl {ok}, {ok}",
            "4: movl $0, {trying}",
            trying = sym TRYING,
            value = in(reg) &raw mut value,
            ok = out(reg) ok,
            inout("eax") 0u32 => _,
            inout("edx") 0u32 => _,
            in("ebx") 0x1234_5678u32,
            in("ecx") 0x9abc_def0u32,
            options(att_syntax, nostack),
        );
    }
    ok != 0 && value == 0x9abc_def0_1234_5678
}

/// Transmeta's register of the feature flags CPUID leaf 1 shows in EDX: a clear bit hides a flag the CPU has.
const TRANSMETA_FLAG_MASK: u32 = 0x8086_0004;
/// The flags a Transmeta CPU has with none hidden, once `unhide_features` has read them; 0 before, and elsewhere.
static UNHIDDEN: AtomicU32 = AtomicU32::new(0);

/// Later Transmeta documentation calls these BOOT_REVISION_ID and RECOVERY_INFO. They are not documented for the
/// TM5800, so they are observations rather than requirements: an older processor may reject either read. In the
/// later definition RECOVERY_INFO's low three bits mean recovery CMS, recovery boot code and recovery OEM table.
#[cfg(feature = "transmeta-recovery-observe")]
const TRANSMETA_BOOT_REVISION_ID: u32 = 0x8086_8074;
#[cfg(feature = "transmeta-recovery-observe")]
const TRANSMETA_RECOVERY_INFO: u32 = 0x8086_8075;

#[derive(Clone, Copy)]
pub struct MsrObservation {
    pub first: Option<u64>,
    pub second: Option<u64>,
}

#[derive(Clone, Copy)]
pub struct TransmetaRecoveryObservation {
    pub cpuid_active: bool,
    pub boot_revision: MsrObservation,
    pub recovery_info: MsrObservation,
}

/// Reads one undocumented-on-TM5800 status register twice. The IDT must already be loaded so `try_rdmsr` can turn an
/// unsupported register's general-protection fault into `None`. A disagreement is reported and not interpreted.
#[cfg(feature = "transmeta-recovery-observe")]
fn observe_transmeta_msr(name: &str, msr: u32) -> MsrObservation {
    let first = try_rdmsr(msr);
    let second = try_rdmsr(msr);
    match (first, second) {
        (None, None) => crate::println!("cpu: Transmeta {name} MSR {msr:#010x} is unsupported"),
        (Some(a), Some(b)) if a == b => {
            crate::println!("cpu: Transmeta {name} MSR {msr:#010x} reads {a:#018x} twice")
        }
        (a, b) => {
            crate::println!("cpu: Transmeta {name} MSR {msr:#010x} was not stable: {a:x?}, {b:x?}")
        }
    }
    MsrObservation { first, second }
}

/// Records every read-only recovery indication available without asking CMS to update or change boot state. CPUID's
/// recovery bit is the TM5800-documented indication. The two MSRs are a compatibility probe based on later chips;
/// their interpretation is printed only after two identical reads.
pub fn observe_transmeta_recovery() -> Option<TransmetaRecoveryObservation> {
    #[cfg(not(feature = "transmeta-recovery-observe"))]
    return None;

    #[cfg(feature = "transmeta-recovery-observe")]
    if !Features::detect().transmeta() {
        return None;
    }
    #[cfg(feature = "transmeta-recovery-observe")]
    let recovery_active = cpuid(0x8086_0001, 0).3 & 1 != 0;
    #[cfg(feature = "transmeta-recovery-observe")]
    crate::println!(
        "cpu: Transmeta CPUID recovery active {}",
        recovery_active as u8
    );
    #[cfg(feature = "transmeta-recovery-observe")]
    let boot_revision = observe_transmeta_msr("boot-revision", TRANSMETA_BOOT_REVISION_ID);
    #[cfg(feature = "transmeta-recovery-observe")]
    let recovery_info = observe_transmeta_msr("recovery-info", TRANSMETA_RECOVERY_INFO);
    #[cfg(feature = "transmeta-recovery-observe")]
    if let (Some(value), Some(repeat)) = (recovery_info.first, recovery_info.second)
        && value == repeat
    {
        crate::println!(
            "cpu: later recovery-info interpretation: CMS {}, boot code {}, OEM table {}, reserved {:#x}",
            value & 1,
            value >> 1 & 1,
            value >> 2 & 1,
            value >> 3
        );
    }
    #[cfg(feature = "transmeta-recovery-observe")]
    Some(TransmetaRecoveryObservation {
        cpuid_active: recovery_active,
        boot_revision,
        recovery_info,
    })
}

/// A Transmeta CPU's BIOS can hide feature flags from CPUID, for systems that mistook them on a vendor they didn't
/// know (CMPXCHG8B's, for one, which this kernel needs). Reads the flags once with nothing hidden and puts the
/// BIOS's mask back, so programs go on seeing what the BIOS chose, as Linux does it (arch/x86/kernel/cpu/
/// transmeta.c, `init_transmeta`). Returns the flags that were hidden. Needs the IDT: the register is tried.
pub fn unhide_features() -> u32 {
    let (.., shown) = cpuid(1, 0);
    if !Features::detect().transmeta() {
        return 0;
    }
    let Some(mask) = try_rdmsr(TRANSMETA_FLAG_MASK) else { return 0 };
    // SAFETY: every flag shown is the register's most permissive value, and the BIOS's own goes back.
    let all = unsafe {
        if !try_wrmsr(TRANSMETA_FLAG_MASK, u64::MAX) {
            return 0;
        }
        let (.., all) = cpuid(1, 0);
        try_wrmsr(TRANSMETA_FLAG_MASK, mask);
        all
    };
    UNHIDDEN.store(all, Ordering::Relaxed);
    all & !shown
}

pub fn rdtsc() -> u64 {
    // SAFETY: `Features::require` refuses a CPU without the counter.
    unsafe { core::arch::x86::_rdtsc() }
}

/// Makes the CPU reset itself: an exception with no interrupt table to deliver it becomes a double fault, which
/// can't be delivered either, and the CPU shuts down, which a PC's chipset answers with a reset.
/// # Safety
/// Ends everything, if the machine is built as PCs are; returns if not.
pub unsafe fn fault_without_handlers() {
    let empty = [0u16; 3];
    // SAFETY: the caller's.
    unsafe { asm!("lidt [{0}]", "int3", in(reg) &raw const empty, options(nostack)) };
}

/// The tried instructions resume where they should, and report what happened.
#[cfg(feature = "audit-test")]
pub fn audit_test() {
    /// Runs one instruction that must fault: true if it did, and the fault resumed after it.
    macro_rules! faults {
        ($instruction:literal) => {{
            let ok: u32;
            // SAFETY: the instruction changes nothing when it faults, as it must; a fault at 2 resumes at 3.
            unsafe {
                asm!(
                    "movl $2f, {trying}",
                    "movl $3f, {trying}+4",
                    "movl $0xfff8, %eax",
                    concat!("2: ", $instruction),
                    "movl $1, {ok}",
                    "jmp 4f",
                    "3: xorl {ok}, {ok}",
                    "4: movl $0, {trying}",
                    trying = sym TRYING,
                    ok = out(reg) ok,
                    out("eax") _,
                    options(att_syntax, nostack),
                );
            }
            ok == 0
        }};
    }
    assert!(faults!("ud2"), "an undefined instruction ran");
    // A selector far past the end of the descriptor table: a general protection fault, and GS as it was.
    assert!(faults!("movw %ax, %gs"), "a segment register took a selector outside the table");
    assert!(TRYING[0].load(Ordering::Relaxed) == 0, "a tried instruction was left armed");
    // The counter's own register, which every CPU with the counter has. (Its value isn't checked: QEMU's own CPU
    // reads it as 0, and reads a register no CPU has as 0 too, where a real CPU and KVM fault.)
    let counter = try_rdmsr(0x10).expect("the time stamp counter's register");
    assert!(works_cmpxchg8b(), "CMPXCHG8B didn't exchange");
    crate::println!(
        "cpu: tried instructions recover; the counter's register reads {counter:#x} at {:#x}, one no CPU has {:x?}",
        rdtsc(),
        try_rdmsr(0x7fff_fff0)
    );
}

pub fn halt_forever() -> ! {
    loop {
        // SAFETY: stops this CPU until the next interrupt, which stays masked.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// # Safety
/// The port must be one the kernel owns.
pub unsafe fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags)) };
}
/// # Safety
/// As `outb`; reading must have no effect the caller doesn't want.
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags)) };
    value
}
/// # Safety
/// As `outb`.
pub unsafe fn outl(port: u16, value: u32) {
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags)) };
}
/// # Safety
/// As `outb`.
pub unsafe fn outw(port: u16, value: u16) {
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags)) };
}
/// # Safety
/// As `inb`.
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags)) };
    value
}

#[derive(Clone, Copy)]
pub struct Features {
    pub vendor: [u8; 12],
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub fpu: bool,
    pub pse: bool,
    pub tsc: bool,
    pub msr: bool,
    pub cx8: bool,
    pub apic: bool,
    pub sep: bool,
    pub pge: bool,
    pub cmov: bool,
    pub mmx: bool,
    pub fxsr: bool,
    pub sse: bool,
    pub sse2: bool,
    pub hypervisor: bool,
    /// Transmeta's own leaves (0x8086_0000 and up): LongRun and its table interface.
    pub longrun: bool,
}

impl Features {
    pub fn detect() -> Self {
        let (max, b, c, d) = cpuid(0, 0);
        let mut vendor = [0; 12];
        vendor[0..4].copy_from_slice(&b.to_le_bytes());
        vendor[4..8].copy_from_slice(&d.to_le_bytes());
        vendor[8..12].copy_from_slice(&c.to_le_bytes());
        let (a1, _, c1, d1) = if max >= 1 { cpuid(1, 0) } else { (0, 0, 0, 0) };
        let d1 = d1 | UNHIDDEN.load(Ordering::Relaxed);
        let family = (a1 >> 8 & 0xf) + if a1 >> 8 & 0xf == 0xf { a1 >> 20 & 0xff } else { 0 };
        let model = (a1 >> 4 & 0xf) | if family >= 6 { (a1 >> 16 & 0xf) << 4 } else { 0 };
        let (transmeta_max, ..) = cpuid(0x8086_0000, 0);
        let longrun = transmeta_max & 0xffff_0000 == 0x8086_0000
            && transmeta_max >= 0x8086_0001
            && cpuid(0x8086_0001, 0).3 & 1 << 1 != 0;
        Features {
            vendor,
            family,
            model,
            stepping: a1 & 0xf,
            fpu: d1 & 1 << 0 != 0,
            pse: d1 & 1 << 3 != 0,
            tsc: d1 & 1 << 4 != 0,
            msr: d1 & 1 << 5 != 0,
            cx8: d1 & 1 << 8 != 0,
            apic: d1 & 1 << 9 != 0,
            sep: d1 & 1 << 11 != 0,
            pge: d1 & 1 << 13 != 0,
            cmov: d1 & 1 << 15 != 0,
            mmx: d1 & 1 << 23 != 0,
            fxsr: d1 & 1 << 24 != 0,
            sse: d1 & 1 << 25 != 0,
            sse2: d1 & 1 << 26 != 0,
            hypervisor: c1 & 1 << 31 != 0,
            longrun,
        }
    }

    /// What the kernel can't run without: Pentium features, all present on a Crusoe TM5800. The direct map is
    /// 4 MiB pages and time is the time stamp counter. Atomics are CMPXCHG8B: refused here where CPUID says the
    /// CPU has none, except on a vendor whose BIOS may hide the flag, where `require_atomics` settles it once the
    /// IDT is there to try the instruction with.
    pub fn require(&self) {
        assert!(self.fpu, "the kernel needs an x87 FPU");
        assert!(self.tsc, "the kernel needs the time stamp counter");
        assert!(self.pse, "the kernel needs 4 MiB pages");
        assert!(self.cx8 || self.transmeta(), "the kernel needs CMPXCHG8B");
    }

    fn transmeta(&self) -> bool {
        matches!(self.brand(), "GenuineTMx86" | "TransmetaCPU")
    }

    /// CMPXCHG8B, by its flag or, where a BIOS hides the flag and won't show it, by running it.
    pub fn require_atomics(&self) {
        if !self.cx8 {
            assert!(works_cmpxchg8b(), "the kernel needs CMPXCHG8B");
            crate::println!("cpu: CMPXCHG8B works, though CPUID doesn't say so");
        }
    }

    pub fn brand(&self) -> &str {
        core::str::from_utf8(&self.vendor).unwrap_or("?")
    }
}

impl fmt::Display for Features {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (on, name) in [
            (self.cx8, "cx8"),
            (self.pse, "pse"),
            (self.msr, "msr"),
            (self.apic, "apic"),
            (self.sep, "sep"),
            (self.pge, "pge"),
            (self.cmov, "cmov"),
            (self.mmx, "mmx"),
            (self.fxsr, "fxsr"),
            (self.sse, "sse"),
            (self.sse2, "sse2"),
            (self.longrun, "longrun"),
            (self.hypervisor, "hypervisor"),
        ] {
            write!(f, "{}{} ", if on { "+" } else { "-" }, name)?;
        }
        Ok(())
    }
}

/// A 32-bit task state segment.
#[repr(C)]
struct Tss {
    link: u32,
    esp0: u32,
    ss0: u32,
    esp1: u32,
    ss1: u32,
    esp2: u32,
    ss2: u32,
    cr3: u32,
    eip: u32,
    eflags: u32,
    eax: u32,
    ecx: u32,
    edx: u32,
    ebx: u32,
    esp: u32,
    ebp: u32,
    esi: u32,
    edi: u32,
    es: u32,
    cs: u32,
    ss: u32,
    ds: u32,
    fs: u32,
    gs: u32,
    ldt: u32,
    trap: u16,
    iomap_base: u16,
}
const _: () = assert!(size_of::<Tss>() == 104);

impl Tss {
    const fn new() -> Self {
        // SAFETY: every field is an integer, for which zero is valid.
        unsafe { core::mem::zeroed() }
    }
}

/// With the bitmap's offset past the segment's limit the CPU refuses every port to user mode, whatever the bitmap
/// holds: a process with no ports costs no 8 KiB fill.
const IOMAP_NONE: u16 = 0xffff;
const IOMAP_AT: u16 = size_of::<Tss>() as u16;

/// The CPU's block. One exists.
#[repr(C, align(4096))]
pub struct PerCpu {
    pub self_ptr: u64,
    pub index: u32,
    /// Zero: there is no APIC to give it an identity.
    pub hw_id: u32,
    pub sched: crate::sched::Cpu,
    gdt: [u64; 8],
    tss: Tss,
    /// The I/O permission bitmap, right after the TSS (one bit per port, set = denied, plus the all-ones byte the
    /// CPU reads past the end).
    iomap: [u8; 8193],
    /// The process whose ports `iomap` holds (0: none), which stays there while other processes run without it.
    iomap_owner: u64,
    fault_tss: Tss,
}
const _: () = assert!(core::mem::offset_of!(PerCpu, iomap) == core::mem::offset_of!(PerCpu, tss) + size_of::<Tss>());

static CPU: AtomicPtr<PerCpu> = AtomicPtr::new(core::ptr::null_mut());

/// The CPU's block. Only valid after `init`.
pub fn this() -> &'static mut PerCpu {
    // SAFETY: the block lives as long as the kernel, and the one CPU touches its mutable fields with interrupts off.
    unsafe { &mut *CPU.load(Ordering::Relaxed) }
}

pub fn get(index: usize) -> Option<&'static PerCpu> {
    let p = CPU.load(Ordering::Acquire);
    // SAFETY: as in `this`.
    (index == 0 && !p.is_null()).then(|| unsafe { &*p })
}

pub fn index() -> u32 {
    0
}

impl PerCpu {
    /// Where a trap from user mode puts the kernel's stack pointer.
    pub fn set_kernel_stack(&mut self, top: u64) {
        self.tss.esp0 = top as u32;
    }
    /// A kernel stack overflow reaches the double-fault task on its own stack here, so nothing records the bounds:
    /// switch_stack ignores these.
    pub fn next_stack(&mut self, kstack: crate::arch::StackBounds) -> (*mut crate::arch::StackBounds, crate::arch::StackBounds) {
        (core::ptr::null_mut(), kstack)
    }

    /// Gives user mode `owner`'s ports (None: no ports).
    pub fn load_iomap(&mut self, owner: u64, map: Option<&[u8; 8192]>) {
        let Some(map) = map else {
            self.tss.iomap_base = IOMAP_NONE;
            return;
        };
        if self.iomap_owner != owner {
            self.iomap[..8192].copy_from_slice(map);
            self.iomap_owner = owner;
        }
        self.tss.iomap_base = IOMAP_AT;
    }
    /// Forgets whose ports the bitmap holds: `owner`'s changed, or `owner` is gone and its address may be another
    /// process's next.
    pub fn forget_iomap(&mut self, owner: u64) {
        if self.iomap_owner == owner {
            self.iomap_owner = 0;
            self.tss.iomap_base = IOMAP_NONE;
        }
    }
}

/// A flat 4 GiB segment: `access` is the descriptor's access byte.
const fn flat(access: u64) -> u64 {
    0x00cf_0000_0000_ffff | access << 40
}

/// A descriptor with a base: a TSS of `limit` + 1 bytes (`access` 0x89), or a thread's data segment (0xf2, with
/// the granularity and size bits for the whole address space).
const fn based(base: u32, limit: u32, access: u64, flags: u64) -> u64 {
    let base = base as u64;
    (limit as u64 & 0xffff)
        | (base & 0xff_ffff) << 16
        | access << 40
        | (limit as u64 >> 16 & 0xf) << 48
        | flags << 52
        | (base >> 24) << 56
}

/// Bases the thread segment at `tls`. The segment register is loaded from it on every return to user mode.
pub fn set_tls_base(tls: u32) {
    this().gdt[(USER_TLS >> 3) as usize] = based(tls, 0xf_ffff, 0xf2, 0xc);
}

#[repr(C, align(8))]
struct Idt([u64; 256]);

static mut IDT: Idt = Idt([0; 256]);

unsafe extern "C" {
    static ISR_TABLE: [u32; 256];
    fn double_fault_entry();
}

/// The vector system calls come in on, as Linux programs' do (`int 0x80`).
pub const SYSCALL_VECTOR: usize = 0x80;

fn build_idt() {
    // SAFETY: written once before the CPU loads it.
    let idt = unsafe { &mut *core::ptr::addr_of_mut!(IDT) };
    for v in 0..256 {
        // SAFETY: ISR_TABLE is the stub table from build.rs.
        let handler = unsafe { ISR_TABLE[v] } as u64;
        // A present 32-bit interrupt gate: interrupts are off in every handler. Only the system call's is open to
        // user mode.
        let access: u64 = if v == SYSCALL_VECTOR { 0xee } else { 0x8e };
        idt.0[v] = (handler & 0xffff) | (KERNEL_CODE as u64) << 16 | access << 40 | (handler >> 16) << 48;
    }
    // A double fault switches tasks: the stack it happened on may be the reason for it.
    idt.0[8] = (FAULT_TSS as u64) << 16 | 0x85 << 40;
}

#[repr(C, packed)]
struct TablePointer {
    limit: u16,
    base: u32,
}

/// What a double fault's task reports: the state the CPU saved in the running task's segment.
#[unsafe(no_mangle)]
extern "C" fn double_fault() -> ! {
    let pc = this();
    let (eip, esp, cr3) = (pc.tss.eip, pc.tss.esp, pc.tss.cr3);
    let cr2: u32;
    // SAFETY: reading a control register.
    unsafe { asm!("mov {}, cr2", out(reg) cr2, options(nomem, nostack)) };
    // The page fault that couldn't be delivered left its address in CR2: just under the stack pointer when the stack
    // ran into its guard page.
    let what = if esp.wrapping_sub(cr2) < 0x2000 || cr2.wrapping_sub(esp) < 0x1000 {
        "kernel stack overflow"
    } else {
        "double fault"
    };
    crate::sched::stack_diagnostic();
    panic!("{what}: eip {eip:#x} esp {esp:#x} cr2 {cr2:#x} cr3 {cr3:#x}")
}

core::arch::global_asm!(
    r#"
.global double_fault_entry
double_fault_entry:
    call double_fault
1:  hlt
    jmp 1b
"#
);

/// GDT, task segments, IDT and the x87 state. Runs once, on the boot stack, after the heap is up.
pub fn init() {
    build_idt();
    let pages = size_of::<PerCpu>().div_ceil(4096);
    let pc = crate::mem::alloc_zeroed(pages, 4096) as *mut PerCpu;
    // SAFETY: a fresh, zeroed allocation of the right size, never freed. Zero is a valid start for every field but
    // the ones written here.
    let pc: &'static mut PerCpu = unsafe {
        core::ptr::addr_of_mut!((*pc).sched).write(crate::sched::Cpu::new());
        &mut *pc
    };
    pc.self_ptr = pc as *mut PerCpu as u64;
    pc.iomap.fill(0xff);
    pc.tss.ss0 = KERNEL_DATA as u32;
    pc.tss.iomap_base = IOMAP_NONE;
    let fault_stack = crate::mem::alloc_stack(FAULT_STACK_PAGES) + (FAULT_STACK_PAGES * 4096) as u64;
    pc.fault_tss = Tss::new();
    pc.fault_tss.esp = fault_stack as u32;
    pc.fault_tss.esp0 = fault_stack as u32;
    pc.fault_tss.ss0 = KERNEL_DATA as u32;
    pc.fault_tss.eip = double_fault_entry as *const () as u32;
    pc.fault_tss.eflags = 2;
    pc.fault_tss.cs = KERNEL_CODE as u32;
    for segment in [&mut pc.fault_tss.ss, &mut pc.fault_tss.ds, &mut pc.fault_tss.es, &mut pc.fault_tss.fs, &mut pc.fault_tss.gs] {
        *segment = KERNEL_DATA as u32;
    }
    // The boot root maps the kernel for good; `paging::init_kernel_space` keeps it as the kernel's own.
    pc.fault_tss.cr3 = crate::arch::page_root() as u32;
    pc.fault_tss.iomap_base = IOMAP_NONE;
    pc.gdt = [
        0,
        flat(0x9a),
        flat(0x92),
        flat(0xfa),
        flat(0xf2),
        based(&raw const pc.tss as u32, (size_of::<Tss>() + 8193 - 1) as u32, 0x89, 0),
        based(0, 0xf_ffff, 0xf2, 0xc),
        based(&raw const pc.fault_tss as u32, size_of::<Tss>() as u32 - 1, 0x89, 0),
    ];
    let gdt = TablePointer { limit: (size_of::<[u64; 8]>() - 1) as u16, base: &raw const pc.gdt as u32 };
    let idt = TablePointer { limit: (size_of::<Idt>() - 1) as u16, base: core::ptr::addr_of!(IDT) as u32 };
    // SAFETY: both tables live as long as the kernel and hold valid descriptors; the far return reloads CS from
    // the new GDT, and the boot loader's selectors, which name its own table, are replaced.
    unsafe {
        asm!(
            "lgdt [{gdt}]",
            "push {code}",
            "lea {tmp}, [2f]",
            "push {tmp}",
            "retf",
            "2:",
            "mov ds, {data:x}",
            "mov es, {data:x}",
            "mov ss, {data:x}",
            "mov fs, {zero:x}",
            "mov gs, {zero:x}",
            "lldt {zero:x}",
            "ltr {tss:x}",
            "lidt [{idt}]",
            gdt = in(reg) &gdt,
            idt = in(reg) &idt,
            code = const KERNEL_CODE as u32,
            tmp = out(reg) _,
            data = in(reg) KERNEL_DATA as u32,
            zero = in(reg) 0u32,
            tss = in(reg) TSS as u32,
        );
    }
    init_fpu();
    CPU.store(pc, Ordering::Release);
    crate::println!("cpu0: gdt, tss, idt loaded; x87 state by fnsave; cr0 {:#x} cr4 {:#x}", cr0(), cr4());
}

fn cr0() -> u32 {
    let v: u32;
    // SAFETY: reading a control register.
    unsafe { asm!("mov {}, cr0", out(reg) v, options(nomem, nostack)) };
    v
}
fn cr4() -> u32 {
    let v: u32;
    // SAFETY: CR4 exists on every CPU with CPUID's feature leaf (`require` saw PSE).
    unsafe { asm!("mov {}, cr4", out(reg) v, options(nomem, nostack)) };
    v
}

/// The x87 for user code: native error reporting (#MF, not the PC's IRQ 13), no emulation, and nothing left
/// pending from the boot loader. The kernel itself never touches it (its code is built soft-float), and saves and
/// restores it with FNSAVE and FRSTOR: a Crusoe has no FXSAVE, and nothing here enables SSE.
fn init_fpu() {
    const MP: u32 = 1 << 1;
    const EM: u32 = 1 << 2;
    const TS: u32 = 1 << 3;
    const NE: u32 = 1 << 5;
    // SAFETY: CR0 with the FPU on and reporting its own errors; FNINIT clears whatever state came with the boot.
    unsafe {
        asm!("mov cr0, {}", "fninit", in(reg) (cr0() | MP | NE) & !(EM | TS), options(nostack));
    }
}
