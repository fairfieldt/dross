//! The UEFI loader: reads `\dross.elf` from the volume it was started from, loads it at its link address,
//! builds the page tables described in `bootinfo`, leaves boot services and jumps to the kernel.
//!
//! Handover pages use standard EFI LoaderData. Their allocation ranges are recorded separately and marked
//! Kernel in BootInfo; some firmware hangs in ExitBootServices with OS-defined EFI memory types.
#![no_std]
#![no_main]

extern crate alloc;

mod watchdog;
mod return_policy;
mod boot_return;
mod trace;

use bootinfo::{BootInfo, Framebuffer, Module, PixelFormat, Region, RegionMap, DIRECT_MAP, MAX_MODULES};
use alloc::vec::Vec;
use core::ops::Range;
use core::arch::asm;
use core::ptr;
use log::info;
use uefi::boot::{self, AllocateType, MemoryType};
use uefi::mem::memory_map::MemoryMap;
use uefi::prelude::*;
use uefi::proto::console::gop::{self, GraphicsOutput};
use uefi::table::cfg::ConfigTableEntry;

const PAGE: u64 = 4096;
const STACK_PAGES: usize = 16;

const PRESENT: u64 = 1;
const WRITABLE: u64 = 1 << 1;
const HUGE: u64 = 1 << 7;
const NO_EXECUTE: u64 = 1 << 63;
const UNCACHED: u64 = 1 << 3 | 1 << 4;

#[derive(Default)]
struct Pages(Vec<Range<u64>>);

impl Pages {
    /// Pages the kernel keeps, zeroed. `below` is the exclusive address limit (0: anywhere).
    fn alloc(&mut self, count: usize, below: u64) -> u64 {
        let ty = if below == 0 { AllocateType::AnyPages } else { AllocateType::MaxAddress(below - 1) };
        let p = boot::allocate_pages(ty, MemoryType::LOADER_DATA, count).expect("out of memory").as_ptr();
        // SAFETY: freshly allocated, identity-mapped by the firmware.
        unsafe { ptr::write_bytes(p, 0, count * PAGE as usize) };
        let start = p as u64;
        self.0.push(start..start + count as u64 * PAGE);
        start
    }

    fn coalesce(&mut self) {
        self.0.sort_unstable_by_key(|r| r.start);
        let mut n = 0;
        for i in 0..self.0.len() {
            if n != 0 && self.0[n - 1].end == self.0[i].start {
                self.0[n - 1].end = self.0[i].end;
            } else {
                self.0[n] = self.0[i].clone();
                n += 1;
            }
        }
        self.0.truncate(n);
    }
}

/// Page tables in pages below 4 GiB (the AP trampoline loads CR3 from 32-bit code).
struct Tables {
    pml4: u64,
}

impl Tables {
    fn table(pages: &mut Pages) -> u64 {
        pages.alloc(1, 1 << 32)
    }

    fn entry(table: u64, index: u64) -> *mut u64 {
        (table + index * 8) as *mut u64
    }

    /// The next level under `table[index]`, created if absent.
    fn next(pages: &mut Pages, table: u64, index: u64) -> u64 {
        let e = Self::entry(table, index);
        // SAFETY: page tables are identity-mapped pages this loader allocated.
        unsafe {
            if *e & PRESENT == 0 {
                *e = Self::table(pages) | PRESENT | WRITABLE;
            }
            *e & 0x000f_ffff_ffff_f000
        }
    }

    fn map_4k(&self, pages: &mut Pages, virt: u64, phys: u64, flags: u64) {
        let pdpt = Self::next(pages, self.pml4, (virt >> 39) & 511);
        let pd = Self::next(pages, pdpt, (virt >> 30) & 511);
        let pt = Self::next(pages, pd, (virt >> 21) & 511);
        // SAFETY: as in `next`.
        unsafe { *Self::entry(pt, (virt >> 12) & 511) = phys | flags | PRESENT };
    }
}

struct Elf<'a>(&'a [u8]);

struct Segment {
    vaddr: u64,
    offset: u64,
    filesz: u64,
    memsz: u64,
    flags: u32,
}

impl<'a> Elf<'a> {
    fn u16(&self, o: usize) -> u16 {
        u16::from_le_bytes(self.0[o..o + 2].try_into().unwrap())
    }
    fn u32(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.0[o..o + 4].try_into().unwrap())
    }
    fn u64(&self, o: usize) -> u64 {
        u64::from_le_bytes(self.0[o..o + 8].try_into().unwrap())
    }

    fn check(&self) {
        assert!(self.0.len() > 64 && &self.0[..4] == b"\x7fELF", "dross.elf is not ELF");
        // 64-bit, little-endian, executable, x86-64.
        assert!(self.0[4] == 2 && self.0[5] == 1 && self.u16(16) == 2 && self.u16(18) == 0x3e, "dross.elf is not an x86-64 executable");
    }

    fn entry(&self) -> u64 {
        self.u64(24)
    }

    fn loads(&self) -> impl Iterator<Item = Segment> + '_ {
        let (phoff, phentsize, phnum) = (self.u64(32) as usize, self.u16(54) as usize, self.u16(56) as usize);
        (0..phnum).map(move |i| phoff + i * phentsize).filter(|&p| self.u32(p) == 1).map(move |p| Segment {
            flags: self.u32(p + 4),
            offset: self.u64(p + 8),
            vaddr: self.u64(p + 16),
            filesz: self.u64(p + 32),
            memsz: self.u64(p + 40),
        })
    }
}

#[entry]
fn main() -> Status {
    uefi::helpers::init().unwrap();
    let mut pages = Pages::default();
    info!("dross loader: firmware {} rev {:#x}", uefi::system::firmware_vendor(), uefi::system::firmware_revision());

    #[cfg(feature = "bundle")]
    let (image, mut modules) = load_bundle(&mut pages);
    #[cfg(not(feature = "bundle"))]
    let (image, mut modules) = {
        let mut fs = uefi::fs::FileSystem::new(boot::get_image_file_system(boot::image_handle()).expect("no boot volume"));
        let image = fs.read(cstr16!("\\dross.elf")).expect("cannot read \\dross.elf");
        (image, load_modules(&mut fs, &mut pages))
    };
    let elf = Elf(&image);
    elf.check();
    let tracing = modules.iter().any(|m| m.name() == "boot.trace");
    let mut trace = trace::Trace::new(tracing);
    let (cr0, cr3, cr4): (u64, u64, u64);
    unsafe {
        asm!("mov {}, cr0", out(reg) cr0);
        asm!("mov {}, cr3", out(reg) cr3);
        asm!("mov {}, cr4", out(reg) cr4);
    }
    trace.note(format_args!("image loaded; entry {:#x}; firmware CR0 {cr0:#x} CR3 {cr3:#x} CR4 {cr4:#x}", elf.entry()));

    // The kernel image, one contiguous block from its lowest to highest page.
    let lo = elf.loads().map(|s| s.vaddr & !(PAGE - 1)).min().expect("no loadable segments");
    let hi = elf.loads().map(|s| (s.vaddr + s.memsz).next_multiple_of(PAGE)).max().unwrap();
    let kernel_pages = ((hi - lo) / PAGE) as usize;
    let kernel_phys = pages.alloc(kernel_pages, 0);
    for s in elf.loads() {
        // SAFETY: inside the block just allocated; the file range was bounds-checked by the slice.
        unsafe {
            let src = &image[s.offset as usize..(s.offset + s.filesz) as usize];
            ptr::copy_nonoverlapping(src.as_ptr(), (kernel_phys + s.vaddr - lo) as *mut u8, src.len());
        }
    }
    info!("kernel: {} KiB at {:#x}, linked at {:#x}, entry {:#x}", kernel_pages * 4, kernel_phys, lo, elf.entry());

    // Highest address in the memory map, MMIO included, rounded up to 1 GiB; at least 4 GiB so the local
    // APIC, I/O APICs, HPET and ECAM below 4 GiB are covered.
    let framebuffer = framebuffer();
    let firmware_fb_mapping = if tracing { trace::mapping(framebuffer.base) } else { None };
    let firmware_fb_identity = firmware_fb_mapping.is_some_and(|(phys, _)| phys == framebuffer.base);
    trace.note(format_args!("firmware framebuffer translation: {firmware_fb_mapping:x?}"));
    let phys_limit = {
        let mm = boot::memory_map(MemoryType::LOADER_DATA).expect("no memory map");
        mm.entries().map(|d| d.phys_start + d.page_count * PAGE).max().unwrap_or(0)
            .max(framebuffer.base.checked_add(framebuffer.size).expect("framebuffer address overflow"))
            .max(1 << 32).next_multiple_of(1 << 30)
    };

    let tables = Tables { pml4: Tables::table(&mut pages) };
    // Direct map with 2 MiB pages. Firmware MMIO descriptors can extend beyond one 512 GiB PML4 slot.
    assert!(phys_limit <= 1 << 46, "firmware physical map exceeds 64 TiB");
    for addr in (0..phys_limit).step_by(1 << 21) {
        let pdpt = Tables::next(&mut pages, tables.pml4, ((DIRECT_MAP + addr) >> 39) & 511);
        let pd = Tables::next(&mut pages, pdpt, (addr >> 30) & 511);
        // SAFETY: as in `Tables::next`.
        let fb_page = framebuffer.base < addr + (1 << 21) && addr < framebuffer.base + framebuffer.size;
        // The early console writes this device BAR before the kernel's MMIO
        // mapper exists. Never give it the direct map's normal RAM cache type.
        unsafe { *Tables::entry(pd, (addr >> 21) & 511) = addr | PRESENT | WRITABLE | HUGE | if fb_page { UNCACHED } else { 0 } };
    }
    // SAFETY: as above.
    for slot in 0..phys_limit.div_ceil(1 << 39) {
        unsafe { *Tables::entry(tables.pml4, slot) = *Tables::entry(tables.pml4, (DIRECT_MAP >> 39 & 511) + slot) };
    }
    // The kernel image at its link address, with its segments' permissions.
    for s in elf.loads() {
        let mut flags = 0;
        if s.flags & 2 != 0 {
            flags |= WRITABLE;
        }
        if s.flags & 1 == 0 {
            flags |= NO_EXECUTE;
        }
        let first = s.vaddr & !(PAGE - 1);
        for v in (first..s.vaddr + s.memsz).step_by(PAGE as usize) {
            tables.map_4k(&mut pages, v, kernel_phys + v - lo, flags);
        }
    }

    let stack = pages.alloc(STACK_PAGES, 0);
    let trampoline = pages.alloc(1, 0x10_0000);
    let info_pages = size_of::<BootInfo>().div_ceil(PAGE as usize);
    let info_phys = pages.alloc(info_pages, 0);
    pages.coalesce();

    let rsdp = uefi::system::with_config_table(|t: &[ConfigTableEntry]| {
        t.iter().find(|e| e.guid == ConfigTableEntry::ACPI2_GUID).map_or(0, |e| e.address as u64)
    });
    let watchdog = watchdog::prepare(rsdp, &modules);
    trace.note(format_args!("tables ready; pml4 {:#x}; direct map {phys_limit:#x}; framebuffer {framebuffer:?}; watchdog prepared", tables.pml4));
    if let Err(error) = boot_return::prepare(&mut modules) {
        log::error!("boot return policy rejected: {error:?}");
        return Status::ABORTED;
    }
    if let Some(w) = &watchdog {
        w.arm(|expected, counts| trace.note(format_args!("watchdog expected {expected}; after STOP/REBOOT/COUNTDOWN/RUN/RESET: {counts:?}")));
    }
    trace.note(format_args!("watchdog armed; entering ExitBootServices"));
    if tracing {
        let result = trace::stage(0);
        trace.note(format_args!("runtime checkpoint available: {result:?}"));
    }
    drop(trace);
    info!("rsdp {:#x}, framebuffer {}x{} at {:#x}, direct map up to {} GiB", rsdp, framebuffer.width, framebuffer.height, framebuffer.base, phys_limit >> 30);
    info!("leaving boot services");

    // SAFETY: nothing from boot services is used after this point.
    let mm = unsafe { boot::exit_boot_services(None) };
    if tracing { let _ = trace::stage(1); }
    if tracing && firmware_fb_identity { unsafe { framebuffer.trace_marker(0, 1); } }
    // Firmware may disable its hardware watchdog while leaving boot services.
    if let Some(w) = &watchdog { w.arm(|_, _| {}); }
    if tracing { let _ = trace::stage(2); }
    if tracing && firmware_fb_identity { unsafe { framebuffer.trace_marker(0, 2); } }

    // SAFETY: info_phys is a zeroed allocation of `info_pages` pages, identity-mapped.
    let bi = unsafe { &mut *(info_phys as *mut BootInfo) };
    bi.magic = bootinfo::MAGIC;
    bi.rsdp = rsdp;
    bi.framebuffer = framebuffer;
    bi.phys_limit = phys_limit;
    bi.kernel_phys = kernel_phys;
    bi.kernel_pages = kernel_pages as u64;
    bi.trampoline = trampoline;
    bi.module_count = modules.len() as u64;
    bi.modules[..modules.len()].copy_from_slice(&modules);
    bi.pml4 = tables.pml4;
    let mut map = RegionMap::new(&mut bi.regions);
    for d in mm.entries() {
        let r = Region { start: d.phys_start, pages: d.page_count, kind: bootinfo::classify(d.ty.0), efi_type: d.ty.0 };
        map.push(r, &pages.0).expect("handoff memory map overflow or invalid allocation");
    }
    let expected_pages: u64 = pages.0.iter().map(|r| (r.end - r.start) / PAGE).sum();
    assert_eq!(map.kernel_pages(), expected_pages, "handoff allocation missing from EFI memory map");
    bi.region_count = map.len() as u64;
    if tracing { let _ = trace::stage(3); }
    if tracing && firmware_fb_identity { unsafe { framebuffer.trace_marker(0, 3); } }

    // SAFETY: the new tables map this code (identity half), the stack and BootInfo (direct map) and the
    // kernel. NXE must be on before tables with NX bits are live.
    unsafe {
        asm!("cli");
        let (lo32, hi32): (u32, u32);
        asm!("rdmsr", in("ecx") 0xc000_0080u32, out("eax") lo32, out("edx") hi32);
        asm!("wrmsr", in("ecx") 0xc000_0080u32, in("eax") lo32 | 1 << 11, in("edx") hi32);
        let (t_lo, t_hi): (u32, u32);
        asm!("rdtsc", out("eax") t_lo, out("edx") t_hi);
        bi.tsc_at_entry = (t_hi as u64) << 32 | t_lo as u64;
        asm!(
            "mov cr3, {pml4}",
            "mov rsp, {stack}",
            "xor ebp, ebp",
            "call {entry}",
            "ud2",
            pml4 = in(reg) tables.pml4,
            stack = in(reg) DIRECT_MAP + stack + STACK_PAGES as u64 * PAGE,
            entry = in(reg) elf.entry(),
            in("rdi") DIRECT_MAP + info_phys,
            options(noreturn),
        );
    }
}

fn framebuffer() -> Framebuffer {
    let none = Framebuffer { base: 0, size: 0, width: 0, height: 0, stride: 0, format: PixelFormat::Bgr };
    let Ok(handle) = boot::get_handle_for_protocol::<GraphicsOutput>() else { return none };
    // Not exclusive: an exclusive open would take the display from the firmware console the log goes to.
    let params = boot::OpenProtocolParams { handle, agent: boot::image_handle(), controller: None };
    // SAFETY: only read here, while the console keeps using it.
    let Ok(mut g) = (unsafe { boot::open_protocol::<GraphicsOutput>(params, boot::OpenProtocolAttributes::GetProtocol) }) else { return none };
    let mode = g.current_mode_info();
    let format = match mode.pixel_format() {
        gop::PixelFormat::Rgb => PixelFormat::Rgb,
        gop::PixelFormat::Bgr => PixelFormat::Bgr,
        _ => return none,
    };
    let (w, h) = mode.resolution();
    let mut fb = g.frame_buffer();
    Framebuffer { base: fb.as_mut_ptr() as u64, size: fb.size() as u64, width: w as u32, height: h as u32, stride: mode.stride() as u32, format }
}

/// Every file in `\\modules`, each in pages of its own.
#[cfg(not(feature = "bundle"))]
fn load_modules(fs: &mut uefi::fs::FileSystem, pages: &mut Pages) -> alloc::vec::Vec<Module> {
    let mut out = alloc::vec::Vec::new();
    let Ok(dir) = fs.read_dir(cstr16!("\\modules")) else {
        info!("no \\modules directory");
        return out;
    };
    let names: alloc::vec::Vec<_> = dir.flatten().filter(|f| !f.is_directory()).map(|f| alloc::string::String::from(f.file_name())).collect();
    for name in names {
        // Quietly leaving one out would show up later as a program that can't be found.
        assert!(out.len() < MAX_MODULES, "more than {MAX_MODULES} modules");
        let mut path = alloc::string::String::from("\\modules\\");
        path.push_str(&name);
        let p = uefi::CString16::try_from(path.as_str()).unwrap();
        let data = fs.read(p.as_ref()).expect("cannot read a module");
        out.push(place_module(pages, &name, &data));
    }
    out
}

/// The kernel and modules built into the loader (`build.sh` with NETBOOT=1), for a network boot, where there is
/// no volume to read them from. Format: "DROSSBND", then per file a u16 name length, the name, a u64 size and
/// the data; a zero name length ends it.
#[cfg(feature = "bundle")]
fn load_bundle(pages: &mut Pages) -> (alloc::vec::Vec<u8>, alloc::vec::Vec<Module>) {
    static BUNDLE: &[u8] = include_bytes!(env!("DROSS_BUNDLE"));
    assert!(BUNDLE.starts_with(b"DROSSBND"), "bad bundle");
    let (mut at, mut image, mut out) = (8, alloc::vec::Vec::new(), alloc::vec::Vec::new());
    loop {
        let n = u16::from_le_bytes(BUNDLE[at..at + 2].try_into().unwrap()) as usize;
        if n == 0 {
            break;
        }
        let name = core::str::from_utf8(&BUNDLE[at + 2..at + 2 + n]).expect("bad bundle name");
        let size = u64::from_le_bytes(BUNDLE[at + 2 + n..at + 10 + n].try_into().unwrap()) as usize;
        let data = &BUNDLE[at + 10 + n..at + 10 + n + size];
        at += 10 + n + size;
        if name == "dross.elf" {
            image = data.to_vec();
        } else {
            assert!(out.len() < MAX_MODULES, "more than {MAX_MODULES} modules");
            out.push(place_module(pages, name, data));
        }
    }
    assert!(!image.is_empty(), "no dross.elf in the bundle");
    (image, out)
}

/// A module in pages of its own.
fn place_module(pages: &mut Pages, name: &str, data: &[u8]) -> Module {
    let phys = pages.alloc(data.len().div_ceil(PAGE as usize).max(1), 0);
    // SAFETY: a fresh allocation of at least data.len() bytes.
    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), phys as *mut u8, data.len()) };
    let mut m = Module { name: [0; 32], phys, size: data.len() as u64 };
    let n = name.len().min(31);
    m.name[..n].copy_from_slice(&name.as_bytes()[..n]);
    info!("module {}: {} KiB at {:#x}", name, data.len() / 1024, phys);
    m
}
