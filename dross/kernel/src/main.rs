//! dross, the trashcan microkernel (x86-64, Mac Pro 6,1). For now: bring-up of one machine from the UEFI loader's
//! handover to all CPUs running with timers and IPIs; the plan is `dross/README.md`.
#![no_std]
#![no_main]

extern crate alloc;

mod account;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/apic.rs"]
mod apic;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/apic.rs"]
mod apic;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/cpu.rs"]
mod cpu;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/cpu.rs"]
mod cpu;
mod events;
mod fbcon;
#[cfg(target_arch = "x86_64")]
mod firmware;
#[cfg(target_arch = "x86_64")]
mod firmware_regions;
mod heap;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/interrupts.rs"]
mod interrupts;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/iommu.rs"]
mod iommu;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/iommu.rs"]
mod iommu;
mod ipc;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/irq.rs"]
mod irq;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/irq.rs"]
mod irq;
#[cfg(target_arch = "x86_64")]
mod linux;
#[cfg(target_arch = "x86_64")]
mod log;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/mem.rs"]
mod mem;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/mem.rs"]
mod mem;
mod memory;
#[path = "mem/physical.rs"]
mod physical;
#[cfg(target_arch = "riscv64")]
mod physical_dma;
mod object;
#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64/paging.rs"]
mod paging;
#[cfg(target_arch = "riscv64")]
#[path = "arch/riscv64/paging.rs"]
mod paging;
mod park;
#[cfg(target_arch = "x86_64")]
mod pm;
#[cfg(any(feature = "pm-s3-test", feature = "pm-platform-test"))]
mod pm_qemu;
mod process;
#[cfg(target_arch = "x86_64")]
mod qemu;
mod resource;
mod sched;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/smp.rs"]
mod smp;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/smp.rs"]
mod smp;
mod syscall;
#[cfg(target_arch = "x86_64")]
#[path = "platform/x86/time.rs"]
mod time;
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/time.rs"]
mod time;
mod timer;
mod arch;
mod platform;
#[cfg(all(target_arch = "riscv64", feature = "unix"))]
compile_error!("RV64 currently supports native programs only");
#[cfg(target_arch = "riscv64")]
#[path = "platform/rv64/mod.rs"]
mod rv64;
#[cfg(target_arch = "riscv64")]
use rv64::{log, pm, qemu, linux};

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
    if info.modules().iter().any(|m| m.name() == "boot.trace") {
        unsafe { info.framebuffer.trace_marker(bootinfo::DIRECT_MAP, 4); }
    }
    log::init(&info.framebuffer);
    println!("dross {}", env!("CARGO_PKG_VERSION"));
    let features = cpu::Features::detect();
    println!("cpu: {} (family {:#x} model {:#x}), {}", features.brand(), features.family, features.model, features);
    features.require();

    mem::init(&info.memory_map());
    heap::init();
    mem::record_ram(&info.memory_map());
    cpu::init_bsp();
    mem::reclaim_boot_services(&info.memory_map());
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
    pm_qemu::s3_test(info,&acpi);
    #[cfg(feature = "audit-test")]
    paging::audit_test();
    #[cfg(feature = "audit-test")]
    { heap::audit_test(); mem::audit_test(); account::audit_test(); process::audit_prepare(); sched::audit_test(); park::audit_test(); linux::audit_socket_cycles(); events::audit_lifetimes(); }
    #[cfg(all(feature = "audit-test", feature = "unix"))]
    linux::unix::vfs::audit_content_cache();
    #[cfg(all(feature = "audit-test", feature = "unix"))]
    linux::unix::vfs::audit_boot_files();
    #[cfg(feature = "audit-test")]
    object::audit_test();
    iommu::init(&acpi);
    pm::configure_platform(&acpi);
    #[cfg(feature = "pm-platform-test")]
    pm_qemu::platform_test(info, &acpi);
    #[cfg(feature = "audit-test")]
    iommu::audit_test(&acpi);
    firmware::power_on_after_power_loss(&acpi);

    println!(
        "boot ok: {} cpus, {} MiB free, tsc {}.{:03} MHz, {:.1} ms since loader",
        cpus,
        mem::free_bytes() >> 20,
        time::tsc_hz() / 1_000_000,
        time::tsc_hz() / 1_000 % 1_000,
        time::ms_since(info.tsc_at_entry)
    );
    // Linux programs' files: the rootfs module and the firmware tables.
    // The kernel's own directories exist with or without an archive: a root on disk needs none.
    #[cfg(feature = "unix")]
    linux::unix::vfs::init();
    if let Some(m) = info.modules().iter().find(|m| m.name() == "rootfs.tar") {
        // SAFETY: the loader's module pages, which are never freed.
        linux::init_rootfs(unsafe { core::slice::from_raw_parts(mem::virt(m.phys) as *const u8, m.size as usize) });
    }
    for t in [&Some(acpi.madt), &acpi.hpet, &acpi.mcfg, &acpi.dmar, &acpi.ivrs, &acpi.fadt, &acpi.dsdt, &acpi.vfct].into_iter().flatten() {
        linux::publish_table(core::str::from_utf8(&t.header.signature).unwrap_or("?"), t.bytes);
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
        qemu::exit(false);
    };
    #[cfg(feature = "unix")]
    linux::unix::entropy::initialize(info.modules().iter().find(|m| m.name() == "entropy.seed").map(|m| Memory::module(m.phys, m.size)));
    let image = Memory::module(m.phys, m.size);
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
    for m in info.modules().iter().filter(|m| m.name() != "init" && m.name() != "rootfs.tar") {
        add(&alloc::format!("module/{}", m.name()), Object::Memory(Arc::new(Memory::module(m.phys, m.size))), &mut text);
    }
    for (name, kind, size) in [
        ("physical", Kind::Physical, 1u64 << 52),
        ("ioport", Kind::IoPort, 0x10000),
        ("irq", Kind::Irq, 1),
        ("iommu", Kind::Iommu, 1),
        ("system", Kind::System, 1),
    ] {
        add(&alloc::format!("resource/{name}"), Object::Resource(Arc::new(Resource::root(kind, size))), &mut text);
    }
    // Give the platform service actual firmware tables, with page-rounded
    // mappings and exact subrange metadata. Avoid exposing unrelated RAM.
    let module_handles=info.modules().iter().filter(|m|m.name()!="init" && m.name()!="rootfs.tar").count();
    let f=info.framebuffer;
    let display_handle=usize::from(f.base!=0 && f.width!=0 && f.base%4096==0);
    let table_budget=dross_abi::MSG_HANDLES.saturating_sub(module_handles+5+display_handle);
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
    println!("firmware: {} exact ACPI regions in {} memory handles",acpi.regions.len(),firmware_maps.len());
    // The firmware's framebuffer, for a display server: `display` and its geometry.
    let fb = info.framebuffer;
    if fb.base != 0 && fb.width != 0 && fb.base % 4096 == 0 {
        let format = if matches!(fb.format, bootinfo::PixelFormat::Bgr) { "bgr" } else { "rgb" };
        println!("display: {}x{} (stride {}, {format}) at {:#x}", fb.width, fb.height, fb.stride, fb.base);
        add("display", Object::Memory(Arc::new(Memory::display(fb.base, fb.size.next_multiple_of(4096)))), &mut text);
        text.push_str(&alloc::format!("display-width {}\ndisplay-height {}\ndisplay-stride {}\ndisplay-format {format}\n", fb.width, fb.height, fb.stride));
    }
    text.push_str(&alloc::format!("rsdp {:#x}\ncpus {}\nhypervisor {}\nboot-epoch {}\npm-wake-vector {:#x}\n", info.rsdp, smp::online(), cpu::Features::detect().hypervisor as u8, linux::set_clock(),pm::wake_vector_address().unwrap_or(0)));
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
    log::emergency(format_args!("panic on cpu {}: {}", cpu::index(), p));
    qemu::exit(false);
}
