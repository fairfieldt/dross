//! The boot sequence device-tree boards share, from the parsed tree to the first user process: either init from the
//! firmware's /chosen initrd range of immutable native modules, or the program built into the kernel.
use crate::{
    cpu,
    ipc::{ChannelEnd, Message},
    mem,
    memory::Memory,
    object::{Entry, Object},
    process,
    resource::{Kind, Resource},
    sched,
};
use alloc::{string::String, sync::Arc, vec::Vec};
use crate::arch::StackBounds;
use core::sync::atomic::{AtomicU32, Ordering};
use fdt::{Fdt, node::FdtNode};

/// What differs between boards once each has its console, its early page tables and the tree.
pub trait Hooks {
    /// The log's prefix.
    const NAME: &'static str;
    /// The firmware interface that starts CPUs, for the log.
    const FIRMWARE: &'static str;
    /// The process name of the program built into the kernel.
    const INIT: &'static str;
    /// Installs the kernel's own page tables, once frames can be allocated.
    fn paging(&self);
    /// Whether the kernel can run on a CPU the tree enables.
    fn usable(&self, _: &FdtNode<'_, '_>) -> bool {
        true
    }
    /// The hardware identity a CPU node's `reg` gives, as `cpu::init` records it.
    fn id(&self, reg: u64) -> u32;
    /// Asks firmware to start a CPU at the board's secondary entry, which puts its stack pointer at `start` and
    /// calls `ap` with it. The error is firmware's status.
    fn start(&self, reg: u64, start: u64) -> Result<(), i64>;
    /// Checks only this board has.
    #[cfg(feature = "audit-test")]
    fn audit(&self) {}
    /// Reports the CPUs that started and the timer.
    fn summary(&self, cpus: u32, hz: u64);
    /// The built-in program: its physical address and length.
    fn init_image(&self) -> (u64, u64);
    /// The serial port the built-in program is given: its base, interrupt and whether it's a SiFive UART.
    fn console(&self, fdt: &Fdt<'_>) -> Option<(u64, u32, bool)>;
}

/// Where the boot CPU found itself.
pub struct Boot<'a, 'b> {
    pub fdt: &'b Fdt<'a>,
    /// The tree's physical address.
    pub tree: u64,
    /// Physical memory the kernel keeps from allocation: its image and anything below it firmware may still use.
    pub image: (u64, u64),
    /// RAM must end below this.
    pub ram_limit: u64,
    /// The timer's frequency.
    pub hz: u64,
    /// The boot CPU's hardware identity.
    pub cpu: u32,
}

/// Takes firmware's private entropy out of the tree before anything else can read it, and parses what's left.
/// `address` must be a writable tree firmware handed over, which nothing else reads yet, of at most `limit` bytes.
pub unsafe fn tree(address: *mut u8, limit: usize) -> Fdt<'static> {
    let total = u32::from_be(unsafe { core::ptr::read_unaligned(address.add(4) as *const u32) }) as usize;
    assert!((40..=limit).contains(&total), "FDT size");
    let tree = unsafe { core::slice::from_raw_parts_mut(address, total) };
    let _ = bootinfo::fdt_nop::strip(tree);
    if let Some(seed) = bootinfo::fdt_seed::take(tree).ok().flatten() {
        let _ = crate::random::initialize_bytes(seed);
    }
    unsafe { Fdt::from_ptr(address) }.expect("FDT")
}

/// Pages of the boot CPU's stack, which becomes its idle thread's, and of each started CPU's.
const STACK_PAGES: usize = 16;

/// The rest of the boot CPU's work, the same on every device-tree board. Ends as its idle thread.
pub fn run<H: Hooks>(boot: Boot<'_, '_>, hooks: &H) -> ! {
    super::memory::init(boot.fdt, boot.tree, boot.image, boot.ram_limit);
    hooks.paging();
    // The image's boot stack has nothing unmapped below it. Go on, and later idle, on a guarded one like every other
    // kernel stack. This frame stays where it is, as nothing returns to it.
    let base = mem::alloc_stack(STACK_PAGES);
    let stack = StackBounds { limit: base, top: base + (STACK_PAGES * 4096) as u64 };
    let state = (boot, hooks, stack);
    // SAFETY: a fresh stack of its own. No CPU block exists yet to record it in.
    unsafe { crate::arch::run_on_stack(core::ptr::null_mut(), stack, boot_cpu::<H>, &raw const state as u64) }
}

/// `run` on the boot CPU's own guarded stack.
extern "C" fn boot_cpu<H: Hooks>(state: u64) -> ! {
    // SAFETY: `run` passed its frame's state, which stays put.
    let (boot, hooks, stack) = unsafe { &*(state as *const (Boot<'_, '_>, &H, StackBounds)) };
    let fdt = boot.fdt;
    crate::time::init(boot.hz);
    let pc = cpu::prepare(0, boot.cpu, *stack);
    cpu::enter(pc);
    cpu::publish(pc);
    sched::init_cpu();
    crate::irq::init(fdt);
    crate::irq::init_cpu();
    crate::smp::set_online(1);
    #[cfg(feature = "audit-test")]
    {
        hooks.audit();
        crate::heap::audit_test();
        crate::mem::audit_test();
        crate::paging::audit_test();
        #[cfg(all(target_arch = "aarch64", not(feature = "enchilada-indicator-check")))]
        if boot.fdt.root().model() == "linux,dummy-virt"
            && boot.fdt.find_compatible(&["simple-framebuffer"]).is_none()
        {
            crate::address_space::audit_ram_scanout();
        }
        crate::account::audit_test();
        crate::process::audit_prepare();
        crate::memory::audit_test();
        crate::sched::audit_test();
        crate::ipc::audit_collection_wait_storage();
        crate::park::audit_test();
        crate::object::audit_test();
        crate::physical_dma::audit_test();
        #[cfg(target_arch="aarch64")]
        if fdt.chosen().bootargs().is_some_and(|args| args.split(' ').any(|arg| arg=="dross.sio-empty-fixture")) {
            assert!(fdt.find_node("/").is_some_and(|node| node.compatible()
                .is_some_and(|c| c.all().any(|name| name=="linux,dummy-virt"))),
                "SIO empty custody fixture is QEMU virt only");
            crate::board::sio_admac_deny::audit_empty_custody();
        }
        if fdt.chosen().bootargs().is_some_and(|args| args.split(' ').any(|arg| arg == "dross.lockup-test")) {
            crate::watch::arm_lockup_test();
        }
        let test = fdt.chosen().bootargs().and_then(|args| {
            args.split(' ').find_map(|arg| match arg {
                "dross.overflow-test" => Some("fresh"),
                _ => arg.strip_prefix("dross.overflow-test="),
            })
        });
        if let Some(test) = test {
            overflow_test(test);
        }
        #[cfg(target_arch="aarch64")]
        if let Some(test) = fdt.chosen().bootargs().and_then(|args| args.split(' ')
            .find_map(|arg| arg.strip_prefix("dross.cutoff-fatal-test="))) {
            assert!(fdt.find_node("/").is_some_and(|node| node.compatible()
                .is_some_and(|compatible| compatible.all().any(|name| name == "linux,dummy-virt"))),
                "cutoff fatal fixture is QEMU virt only");
            crate::irq::audit_cutoff_fault(test);
        }
    }
    start_cpus(fdt, *hooks, boot.cpu, boot.hz);
    hooks.summary(crate::smp::online(), boot.hz);
    if !start(fdt) {
        start_builtin(fdt, *hooks);
    }
    sched::idle()
}

const WAITING: u32 = 0;
const CLAIMED: u32 = 1;
const READY: u32 = 2;
const ABANDONED: u32 = 3;

/// What a starting CPU finds at the top of its stack, where the boot CPU put it: its state, and the block the boot
/// CPU made for it, with its panic stack and idle thread, so that it allocates nothing itself. A CPU given up on
/// keeps its stack, so if it comes up later it reads this, sees it's too late, and stops. Until the boot CPU
/// publishes it, no other CPU can find it.
#[repr(C, align(16))]
struct Start {
    state: AtomicU32,
    cpu: u64,
}

/// Starts the other CPUs the tree enables, up to `cpu::MAX_CPUS`, one at a time. One that doesn't start within a
/// second isn't counted, and the next one takes its place.
fn start_cpus<H: Hooks>(fdt: &Fdt<'_>, hooks: &H, boot: u32, hz: u64) {
    let cpus = fdt.find_node("/cpus").expect("/cpus");
    let usable = |node: &FdtNode<'_, '_>| {
        node.name.starts_with("cpu@")
            && node.property("status").and_then(|p| p.as_str()).is_none_or(|s| s == "okay" || s == "ok")
            && hooks.usable(node)
    };
    let listed = cpus.children().filter(usable).count();
    if listed > cpu::MAX_CPUS {
        crate::println!("{}: {listed} CPUs in the device tree; starting {}", H::NAME, cpu::MAX_CPUS);
    }
    for node in cpus.children().filter(usable) {
        let Some(reg) = node.property("reg").and_then(|p| p.as_usize()).map(|reg| reg as u64) else {
            continue;
        };
        if hooks.id(reg) == boot {
            continue;
        }
        let index = crate::smp::online();
        if index as usize == cpu::MAX_CPUS {
            break;
        }
        let base = mem::alloc_stack(STACK_PAGES);
        let start = (base + (STACK_PAGES * 4096 - size_of::<Start>()) as u64) as *mut Start;
        let pc = cpu::prepare(index, hooks.id(reg), StackBounds { limit: base, top: start as u64 });
        sched::prepare_cpu(pc);
        // SAFETY: the top of a fresh stack nothing else uses yet.
        let start = unsafe {
            start.write(Start { state: AtomicU32::new(WAITING), cpu: &raw const *pc as u64 });
            &*start
        };
        if let Err(status) = hooks.start(reg, start as *const Start as u64) {
            // A phone with no console shouldn't die because one core refused.
            crate::println!("{}: CPU {reg:#x} refused to start: {} {status}", H::NAME, H::FIRMWARE);
            cpu::discard(pc);
            mem::free_stack(base, STACK_PAGES);
            continue;
        }
        let until = crate::platform::ticks().saturating_add(hz);
        while start.state.load(Ordering::Acquire) != READY && crate::platform::ticks() < until {
            core::hint::spin_loop();
        }
        // It may still come up, on the stack it keeps: whatever it reaches next, it finds this and stops.
        match start.state.swap(ABANDONED, Ordering::AcqRel) {
            READY => {}
            WAITING => {
                crate::println!("{}: CPU {reg:#x} didn't start; going on without it", H::NAME);
                // It never claimed its block, so it never will.
                cpu::discard(pc);
                continue;
            }
            _ => {
                // Its block, panic stack and idle thread stay its own: it may be using them.
                crate::println!("{}: CPU {reg:#x} didn't finish starting; going on without it", H::NAME);
                continue;
            }
        }
        cpu::publish(pc);
        crate::smp::set_online(index + 1);
    }
}

/// A started CPU, with `start` at the top of the stack it runs on. Ends as its idle thread.
pub fn ap(id: u32, start: u64) -> ! {
    // SAFETY: the boot CPU wrote it there and never frees it while this CPU may run.
    let start = unsafe { &*(start as *const Start) };
    if start.state.compare_exchange(WAITING, CLAIMED, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // Given up on: its index may be another CPU's by now.
        cpu::halt_forever();
    }
    // SAFETY: made for this CPU, and freed only if it never claims it.
    let pc = unsafe { &*(start.cpu as *const cpu::PerCpu) };
    debug_assert_eq!(pc.hw_id, id);
    cpu::enter(pc);
    sched::init_cpu();
    crate::irq::init_cpu();
    if start.state.compare_exchange(CLAIMED, READY, Ordering::AcqRel, Ordering::Acquire).is_err() {
        // Too slow: nobody knows of this CPU, and another may have its index.
        cpu::halt_forever();
    }
    sched::idle()
}

/// Starts the program built into the kernel. Its first message is the one the native execution tests read; a
/// second, named one gives platform drivers the board's devices.
fn start_builtin<H: Hooks>(fdt: &Fdt<'_>, hooks: &H) {
    // With no module bundle the seed can only have come from the tree. Without one this stops here, as on x86.
    crate::random::initialize(None);
    let (address, length) = hooks.init_image();
    assert!(length > 0, "no boot bundle or built-in init supplied");
    let image = Arc::new(Memory::module(address, length));
    let (mine, theirs) = ChannelEnd::pair();
    // Base zero tells the program there's no serial port.
    let (base, source, sifive) = hooks.console(fdt).unwrap_or((0, 0, false));
    let present = base != 0;
    let handles = alloc::vec![
        Entry::new(Object::Memory(image.clone())),
        Entry::new(Object::Resource(Arc::new(Resource::root(
            Kind::System,
            dross_abi::telemetry::SYSTEM_SLOTS,
        )))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Physical,
            base: base & !4095,
            size: if present { 4096 } else { 0 }
        }))),
        Entry::new(Object::Resource(Arc::new(Resource {
            kind: Kind::Irq,
            base: source as u64,
            size: if present { 1 } else { 0 }
        })))
    ];
    let mut descriptor = Vec::new();
    descriptor.extend_from_slice(&base.to_le_bytes());
    descriptor.extend_from_slice(&source.to_le_bytes());
    descriptor.extend_from_slice(&u32::from(sifive).to_le_bytes());
    mine.write(Message::new(descriptor, handles))
        .unwrap_or_else(|_| panic!("bootstrap"));
    mine.write(super::devices::bootstrap(fdt))
        .unwrap_or_else(|_| panic!("platform bootstrap"));
    process::spawn(H::INIT, &image, 0, Some(Entry::new(Object::Channel(theirs)))).unwrap();
    core::mem::forget(mine);
}

/// Overflows a guarded kernel stack, which must be reported as that. The boot ends there. `dross.overflow-test`
/// on the command line recurses on a fresh stack; `=boot` on the boot CPU's own; `=far` moves the stack pointer
/// past the guard page at once, as a large frame does, and stores there; `=irq` moves it 1 MiB below the stack,
/// which may be anything, and takes a timer interrupt there without touching it.
#[cfg(feature = "audit-test")]
fn overflow_test(test: &str) -> ! {
    const PAGES: usize = 4;
    /// From the top of the stack to 12 KiB under its limit: past the guard page, into the unused top of the 21-page
    /// slot below, as kernel stacks there have at most 16 pages.
    const FAR: u64 = (PAGES * 4096) as u64 + (12 << 10);
    #[inline(never)]
    extern "C" fn deeper(depth: u64) -> u64 {
        let mut frame = [depth; 16];
        core::hint::black_box(&mut frame);
        if core::hint::black_box(depth) == u64::MAX {
            return 0;
        }
        deeper(depth + 1).wrapping_add(frame[depth as usize % 16])
    }
    extern "C" fn overflow(_: u64) -> ! {
        let depth = deeper(0);
        panic!("overflow test returned from depth {depth}")
    }
    extern "C" fn far(_: u64) -> ! {
        // SAFETY: the store faults; the trap after it is in case it didn't.
        unsafe {
            #[cfg(target_arch = "riscv64")]
            core::arch::asm!("sub sp, sp, {far}", "sd zero, 0(sp)", "ebreak", far = in(reg) FAR, options(noreturn));
            #[cfg(target_arch = "riscv32")]
            core::arch::asm!("sub sp, sp, {far}", "sw zero, 0(sp)", "ebreak", far = in(reg) FAR as u32, options(noreturn));
            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("sub sp, sp, {far}", "str xzr, [sp]", "brk #0", far = in(reg) FAR, options(noreturn));
        }
    }
    const AWAY: u64 = 1 << 20;
    extern "C" fn interrupt(_: u64) -> ! {
        crate::platform::timer::arm(crate::platform::ticks());
        // SAFETY: the interrupt is taken at once, and nothing returns from it.
        unsafe {
            #[cfg(target_arch = "riscv64")]
            core::arch::asm!("sub sp, sp, {away}", "csrsi sstatus, 2", "1: wfi", "j 1b", away = in(reg) AWAY, options(noreturn));
            #[cfg(target_arch = "riscv32")]
            core::arch::asm!("sub sp, sp, {away}", "csrsi sstatus, 2", "1: wfi", "j 1b", away = in(reg) AWAY as u32, options(noreturn));
            #[cfg(target_arch = "aarch64")]
            core::arch::asm!("sub sp, sp, {away}", "msr daifclr, #3", "1: wfi", "b 1b", away = in(reg) AWAY, options(noreturn));
        }
    }
    let pc = cpu::this();
    if test == "boot" {
        crate::println!("audit: overflowing the boot CPU's stack at {:#x}", pc.stack.limit);
        overflow(0);
    }
    let entry: extern "C" fn(u64) -> ! = match test {
        "fresh" => overflow,
        "far" => far,
        "irq" => interrupt,
        _ => panic!("dross.overflow-test={test}: not fresh, boot, far or irq"),
    };
    let base = mem::alloc_stack(PAGES);
    let stack = StackBounds { limit: base, top: base + (PAGES * 4096) as u64 };
    crate::println!("audit: overflowing a {PAGES}-page kernel stack at {base:#x} ({test})");
    // SAFETY: a fresh stack of its own; nothing returns from it.
    unsafe { crate::arch::run_on_stack(&raw mut pc.stack, stack, entry, 0) }
}

/// Unpacks a deflated boot bundle into frames of its own, kept for the kernel's lifetime as the loader's range is,
/// and returns where it lies. The deflated copy stays reserved. A damaged bundle stops the boot here, saying why.
fn inflate_bundle(size: usize, stream: &[u8]) -> (usize, &'static [u8]) {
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
    (phys as usize, out)
}

/// Starts init from the module bundle. Returns false when the firmware supplied none.
fn start(fdt: &fdt::Fdt<'_>) -> bool {
    let Some(chosen) = fdt.find_node("/chosen") else {
        return false;
    };
    let (Some(start), Some(end)) = (
        chosen
            .property("linux,initrd-start")
            .and_then(|p| p.as_usize()),
        chosen
            .property("linux,initrd-end")
            .and_then(|p| p.as_usize()),
    ) else {
        return false;
    };
    assert!(
        end >= start && end - start >= 4096,
        "invalid boot bundle range"
    );
    // The firmware range was excluded from allocation before paging was enabled.
    let handed =
        unsafe { core::slice::from_raw_parts(mem::virt(start as u64) as *const u8, end - start) };
    let (start, bytes) = match boot_bundle::form(handed) {
        Ok(boot_bundle::Form::Plain) => (start, handed),
        Ok(boot_bundle::Form::Deflated { size, stream }) => inflate_bundle(size, stream),
        Err(e) => panic!("boot bundle: {e}"),
    };
    assert_eq!(&bytes[..8], b"DROSSRV1", "invalid boot bundle");
    let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    let count = usize::try_from(word(8)).expect("module count");
    assert!(
        count <= 48 && 16 + count * 80 <= 4096,
        "too many boot modules"
    );
    let mut modules = Vec::new();
    for i in 0..count {
        let at = 16 + i * 80;
        let raw_name = &bytes[at..at + 64];
        let name =
            core::str::from_utf8(&raw_name[..raw_name.iter().position(|&b| b == 0).unwrap_or(64)])
                .expect("module name");
        assert!(
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)),
            "invalid module name"
        );
        assert!(
            !modules.iter().any(|(n, _, _)| *n == name),
            "duplicate module name"
        );
        let offset = usize::try_from(word(at + 64)).expect("module offset");
        let size = usize::try_from(word(at + 72)).expect("module size");
        assert!(
            offset >= 4096
                && offset.is_multiple_of(4096)
                && size != 0
                && size
                    .checked_next_multiple_of(4096)
                    .and_then(|rounded| offset.checked_add(rounded))
                    .is_some_and(|e| e <= bytes.len()),
            "invalid module range"
        );
        modules.push((name, offset, size));
    }
    let (_, init_offset, init_size) = *modules
        .iter()
        .find(|m| m.0 == "init")
        .expect("missing init module");
    let seed = modules
        .iter()
        .find(|m| m.0 == "entropy.seed")
        .map(|&(_, offset, size)| {
            assert!(size >= 32, "short entropy seed");
            Memory::module(start as u64 + offset as u64, size as u64)
        });
    // The generic initializer keeps an earlier private firmware seed. Without
    // firmware entropy or a fresh module seed it must fail closed.
    crate::random::initialize(seed);
    let bundled_epoch = || modules
        .iter()
        .find(|m| m.0 == "boot-epoch")
        .map(|(_, off, len)| {
            core::str::from_utf8(&bytes[*off..*off + *len])
                .expect("boot epoch")
                .trim()
                .parse::<u64>()
                .expect("boot epoch")
        })
        .unwrap_or(0);
    // A reusable bundle records packaging time, not this boot's UTC. A loader
    // can supply a fresh big-endian u64 immediately before the RAM handoff.
    let (epoch, clock_source) = match chosen.property("dross,boot-epoch") {
        Some(property) => {
            let value = u64::from_be_bytes(property.value.try_into().expect("boot UTC must be u64"));
            assert!(value > 0 && value <= u64::MAX / 1_000_000_000, "invalid boot UTC");
            (value, "loader")
        }
        None => (bundled_epoch(), "bundle"),
    };
    crate::time::set_boot_epoch(epoch);
    crate::println!("boot: UTC epoch {epoch} from {clock_source}");
    let mut text = String::new();
    let mut handles = Vec::new();
    for &(name, offset, size) in modules
        .iter()
        .filter(|m| !matches!(m.0, "init" | "entropy.seed" | "boot-epoch" | boot_bundle::boot_profiles::MODULE | bootinfo::splash::MODULE))
    {
        text.push_str(&alloc::format!("@module/{name}\n"));
        handles.push(Entry::new(Object::Memory(Arc::new(Memory::module(
            start as u64 + offset as u64,
            size as u64,
        )))));
    }
    text.push_str(&alloc::format!("@resource/system\nboot-epoch {epoch}\n"));
    handles.push(Entry::new(Object::Resource(Arc::new(Resource::root(
        Kind::System,
        dross_abi::telemetry::SYSTEM_SLOTS,
    )))));
    let profiles = modules.iter()
        .find(|m| m.0 == boot_bundle::boot_profiles::MODULE)
        .map(|&(_, offset, size)| &bytes[offset..offset + size]);
    let display = chosen.property(bootinfo::splash::FDT_PROPERTY).map(|property| property.value)
        .or_else(|| modules.iter().find(|m| m.0 == bootinfo::splash::MODULE)
            .map(|&(_, offset, size)| &bytes[offset..offset + size]));
    let rotation = display.and_then(bootinfo::splash::Rotation::decode);
    #[cfg(target_arch = "aarch64")]
    if let Some(rotation) = rotation {
        crate::log::start_splash(rotation);
    }
    crate::board::boot_resources(fdt, profiles, rotation, &mut text, &mut handles);
    let (mine, theirs) = ChannelEnd::pair();
    mine.write(Message::new(text.into_bytes(), handles))
        .unwrap_or_else(|_| panic!("module bootstrap"));
    let image = Arc::new(Memory::module(start as u64 + init_offset as u64, init_size as u64));
    process::spawn("init", &image, 0, Some(Entry::new(Object::Channel(theirs))))
        .expect("start init");
    true
}
