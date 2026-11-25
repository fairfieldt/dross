//! CPU half of S3. The private platform boundary requires the coordinator to
//! quiesce DMA and prepare firmware wake before its final sleep operation.
//! Contexts retain the existing PerCpu/scheduler/GDT/TSS and user address space.
use crate::{apic, cpu, mem, paging, smp, time};
use bootinfo::BootInfo;
use core::{
    arch::{asm, global_asm},
    mem::offset_of,
    ptr,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};
use dross_abi::Error;
mod fch_policy;
mod fch;
mod espi;
mod platform;
#[cfg(any(feature = "pm-s3-test", feature = "pm-platform-test"))]
pub mod qemu_test;
#[cfg(feature = "pm-platform-test")]
pub use platform::audit_no_sleep;
#[cfg(feature = "pm-platform-test")]
use platform::system_suspend;
pub use platform::{configure as configure_platform, system_suspend_wire};
pub use fch::{configuration_mmio_owned, controller_io_owned, owned_bdf as platform_owned_bdf};

const RUNNING: u32 = 0;
const REQUESTED: u32 = 1;
const PARKED: u32 = 2;
const RESTORED: u32 = 3;
const MOCK_WAKE: u32 = 4;
const CAPTURING: u32 = 5;
const MAX_MTRRS: usize = 32;
const SCRATCH_PAGES: usize = 8;
const FIXED_MTRRS: [u32; 11] = [
    0x250, 0x258, 0x259, 0x268, 0x269, 0x26a, 0x26b, 0x26c, 0x26d, 0x26e, 0x26f,
];

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Descriptor {
    limit: u16,
    base: u64,
}
#[repr(C, align(64))]
struct Context {
    rsp: u64,
    rip: u64,
    rbx: u64,
    rbp: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    cr0: u64,
    cr2: u64,
    cr3: u64,
    cr4: u64,
    cr8: u64,
    xcr0: u64,
    efer: u64,
    fs_base: u64,
    gs_base: u64,
    kernel_gs_base: u64,
    star: u64,
    lstar: u64,
    fmask: u64,
    pat: u64,
    apic_base: u64,
    tsc: u64,
    tsc_aux: u64,
    gdtr: Descriptor,
    idtr: Descriptor,
    cs: u16,
    ss: u16,
    ds: u16,
    es: u16,
    fs: u16,
    gs: u16,
    tr: u16,
    ldtr: u16,
    mtrr_cap: u64,
    mtrr_default: u64,
    mtrrs: [[u64; 2]; MAX_MTRRS],
    fixed: [u64; 11],
    amd_syscfg: u64,
    amd_top_mem: u64,
    amd_top_mem2: u64,
    debug: [u64; 6],
    xsave: u64,
    scratch_top: u64,
    percpu: u64,
    index: u32,
    has_mtrr: bool,
    has_amd_memory: bool,
    has_tsc_aux: bool,
}
static CONTEXTS: [AtomicU64; cpu::MAX_CPUS] = [const { AtomicU64::new(0) }; cpu::MAX_CPUS];
static STATES: [AtomicU32; cpu::MAX_CPUS] = [const { AtomicU32::new(RUNNING) }; cpu::MAX_CPUS];
static ACTIVE: AtomicBool = AtomicBool::new(false);
static RELEASE: AtomicBool = AtomicBool::new(false);
static TRAMPOLINE: AtomicU64 = AtomicU64::new(0);
static WAKE_PML4: AtomicU64 = AtomicU64::new(0);
static SYNC_TSC: AtomicU64 = AtomicU64::new(0);

global_asm!(include_str!("wake.S"),rsp=const offset_of!(Context,rsp),rip=const offset_of!(Context,rip),rbx=const offset_of!(Context,rbx),rbp=const offset_of!(Context,rbp),r12=const offset_of!(Context,r12),r13=const offset_of!(Context,r13),r14=const offset_of!(Context,r14),r15=const offset_of!(Context,r15),options(att_syntax));
unsafe extern "C" {
    static PM_WAKE_START: u8;
    static PM_WAKE_END: u8;
    static PM_WAKE_FAR: u8;
    static PM_WAKE_GDT: u8;
    static PM_WAKE_GDTR: u8;
    static PM_WAKE_LONG: u8;
    static PM_WAKE_CR3: u8;
    static PM_WAKE_STACK: u8;
    static PM_WAKE_CONTEXT: u8;
    static PM_WAKE_ENTRY: u8;
    static PM_WAKE_REAL_FAR: u8;
    #[cfg(feature = "pm-probe")]
    static PM_WAKE_PROBE: u8;
    static PM_AUDIT_ENTER64: u8;
    static PM_AUDIT_REAL_FAR: u8;
    static PM_AUDIT_GDTR64: u8;
    static PM_AUDIT_GDT16: u8;
    fn pm_checkpoint(
        context: *mut Context,
        callback: unsafe extern "C" fn(u64) -> u64,
        arg: u64,
    ) -> u64;
    fn pm_restore_checkpoint(context: *const Context) -> !;
}
fn context(index: usize) -> *mut Context {
    CONTEXTS[index].load(Ordering::Acquire) as *mut Context
}

/// Reserved low-memory firmware entry. The final privileged sleep operation
/// installs its BSP wake image only after the APs have parked.
pub fn wake_vector_address() -> Option<u64> {
    let page = TRAMPOLINE.load(Ordering::Acquire);
    (page != 0).then_some(page)
}
fn table(physical: u64) -> &'static mut [u64; 512] {
    unsafe { &mut *(mem::virt(physical) as *mut [u64; 512]) }
}

/// Reserve retained context/XSAVE/scratch storage and a private bootstrap page
/// table. The normal kernel/user roots keep their low identity mapping absent.
pub fn init(info: &BootInfo) {
    assert_eq!(
        TRAMPOLINE.load(Ordering::Acquire),
        0,
        "PM initialized twice"
    );
    assert!(info.trampoline < 0x10_0000 && info.trampoline % 4096 == 0);
    assert!(cpu::xsave_size() <= 4096, "PM XSAVE exceeds retained page");
    for index in 0..smp::online() as usize {
        let at = mem::alloc_zeroed(size_of::<Context>().div_ceil(4096), 4096);
        let c = unsafe { &mut *(at as *mut Context) };
        c.index = index as u32;
        c.xsave = mem::alloc_zeroed(1, 4096);
        c.scratch_top = mem::alloc_stack(SCRATCH_PAGES) + (SCRATCH_PAGES * 4096) as u64;
        CONTEXTS[index].store(at, Ordering::Release);
    }
    let low = mem::alloc_phys(4, 4096, 1u64 << 32).expect("PM bootstrap tables below 4GiB");
    unsafe {
        ptr::write_bytes(mem::virt(low) as *mut u8, 0, 4 * 4096);
    }
    table(low)[256..].copy_from_slice(&table(paging::kernel_root())[256..]);
    table(low)[0] = low + 4096 | 3;
    table(low + 4096)[0] = low + 8192 | 3;
    table(low + 8192)[0] = low + 12288 | 3;
    table(low + 12288)[(info.trampoline >> 12) as usize] = info.trampoline | 3;
    WAKE_PML4.store(low, Ordering::Release);
    TRAMPOLINE.store(info.trampoline, Ordering::Release);
    crate::println!(
        "pm: retained {} CPU contexts, wake page {:#x}, private CR3 {low:#x}",
        smp::online(),
        info.trampoline
    );
}

unsafe fn capture(c: &mut Context) {
    c.percpu = cpu::this().self_ptr;
    unsafe {
        asm!("mov {}, cr0",out(reg)c.cr0);
        asm!("mov {}, cr2",out(reg)c.cr2);
        asm!("mov {}, cr3",out(reg)c.cr3);
        asm!("mov {}, cr4",out(reg)c.cr4);
        asm!("mov {}, cr8",out(reg)c.cr8);
        asm!("sgdt [{}]",in(reg)ptr::addr_of_mut!(c.gdtr),options(nostack));
        asm!("sidt [{}]",in(reg)ptr::addr_of_mut!(c.idtr),options(nostack));
        asm!("mov {:x}, cs",out(reg)c.cs);
        asm!("mov {:x}, ss",out(reg)c.ss);
        asm!("mov {:x}, ds",out(reg)c.ds);
        asm!("mov {:x}, es",out(reg)c.es);
        asm!("mov {:x}, fs",out(reg)c.fs);
        asm!("mov {:x}, gs",out(reg)c.gs);
        asm!("str {:x}",out(reg)c.tr);
        asm!("sldt {:x}",out(reg)c.ldtr);
        let (lo, hi): (u32, u32);
        asm!("xgetbv",in("ecx")0,out("eax")lo,out("edx")hi);
        c.xcr0 = (hi as u64) << 32 | lo as u64;
        asm!("xsave64 [{}]",in(reg)c.xsave,in("eax")lo,in("edx")hi);
        asm!("mov {}, dr0",out(reg)c.debug[0]);
        asm!("mov {}, dr1",out(reg)c.debug[1]);
        asm!("mov {}, dr2",out(reg)c.debug[2]);
        asm!("mov {}, dr3",out(reg)c.debug[3]);
        asm!("mov {}, dr6",out(reg)c.debug[4]);
        asm!("mov {}, dr7",out(reg)c.debug[5]);
    }
    assert_eq!(c.cr4 & (1 << 12), 0, "PM requires four-level paging");
    for (target, msr) in [
        (&mut c.efer, 0xc0000080),
        (&mut c.fs_base, 0xc0000100),
        (&mut c.gs_base, 0xc0000101),
        (&mut c.kernel_gs_base, 0xc0000102),
        (&mut c.star, 0xc0000081),
        (&mut c.lstar, 0xc0000082),
        (&mut c.fmask, 0xc0000084),
        (&mut c.pat, 0x277),
        (&mut c.apic_base, 0x1b),
    ] {
        *target = cpu::rdmsr(msr);
    }
    c.has_mtrr = cpu::cpuid(1, 0).3 & (1 << 12) != 0;
    if c.has_mtrr {
        c.mtrr_cap = cpu::rdmsr(0xfe);
        c.mtrr_default = cpu::rdmsr(0x2ff);
        let count = (c.mtrr_cap & 255) as usize;
        assert!(count <= MAX_MTRRS);
        for index in 0..count {
            c.mtrrs[index] = [
                cpu::rdmsr(0x200 + index as u32 * 2),
                cpu::rdmsr(0x201 + index as u32 * 2),
            ];
        }
        if c.mtrr_cap & (1 << 8) != 0 {
            for (value, msr) in c.fixed.iter_mut().zip(FIXED_MTRRS) {
                *value = cpu::rdmsr(msr);
            }
        }
    }
    let features = cpu::Features::detect();
    c.has_amd_memory =
        features.vendor == *b"AuthenticAMD" && !features.hypervisor && features.family >= 0x10;
    if c.has_amd_memory {
        c.amd_syscfg = cpu::rdmsr(0xc0010010);
        c.amd_top_mem = cpu::rdmsr(0xc001001a);
        c.amd_top_mem2 = cpu::rdmsr(0xc001001d);
    }
    c.has_tsc_aux = cpu::cpuid(0x80000001, 0).3 & (1 << 27) != 0;
    if c.has_tsc_aux {
        c.tsc_aux = cpu::rdmsr(0xc0000103);
    }
    c.tsc = cpu::rdtsc();
}

/// PM IPIs received in kernel copy/allocator windows are deferred. An explicit
/// idle-loop safe point handles idle CPUs; repeated IPIs catch user return.
pub fn park_ipi(from_user: bool) {
    if from_user {
        idle_safe_point();
    }
}
/// Other CPUs are parked, or being parked, for a sleep state: they spin with interrupts off on purpose, which
/// `watch::check` must not report as a lockup.
pub fn cpus_parked() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub fn idle_safe_point() {
    let index = cpu::index() as usize;
    if index == 0
        || STATES[index]
            .compare_exchange(REQUESTED, CAPTURING, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return;
    }
    let c = context(index);
    if c.is_null() {
        return;
    }
    unsafe {
        capture(&mut *c);
    }
    let resumed = unsafe { pm_checkpoint(c, ap_wait, index as u64) };
    if resumed != 0 {
        STATES[index].store(RESTORED, Ordering::Release);
        while !RELEASE.load(Ordering::Acquire) {
            paging::serve_shootdown();
            core::hint::spin_loop();
        }
    }
    unsafe {
        let mask = (*c).xcr0;
        asm!("xrstor64 [{}]",in(reg)(*c).xsave,in("eax")mask as u32,in("edx")(mask>>32) as u32);
    }
    STATES[index].store(RUNNING, Ordering::Release);
    apic::timer_arm(cpu::rdtsc() + time::tick_hz() / 1000);
}
unsafe extern "C" fn ap_wait(index: u64) -> u64 {
    apic::timer_disarm();
    // This AP's checkpoint/XSAVE and retained scheduler state must reach DRAM
    // before S3 can remove its caches. A later BSP WBINVD does not substitute
    // for flushing dirty data owned by every parked processor. Publish PARKED
    // only after this barrier; final BSP cache flush covers its wake image.
    unsafe {
        asm!("wbinvd", options(nostack));
    }
    STATES[index as usize].store(PARKED, Ordering::Release);
    while ACTIVE.load(Ordering::Acquire) {
        if STATES[index as usize].load(Ordering::Acquire) == MOCK_WAKE {
            unsafe {
                restore_entry(context(index as usize));
            }
        }
        // Retained kernel mapping maintenance must not wait for a parked CPU
        // to re-enable interrupts. This flush takes no locks or allocations.
        paging::serve_shootdown();
        core::hint::spin_loop();
    }
    0
}

pub fn park_aps(deadline_ns: u64) -> Result<(), Error> {
    if cpu::index() != 0 || TRAMPOLINE.load(Ordering::Acquire) == 0 {
        return Err(Error::InvalidArgs);
    }
    if ACTIVE.swap(true, Ordering::AcqRel) {
        return Err(Error::Busy);
    }
    RELEASE.store(false, Ordering::Release);
    let count = smp::online() as usize;
    for state in &STATES[1..count] {
        state.store(REQUESTED, Ordering::Release);
    }
    loop {
        let mut all = true;
        for index in 1..count {
            if STATES[index].load(Ordering::Acquire) != PARKED {
                all = false;
                apic::send_ipi(
                    cpu::APIC_IDS[index].load(Ordering::Acquire),
                    crate::interrupts::PM_PARK as u64,
                );
            }
        }
        if all {
            return Ok(());
        }
        paging::serve_shootdown();
        if time::now_ns() >= deadline_ns {
            if let Err(error) = abort_park() {
                platform::fail_stop("AP park timeout rollback", error);
            }
            return Err(Error::TimedOut);
        }
        time::delay_us(100);
    }
}
pub fn abort_park() -> Result<(), Error> {
    ACTIVE.store(false, Ordering::Release);
    RELEASE.store(true, Ordering::Release);
    for state in STATES.iter().take(smp::online() as usize).skip(1) {
        let _ = state.compare_exchange(REQUESTED, RUNNING, Ordering::AcqRel, Ordering::Acquire);
    }
    let deadline = time::now_ns() + 1_000_000_000;
    while STATES[1..smp::online() as usize]
        .iter()
        .any(|state| state.load(Ordering::Acquire) != RUNNING)
    {
        paging::serve_shootdown();
        if time::now_ns() >= deadline {
            return Err(Error::TimedOut);
        }
        core::hint::spin_loop();
    }
    Ok(())
}

fn wake_offset(label: *const u8) -> u64 {
    label as u64 - ptr::addr_of!(PM_WAKE_START) as u64
}
fn install_wake(index: usize) {
    let page = TRAMPOLINE.load(Ordering::Acquire);
    let c = context(index);
    unsafe {
        let length = ptr::addr_of!(PM_WAKE_END) as usize - ptr::addr_of!(PM_WAKE_START) as usize;
        assert!(length <= 4096);
        ptr::copy_nonoverlapping(
            ptr::addr_of!(PM_WAKE_START),
            (mem::virt(page)) as *mut u8,
            length,
        );
        let write64 = |label: *const u8, value: u64| {
            ((mem::virt(page) + wake_offset(label)) as *mut u64).write_unaligned(value);
        };
        ((mem::virt(page) + wake_offset(ptr::addr_of!(PM_WAKE_FAR))) as *mut u32)
            .write_unaligned((page + wake_offset(ptr::addr_of!(PM_WAKE_LONG))) as u32);
        ((mem::virt(page) + wake_offset(ptr::addr_of!(PM_WAKE_REAL_FAR)) + 2) as *mut u16)
            .write_unaligned((page >> 4) as u16);
        ((mem::virt(page) + wake_offset(ptr::addr_of!(PM_AUDIT_REAL_FAR)) + 2) as *mut u16)
            .write_unaligned((page >> 4) as u16);
        ((mem::virt(page) + wake_offset(ptr::addr_of!(PM_WAKE_GDTR)) + 2) as *mut u32)
            .write_unaligned((page + wake_offset(ptr::addr_of!(PM_WAKE_GDT))) as u32);
        let code16 = 0x00009a000000ffffu64
            | ((page & 0xffff) << 16)
            | (((page >> 16) & 255) << 32)
            | (((page >> 24) & 255) << 56);
        write64(ptr::addr_of!(PM_AUDIT_GDT16), code16);
        ((mem::virt(page) + wake_offset(ptr::addr_of!(PM_AUDIT_GDTR64)) + 2) as *mut u64)
            .write_unaligned(page + wake_offset(ptr::addr_of!(PM_WAKE_GDT)));
        write64(
            ptr::addr_of!(PM_WAKE_CR3),
            WAKE_PML4.load(Ordering::Acquire),
        );
        write64(ptr::addr_of!(PM_WAKE_STACK), (*c).scratch_top);
        write64(ptr::addr_of!(PM_WAKE_CONTEXT), c as u64);
        #[cfg(feature = "pm-probe")]
        write64(ptr::addr_of!(PM_WAKE_PROBE), if index == 0 { 0x60 } else { 0 });
        write64(
            ptr::addr_of!(PM_WAKE_ENTRY),
            restore_entry as *const () as u64,
        );
    }
}
/// Called only after APs are parked; the shared reserved AP trampoline page is
/// now exclusively the firmware waking vector until AP restart completes.
pub fn prepare_wake_vector() -> Result<u64, Error> {
    if cpu::index() != 0
        || !ACTIVE.load(Ordering::Acquire)
        || STATES[1..smp::online() as usize]
            .iter()
            .any(|s| s.load(Ordering::Acquire) != PARKED)
    {
        return Err(Error::Busy);
    }
    install_wake(0);
    Ok(TRAMPOLINE.load(Ordering::Acquire))
}

/// Callback must perform only the coordinator's final interrupt-disabled
/// sleep entry, or return 0 on failure. A real resume returns 1 to the caller.
/// # Safety
/// DMA must be quiesced, firmware/wake/watchdog prepared, all APs parked, and
/// the caller must remain on this retained BSP kernel stack until resume.
pub unsafe fn checkpoint_bsp(
    callback: unsafe extern "C" fn(u64) -> u64,
    arg: u64,
) -> Result<bool, Error> {
    if cpu::index() != 0
        || !ACTIVE.load(Ordering::Acquire)
        || x86_64::instructions::interrupts::are_enabled()
        || STATES[1..smp::online() as usize]
            .iter()
            .any(|state| state.load(Ordering::Acquire) != PARKED)
    {
        return Err(Error::Busy);
    }
    let c = context(0);
    unsafe {
        capture(&mut *c);
    }
    let resumed = unsafe { pm_checkpoint(c, callback, arg) } != 0;
    apic::timer_arm(cpu::rdtsc() + time::tick_hz() / 1000);
    Ok(resumed)
}

unsafe extern "C" fn restore_entry(c: *mut Context) -> ! {
    unsafe {
        #[cfg(feature = "pm-probe")]
        if (*c).index == 0 {
            probe_mark(0x61);
        }
        restore_arch(&*c);
        pm_restore_checkpoint(c)
    }
}
/// Development record of how far a sleep or wake got, for when the machine resets
/// or the network is down: the last stage in CMOS bank 2 byte 0xfe, recent stages in a
/// ring of bytes seen to stay zero across boots on the LCD Deck, its count at 0xf8.
#[cfg(feature = "pm-probe")]
pub fn probe_mark(code: u8) {
    const RING: [u8; 15] = [
        0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf7, 0xe0, 0xe2, 0xe3, 0xe4, 0xeb, 0xec, 0xee, 0xdc,
    ];
    static NEXT: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);
    let cell = |at: u8, value: u8| unsafe {
        asm!("out dx, al", in("dx") 0x72u16, in("al") at, options(nostack));
        asm!("out dx, al", in("dx") 0x73u16, in("al") value, options(nostack));
    };
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    cell(0xfe, code);
    cell(RING[n as usize % RING.len()], code);
    cell(0xf8, n.wrapping_add(1));
}
/// Turn coordinator stage and failure log lines into marks: the network that
/// would carry the log is down for most of a transition.
#[cfg(feature = "pm-probe")]
pub fn probe_log(args: core::fmt::Arguments) {
    use core::fmt::Write;
    const STAGES: [&str; 22] = [
        "WindowPause", "TouchPause", "GpuSuspend", "Usb0Suspend", "Usb1Suspend", "PciFreeze",
        "AcpiPrepare", "AcpiArm", "KernelPreflight", "KernelEnter", "PciRestore", "PciThaw",
        "GpuResume", "Usb0Resume", "Usb1Resume", "AcpiAbort", "AcpiWake", "TouchResume",
        "WindowResume", "WifiPause", "WifiResume", "PciCancelRestore",
    ];
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    struct Line {
        bytes: [u8; 200],
        len: usize,
    }
    impl Write for Line {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let take = s.len().min(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + take].copy_from_slice(&s.as_bytes()[..take]);
            self.len += take;
            Ok(())
        }
    }
    let mut line = Line { bytes: [0; 200], len: 0 };
    let _ = line.write_fmt(args);
    let Ok(text) = core::str::from_utf8(&line.bytes[..line.len]) else { return };
    let coordinator = text.contains("system-pmcheck:") || text.contains("powerd: s3 ");
    if coordinator && text.contains("begin ") {
        ACTIVE.store(true, Ordering::Relaxed);
    }
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    if coordinator {
        let stage = STAGES.iter().position(|stage| text.contains(stage));
        let base = if text.contains("completed") { 0xc0 } else { 0x80 };
        probe_mark(stage.map_or(0x7e, |index| base | index as u8));
    } else if text.contains("panic") || text.contains("failed") || text.contains("refus") {
        probe_mark(0x7c);
    }
}
unsafe fn restore_arch(c: &Context) {
    unsafe {
        // Start with caches disabled and global translations flushed while
        // restoring memory types. All other CPUs remain parked/reset.
        asm!("mov cr4, {}",in(reg)c.cr4&!(1<<7));
        asm!("mov cr3, {}",in(reg)c.cr3);
        asm!("mov cr2, {}",in(reg)c.cr2);
        cpu::wrmsr(0xc0000080, c.efer);
        asm!("mov cr0, {}",in(reg)(c.cr0|1<<30)&!(1<<29));
        asm!("wbinvd");
        if c.has_mtrr {
            cpu::wrmsr(0x2ff, c.mtrr_default & !(1 << 11));
            if c.has_amd_memory {
                // MtrrFixDramModEn stays clear. The fixed MTRRs were captured without it,
                // so their RdMem and WrMem bits read as 0; writing them back with it set
                // sends this CPU's low 1 MiB to MMIO, where BSP writes never reach the
                // DRAM an AP starts from (results/deck-20261105-power/probe-g, probe-h).
                cpu::wrmsr(0xc0010010, c.amd_syscfg & !(1 << 19));
                cpu::wrmsr(0xc001001a, c.amd_top_mem);
                cpu::wrmsr(0xc001001d, c.amd_top_mem2);
            }
            for index in 0..(c.mtrr_cap & 255) as usize {
                cpu::wrmsr(0x201 + index as u32 * 2, 0);
                cpu::wrmsr(0x200 + index as u32 * 2, c.mtrrs[index][0]);
                cpu::wrmsr(0x201 + index as u32 * 2, c.mtrrs[index][1]);
            }
            if c.mtrr_cap & (1 << 8) != 0 {
                for (msr, value) in FIXED_MTRRS.into_iter().zip(c.fixed) {
                    cpu::wrmsr(msr, value);
                }
            }
            if c.has_amd_memory {
                cpu::wrmsr(0xc0010010, c.amd_syscfg);
            }
            cpu::wrmsr(0x2ff, c.mtrr_default);
        }
        cpu::wrmsr(0x277, c.pat);
        asm!("wbinvd");
        asm!("mov cr3, {}",in(reg)c.cr3);
        asm!("mov cr4, {}",in(reg)c.cr4);
        asm!("mov cr0, {}",in(reg)c.cr0);
        asm!("lgdt [{}]",in(reg)ptr::addr_of!(c.gdtr),options(nostack));
        asm!("push {selector}","lea {target}, [rip + 2f]","push {target}","retfq","2:",selector=in(reg)c.cs as u64,target=lateout(reg)_,options(preserves_flags));
        asm!("mov ds, {0:x}","mov es, {1:x}","mov ss, {2:x}","mov fs, {3:x}","mov gs, {4:x}",in(reg)c.ds,in(reg)c.es,in(reg)c.ss,in(reg)c.fs,in(reg)c.gs,options(nostack));
        cpu::wrmsr(0xc0000100, c.fs_base);
        cpu::wrmsr(0xc0000101, c.gs_base);
        cpu::wrmsr(0xc0000102, c.kernel_gs_base);
        let tss = (c.gdtr.base + (c.tr as u64 & !7)) as *mut u64;
        let descriptor = tss.read_unaligned();
        tss.write_unaligned(descriptor & !(1 << 41));
        asm!("ltr {0:x}",in(reg)c.tr,options(nostack));
        asm!("lldt {0:x}",in(reg)c.ldtr,options(nostack));
        asm!("lidt [{}]",in(reg)ptr::addr_of!(c.idtr),options(nostack));
        cpu::wrmsr(0xc0000081, c.star);
        cpu::wrmsr(0xc0000082, c.lstar);
        cpu::wrmsr(0xc0000084, c.fmask);
        asm!("xsetbv",in("ecx")0,in("eax")c.xcr0 as u32,in("edx")(c.xcr0>>32) as u32);
        asm!("xrstor64 [{}]",in(reg)c.xsave,in("eax")c.xcr0 as u32,in("edx")(c.xcr0>>32) as u32);
        asm!("mov dr0, {}",in(reg)c.debug[0]);
        asm!("mov dr1, {}",in(reg)c.debug[1]);
        asm!("mov dr2, {}",in(reg)c.debug[2]);
        asm!("mov dr3, {}",in(reg)c.debug[3]);
        asm!("mov dr6, {}",in(reg)c.debug[4]);
        asm!("mov dr7, {}",in(reg)c.debug[5]);
        if c.has_tsc_aux {
            cpu::wrmsr(0xc0000103, c.tsc_aux);
        }
        cpu::wrmsr(
            0x10,
            if c.index == 0 {
                c.tsc
            } else {
                SYNC_TSC.load(Ordering::Acquire)
            },
        );
        let current = cpu::rdmsr(0x1b);
        if current != c.apic_base {
            if current & (1 << 10) != 0 {
                cpu::wrmsr(0x1b, current & !(1 << 10 | 1 << 11));
            }
            cpu::wrmsr(0x1b, c.apic_base & !(1 << 10));
            if c.apic_base & (1 << 10) != 0 {
                cpu::wrmsr(0x1b, c.apic_base);
            }
        }
        apic::init_local();
        asm!("mov cr8, {}",in(reg)c.cr8);
    }
    assert_eq!(
        cpu::this().self_ptr,
        c.percpu,
        "PM allocated a different PerCpu"
    );
    crate::irq::resume_retirements();
}

/// Restart APs one at a time from retained checkpoints. Keep them stopped at
/// RESTORED until the coordinator has restored interrupt fabric and devices.
/// # Safety
/// Only after a real BSP wake or the early QEMU audit with no DMA devices
/// started. This resets each AP before restarting its retained continuation.
pub unsafe fn resume_aps(deadline_ns: u64) -> Result<(), Error> {
    // The I/O APICs lost their entries in the sleep: every bound line as it was (masked ones stay masked).
    crate::ioapic::restore();
    let page = TRAMPOLINE.load(Ordering::Acquire);
    for index in 1..smp::online() as usize {
        install_wake(index);
        SYNC_TSC.store(cpu::rdtsc(), Ordering::Release);
        let id = cpu::APIC_IDS[index].load(Ordering::Acquire);
        apic::send_ipi(id, apic::ICR_INIT);
        time::delay_us(10_000);
        apic::send_ipi(id, apic::ICR_STARTUP | page >> 12);
        while STATES[index].load(Ordering::Acquire) != RESTORED {
            SYNC_TSC.store(cpu::rdtsc(), Ordering::Release);
            paging::serve_shootdown();
            if time::now_ns() >= deadline_ns {
                return Err(Error::TimedOut);
            }
            core::hint::spin_loop();
        }
    }
    Ok(())
}
pub fn release_aps() {
    ACTIVE.store(false, Ordering::Release);
    RELEASE.store(true, Ordering::Release);
}
pub fn wait_for_running(deadline_ns: u64) -> Result<(), Error> {
    while STATES[1..smp::online() as usize]
        .iter()
        .any(|s| s.load(Ordering::Acquire) != RUNNING)
    {
        paging::serve_shootdown();
        if time::now_ns() >= deadline_ns {
            return Err(Error::TimedOut);
        }
        core::hint::spin_loop();
    }
    Ok(())
}

/// No S3 or device register changes: checkpoint/restore the existing CPU state
/// under QEMU, and prove the original PerCpu/scheduler identity is retained.
pub fn audit_test() {
    assert!(
        cpu::Features::detect().hypervisor,
        "PM mock wake is QEMU-only"
    );
    #[cfg(feature = "audit-test")]
    smp::audit_ipi_shootdown();
    park_aps(time::now_ns() + 2_000_000_000).expect("park APs for PM audit");
    paging::shootdown(u64::MAX >> (64 - smp::online()));
    crate::println!("pm: parked APs serviced retained mapping shootdown");
    prepare_wake_vector().expect("PM wake vector");
    unsafe extern "C" fn mock_bsp(_arg: u64) -> u64 {
        unsafe {
            restore_entry(context(0));
        }
    }
    assert_eq!(unsafe { checkpoint_bsp(mock_bsp, 0) }, Ok(true));
    for index in 1..smp::online() as usize {
        SYNC_TSC.store(cpu::rdtsc(), Ordering::Release);
        STATES[index].store(MOCK_WAKE, Ordering::Release);
        let deadline = time::now_ns() + 2_000_000_000;
        while STATES[index].load(Ordering::Acquire) != RESTORED {
            SYNC_TSC.store(cpu::rdtsc(), Ordering::Release);
            assert!(time::now_ns() < deadline, "PM mock AP restore timed out");
        }
    }
    release_aps();
    let deadline = time::now_ns() + 2_000_000_000;
    while STATES[1..smp::online() as usize]
        .iter()
        .any(|s| s.load(Ordering::Acquire) != RUNNING)
    {
        assert!(time::now_ns() < deadline);
        core::hint::spin_loop();
    }
    smp::ipi_check();
    crate::println!(
        "pm: checkpoint/mock wake preserved {} CPU contexts",
        smp::online()
    );
    // A second pass resets APs through INIT/SIPI. This executes the real-mode
    // wake image, private CR3, scratch stack and full retained-context restore.
    // It does not enter a platform sleep state or reset the BSP.
    park_aps(time::now_ns() + 2_000_000_000).expect("park APs for real-mode wake audit");
    prepare_wake_vector().expect("real-mode wake vector");
    unsafe extern "C" fn mock_bsp_real_mode(_arg: u64) -> u64 {
        let entry =
            TRAMPOLINE.load(Ordering::Acquire) + wake_offset(ptr::addr_of!(PM_AUDIT_ENTER64));
        unsafe {
            asm!("mov cr3, {root}","jmp {entry}",root=in(reg)WAKE_PML4.load(Ordering::Acquire),entry=in(reg)entry,options(noreturn));
        }
    }
    assert_eq!(unsafe { checkpoint_bsp(mock_bsp_real_mode, 0) }, Ok(true));
    crate::println!("pm: BSP real-mode wake returned to retained checkpoint");
    unsafe {
        resume_aps(time::now_ns() + 5_000_000_000).expect("real-mode retained AP resume");
    }
    release_aps();
    let deadline = time::now_ns() + 2_000_000_000;
    while STATES[1..smp::online() as usize]
        .iter()
        .any(|s| s.load(Ordering::Acquire) != RUNNING)
    {
        assert!(time::now_ns() < deadline);
        core::hint::spin_loop();
    }
    smp::ipi_check();
    crate::println!(
        "pm: real-mode wake restored {} AP contexts",
        smp::online() - 1
    );
}
