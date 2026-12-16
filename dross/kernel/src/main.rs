//! dross, the trashcan microkernel (x86-64, Mac Pro 6,1). For now: bring-up of one machine from the UEFI loader's
//! handover to all CPUs running with timers and IPIs; the plan is `dross/README.md`.
#![no_std]
#![no_main]
#[cfg(all(feature = "apple-restart-qualification", not(target_arch = "aarch64")))]
compile_error!("apple-restart-qualification requires AArch64");

extern crate alloc;

mod account;
mod census;
mod dma_noncached;
#[path = "mem/address_space.rs"]
mod address_space;
mod barrier;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/apic.rs"]
mod apic;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/sbi_timer.rs"]
mod sbi_timer;
#[cfg(target_arch = "riscv32")]
#[path = "platform/riscv32/sbi_timer.rs"]
mod sbi_timer;
#[cfg(target_arch = "riscv32")]
#[path = "arch/riscv32/atomic64.rs"]
mod atomic64;
#[cfg(target_arch = "aarch64")]
#[path = "platform/aarch64/generic_timer.rs"]
mod generic_timer;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/cpu.rs"]
mod cpu;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/cpu.rs"]
mod cpu;
#[cfg(target_arch = "riscv32")]
#[path = "arch/riscv32/cpu.rs"]
mod cpu;
#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64/cpu.rs"]
mod cpu;
#[cfg(target_arch = "x86")]
#[path = "arch/i586/cpu.rs"]
mod cpu;
mod control;
mod events;
mod fbcon;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/acpi.rs"]
mod firmware;
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[path = "platform/x86/acpi_regions.rs"]
mod firmware_regions;
mod heap;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "riscv32")]
#[path = "arch/riscv32/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "x86")]
#[path = "arch/i586/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/iommu.rs"]
mod iommu;
#[cfg(any(target_arch = "riscv64", target_arch = "riscv32", target_arch = "x86"))]
#[path = "platform/fdt/iommu.rs"]
mod iommu;
#[cfg(target_arch = "aarch64")]
#[path = "platform/aarch64/iommu.rs"]
mod iommu;
mod ipc;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/irq.rs"]
mod irq;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/ioapic.rs"]
mod ioapic;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/irq.rs"]
mod irq;
#[cfg(target_arch = "riscv32")]
#[path = "platform/riscv32/irq.rs"]
mod irq;
#[cfg(target_arch = "aarch64")]
#[path = "platform/aarch64/irq.rs"]
mod irq;
#[cfg(target_arch = "x86")]
#[path = "platform/pc/irq.rs"]
mod irq;
#[cfg(target_arch = "x86")]
#[path = "platform/pc/pit.rs"]
mod pit;
mod supervisor;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/console.rs"]
mod log;
mod log_ring;
mod trace_ring;
mod crash;
mod watch;
#[path = "mem/guarded.rs"]
mod mem;
mod memory;
mod random;
#[path = "mem/physical.rs"]
mod physical;
mod physical_dma;
mod object;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/paging.rs"]
mod paging;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/paging.rs"]
mod paging;
#[cfg(target_arch = "riscv32")]
#[path = "arch/riscv32/paging.rs"]
mod paging;
#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64/paging.rs"]
mod paging;
#[cfg(target_arch = "x86")]
#[path = "arch/i586/paging.rs"]
mod paging;
mod park;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/pm/mod.rs"]
mod pm;
mod process;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/power.rs"]
mod power;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/qemu.rs"]
mod qemu;
mod resource;
mod sched;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/smp.rs"]
mod smp;
#[cfg(not(target_arch = "x86_64"))]
#[path = "platform/fdt/smp.rs"]
mod smp;
mod syscall;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/time.rs"]
mod time;
#[cfg(any(target_arch = "riscv64", target_arch = "riscv32", target_arch = "aarch64"))]
#[path = "platform/fdt/time.rs"]
mod time;
#[cfg(target_arch = "x86")]
#[path = "platform/pc/time.rs"]
mod time;
mod timer;
mod trap;
mod arch;
mod platform;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/mod.rs"]
mod board;
#[cfg(target_arch = "riscv32")]
#[path = "platform/riscv32/mod.rs"]
mod board;
#[cfg(target_arch = "aarch64")]
#[path = "platform/aarch64/mod.rs"]
mod board;
#[cfg(target_arch = "x86")]
#[path = "platform/pc/mod.rs"]
mod board;
#[cfg(not(target_arch = "x86_64"))]
use board::{log, pm, power};

#[cfg(target_arch = "x86_64")]
use alloc::sync::Arc;
#[cfg(target_arch = "x86_64")]
use alloc::vec::Vec;
#[cfg(target_arch = "x86_64")]
use bootinfo::BootInfo;

#[cfg(target_arch = "x86_64")]
use crate::ipc::{ChannelEnd, Message};
#[cfg(target_arch = "x86_64")]
use crate::memory::Memory;
#[cfg(target_arch = "x86_64")]
use crate::object::{Entry, Object};
#[cfg(target_arch = "x86_64")]
use crate::resource::{Kind, Resource};


/// The loader calls this on its own stack, with interrupts off, on the loader's page tables.
#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.entry")]
#[cfg(target_arch = "x86_64")]
pub extern "sysv64" fn kernel_entry(info: &'static BootInfo) -> ! {
    assert_eq!(info.magic, bootinfo::MAGIC, "bad BootInfo");
    let tracing = info.modules().iter().any(|m| m.name() == "boot.trace");
    if tracing {
        unsafe { info.framebuffer.trace_marker(bootinfo::DIRECT_MAP, 4); }
    }
    let rotation = info.modules().iter()
        .find(|m| m.name() == bootinfo::splash::MODULE && m.size == 2).and_then(|m| {
            // SAFETY: the loader's module allocations are retained and already mapped.
            let property = unsafe { core::slice::from_raw_parts(mem::virt(m.phys) as *const u8, m.size as usize) };
            bootinfo::splash::Rotation::decode(property)
        });
    log::init(&info.framebuffer, rotation);
    println!("dross {}", env!("CARGO_PKG_VERSION"));
    let features = cpu::Features::detect();
    println!("cpu: {} (family {:#x} model {:#x}), {}", features.brand(), features.family, features.model, features);
    features.require();

    mem::init(&info.memory_map());
    heap::init();
    mem::record_ram(&info.memory_map());
    cpu::init_bsp();
    // The loader's stack has nothing unmapped below it. Go on, and later idle, on a guarded one like every other
    // kernel stack, where an overflow faults into the double-fault handler's own stack.
    let base = mem::alloc_stack(BOOT_STACK_PAGES);
    let stack = arch::StackBounds { limit: base, top: base + (BOOT_STACK_PAGES * 4096) as u64 };
    // SAFETY: a fresh stack of its own; nothing returns to the loader's.
    unsafe { arch::run_on_stack(core::ptr::null_mut(), stack, kernel_main, info as *const BootInfo as u64) }
}

/// Pages of the boot CPU's stack, which becomes its idle thread's.
#[cfg(target_arch = "x86_64")]
const BOOT_STACK_PAGES: usize = 16;

/// `kernel_entry` on the boot CPU's own guarded stack.
#[cfg(target_arch = "x86_64")]
extern "C" fn kernel_main(info: u64) -> ! {
    // SAFETY: the loader's BootInfo, which lives as long as the kernel.
    let info: &'static BootInfo = unsafe { &*(info as *const BootInfo) };
    let features = cpu::Features::detect();
    let acpi = firmware::Acpi::find(info);
    time::init(&acpi);
    apic::init(&acpi);
    sched::init_cpu();
    println!("apic: cpu 0: 1 ms timer took {:?} us", apic::timer_selftest());
    let cpus = smp::start_aps(info, &acpi);
    smp::ipi_check();
    paging::init_kernel_space();
    pm::init(info);
    #[cfg(feature = "audit-test")]
    if features.hypervisor {pm::audit_test();}
    #[cfg(feature="pm-s3-test")]
    pm::qemu_test::s3_test(info,&acpi);
    #[cfg(feature = "audit-test")]
    interrupts::audit_stray_vectors();
    #[cfg(feature = "audit-test")]
    paging::audit_test();
    #[cfg(feature = "audit-test")]
    { heap::audit_test(); mem::audit_test(); account::audit_test(); process::audit_prepare(); memory::audit_test(); ipc::audit_test(); sched::audit_test(); park::audit_test(); events::audit_lifetimes(); }
    #[cfg(feature = "audit-test")]
    object::audit_test();
    iommu::init(&acpi);
    // Firmware drivers (USB, network, storage) may still be doing DMA into their boot services buffers: hand those
    // pages out only once the IOMMU blocks every unattached device. Until then only conventional memory is used.
    mem::reclaim_boot_services(&info.memory_map());
    pm::configure_platform(&acpi);
    #[cfg(feature = "pm-platform-test")]
    pm::qemu_test::platform_test(info, &acpi);
    #[cfg(feature = "audit-test")]
    iommu::audit_test(&acpi);

    println!(
        "boot ok: {} cpus, {} MiB free, tsc {}.{:03} MHz, {:.1} ms since loader",
        cpus,
        mem::free_bytes() >> 20,
        time::tick_hz() / 1_000_000,
        time::tick_hz() / 1_000 % 1_000,
        time::ms_since(info.tsc_at_entry)
    );
    for t in acpi.boot_tables() {
        supervisor::unix::remember_legacy_table(t.header.signature, t.bytes);
    }
    start_init(info, &acpi);
    sched::idle()
}

/// Starts the `init` module with a bootstrap message: one line per handle (`@kind/name`) in handle order,
/// then `key value` lines.
#[cfg(target_arch = "x86_64")]
fn start_init(info: &BootInfo, acpi: &firmware::Acpi) {
    let Some(m) = info.modules().iter().find(|m| m.name() == "init") else {
        println!("no init module: nothing to run");
        power::off(false);
    };
    random::initialize(info.modules().iter().find(|m| m.name() == "entropy.seed").map(|m| Memory::module(m.phys, m.size)));
    let image = Arc::new(Memory::module(m.phys, m.size));
    let (mine, theirs) = ChannelEnd::pair();
    let mut text = alloc::string::String::new();
    let owners = [iommu::kernel_owned_bdf(), pm::platform_owned_bdf()];
    if owners.iter().any(Option::is_some) {
        text.push_str("kernel-owned-bdfs");
        for bdf in owners.into_iter().flatten() {
            text.push_str(&alloc::format!(" {bdf:#06x}"));
        }
        text.push('\n');
    }
    let mut handles = Vec::new();
    let mut add = |name: &str, o: Object, text: &mut alloc::string::String| {
        text.push('@');
        text.push_str(name);
        text.push('\n');
        handles.push(Entry::new(o));
    };
    // As on device-tree boots: the seed is the kernel's alone, and the epoch is in the text below.
    let given = || info.modules().iter().filter(|m| !matches!(m.name(), "init" | "entropy.seed" | "boot-epoch" | bootinfo::splash::MODULE));
    for m in given() {
        add(&alloc::format!("module/{}", m.name()), Object::Memory(Arc::new(Memory::module(m.phys, m.size))), &mut text);
    }
    for (name, kind, size) in [
        ("physical", Kind::Physical, 1u64 << 52),
        ("ioport", Kind::IoPort, 0x10000),
        // One MSI per vector a CPU has for devices.
        ("irq", Kind::Irq, (irq::LAST_VECTOR - irq::FIRST_VECTOR + 1) as u64 * smp::online() as u64),
        ("iommu", Kind::Iommu, 1),
        ("system", Kind::System, dross_abi::telemetry::SYSTEM_SLOTS),
        // Wired lines: every GSI the I/O APICs have (ioapic.rs).
        ("gsi", Kind::Gsi, ioapic::gsi_count().max(1) as u64),
    ] {
        add(&alloc::format!("resource/{name}"), Object::Resource(Arc::new(Resource::root(kind, size))), &mut text);
    }
    // Give the platform service actual firmware tables, with page-rounded
    // mappings and exact subrange metadata. Avoid exposing unrelated RAM.
    let module_handles=given().count();
    let f=info.framebuffer;
    let display_handle=usize::from(f.base!=0 && f.width!=0 && f.base%4096==0);
    let table_budget=dross_abi::MSG_HANDLES.saturating_sub(module_handles+6+display_handle);
    let firmware_maps=firmware_regions::plan(&acpi.regions).expect("invalid ACPI backing range");
    assert!(firmware_maps.len()<=table_budget,"insufficient bootstrap handles for complete ACPI firmware");
    for (i,map) in firmware_maps.iter().enumerate() {
        add(&alloc::format!("acpi/{i}"),Object::Memory(Arc::new(Memory::firmware(map.base,map.size,map.writable))),&mut text);
        text.push_str(&alloc::format!("acpi-map/{i} {:#x} {:#x} {}\n",map.base,map.size,u8::from(map.writable)));
    }
    for (i,&(phys,len,writable)) in acpi.regions.iter().enumerate() {
        let map=firmware_maps.iter().position(|m|m.contains(phys,len,writable)).expect("unmapped ACPI table");
        text.push_str(&alloc::format!("acpi-region/{i} {map} {phys:#x} {len:#x}\n"));
    }
    for table in acpi.boot_tables().filter(|table| table.checksum_ok) {
        let signature = core::str::from_utf8(&table.header.signature).unwrap();
        let physical = table.bytes.as_ptr() as u64 - bootinfo::DIRECT_MAP;
        text.push_str(&alloc::format!("acpi-table/{signature} {physical:#x} {}\n", table.bytes.len()));
    }
    println!("firmware: {} exact ACPI regions in {} memory handles",acpi.regions.len(),firmware_maps.len());
    // The firmware's framebuffer, for a display server: `display` and its geometry.
    let fb = info.framebuffer;
    if fb.base != 0 && fb.width != 0 && fb.base % 4096 == 0 {
        let format = match fb.format {
            bootinfo::PixelFormat::Rgb => "rgb",
            bootinfo::PixelFormat::Bgr => "bgr",
            bootinfo::PixelFormat::Bgr10 => "x2r10g10b10",
        };
        println!("display: {}x{} (stride {}, {format}) at {:#x}", fb.width, fb.height, fb.stride, fb.base);
        add("display", Object::Memory(Arc::new(Memory::display(fb.base, fb.size.next_multiple_of(4096)))), &mut text);
        text.push_str(&alloc::format!("display-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-format {format}\n", fb.width, fb.height, fb.stride));
    }
    text.push_str(&alloc::format!("rsdp {:#x}\ncpus {}\nhypervisor {}\nboot-epoch {}\npm-wake-vector {:#x}\n", info.rsdp, smp::online(), cpu::Features::detect().hypervisor as u8, time::set_clock(),pm::wake_vector_address().unwrap_or(0)));
    if let Some(r) = acpi.mcfg.as_ref().and_then(|t| ::acpi::mcfg::ranges(t).ok()).and_then(|mut r| r.next()) {
        text.push_str(&alloc::format!("ecam {:#x}\necam-buses {} {}\n", r.base, r.start_bus, r.end_bus));
    }
    if let Some(v) = &acpi.vfct {
        text.push_str(&alloc::format!("vfct {:#x} {}\n", v.bytes.as_ptr() as u64 - bootinfo::DIRECT_MAP, v.bytes.len()));
    }
    if let Err((e, _)) = mine.write(Message::new(text.into_bytes(), handles)) {
        panic!("init bootstrap: {e:?}");
    }
    match process::spawn("init", &image, 0, Some(Entry::new(Object::Channel(theirs)))) {
        Ok(_) => println!("init started"),
        Err(e) => panic!("init: {e:?}"),
    }
    // The kernel's end stays open so init can read the message.
    core::mem::forget(mine);
}

#[panic_handler]
fn panic(p: &core::panic::PanicInfo) -> ! {
    arch::disable_interrupts();
    #[cfg(feature = "apple-restart-qualification")]
    log::retained_emergency(format_args!("panic on cpu {}: {}", cpu::index(), p));
    #[cfg(not(feature = "apple-restart-qualification"))]
    {
        log::emergency(format_args!("panic on cpu {}: {}", cpu::index(), p));
        // Where it was, for tools/symbolize.py with this kernel's ELF.
        #[cfg(any(target_arch = "aarch64", target_arch = "riscv64", target_arch = "riscv32"))]
        crash::kernel_stack(&mut |line| log::emergency(line));
    }
    power::off(false);
}
