//! Maps a module into this process from its Memory object.
//!
//! The module's address range is reserved first. Read-only and executable segments are mapped from the
//! Memory object itself, so every process shares their pages and nothing can write them. Writable segments
//! get private zeroed memory and a copy of their file bytes. Relocations are applied there; RELRO then becomes
//! read-only. A module is never unloaded.
use crate::elf::{self, Action, Layout, PAGE, PF_W, PF_X, page_down, page_up};
use crate::{ENTRY, ModuleV1};
use alloc::{format, string::String, vec::Vec};
use dross_rt::abi::{task, vm};
use dross_rt::sys::{self, Handle};

#[cfg(target_arch = "aarch64")]
const MACHINE: u16 = elf::EM_AARCH64;
#[cfg(target_arch = "x86_64")]
const MACHINE: u16 = elf::EM_X86_64;
#[cfg(target_arch = "riscv64")]
const MACHINE: u16 = elf::EM_RISCV;

/// A loaded module.
pub struct Loaded {
    pub base: u64,
    pub span: u64,
    pub module: &'static ModuleV1,
}

/// A temporary read-only view of part of the Memory object.
struct View {
    address: u64,
    length: u64,
}

impl View {
    fn new(memory: Handle, offset: u64, length: u64) -> Result<View, String> {
        let start = page_down(offset);
        let length = page_up(offset + length).ok_or("module too large")? - start;
        let address = sys::vm_map(memory, start, length, 0, vm::READ)
            .map_err(|e| format!("mapping the module at {start:#x}+{length:#x}: {e:?}"))?;
        Ok(View { address: address + (offset - start), length })
    }
    fn bytes(&self, length: u64) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.address as *const u8, length as usize) }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(page_down(self.address), self.length);
    }
}

/// The address range, released if loading fails.
struct Reservation {
    base: u64,
    span: u64,
    keep: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.keep {
            let _ = sys::vm_control(task::UNMAP, self.base, self.span, 0);
        }
    }
}

/// Loads the module in `memory` (READ, EXECUTE and MAP rights; this borrows it). Imports resolve to this
/// program's `dross_host_*` functions. Its constructors don't run here: the module's `initialize` runs them.
pub fn load(memory: Handle) -> Result<Loaded, String> {
    let layout = {
        let head = View::new(memory, 0, PAGE)?;
        elf::parse(head.bytes(PAGE), MACHINE)?
    };
    // Reading the segments' extent proves the object is that long before anything is placed.
    drop(View::new(memory, 0, layout.file_extent.max(1))?);
    let base = sys::vm_control(task::RESERVE, 0, layout.span, 0)
        .map_err(|e| format!("reserving {:#x} bytes: {e:?}", layout.span))?;
    let mut reservation = Reservation { base, span: layout.span, keep: false };
    for s in &layout.segments {
        let (start, end) = s.pages();
        if s.writable() {
            sys::vm_control(task::PROTECT, base + start, end - start, vm::READ | vm::WRITE)
                .map_err(|e| format!("backing the segment at {start:#x}: {e:?}"))?;
            if s.filesz != 0 {
                let view = View::new(memory, s.offset, s.filesz)?;
                unsafe {
                    core::ptr::copy_nonoverlapping(view.address as *const u8, (base + s.vaddr) as *mut u8,
                                                   s.filesz as usize);
                }
            }
        } else {
            let flags = vm::READ | if s.flags & PF_X != 0 { vm::EXECUTE } else { 0 };
            let offset = page_down(s.offset);
            // The reservation holds the range; give this part up only to map the module there.
            sys::vm_control(task::UNMAP, base + start, end - start, 0)
                .map_err(|e| format!("releasing {start:#x} for the module: {e:?}"))?;
            sys::vm_map(memory, offset, end - start, base + start, flags)
                .map_err(|e| format!("mapping the segment at {start:#x}: {e:?}"))?;
        }
    }
    let module = relocate(&layout, base)?;
    if let Some((start, end)) = layout.relro.filter(|(start, end)| end > start) {
        sys::vm_control(task::PROTECT, base + start, end - start, vm::READ)
            .map_err(|e| format!("protecting RELRO: {e:?}"))?;
    }
    for s in layout.segments.iter().filter(|s| s.flags & PF_X != 0) {
        sys::vm_control(task::SYNC_ICACHE, base + s.vaddr, s.memsz, 0)
            .map_err(|e| format!("synchronizing instructions: {e:?}"))?;
    }
    reservation.keep = true;
    Ok(Loaded { base, span: layout.span, module })
}

fn relocate(layout: &Layout, base: u64) -> Result<&'static ModuleV1, String> {
    let mapped = |at: u64, len: u64, write: bool| {
        layout.segments.iter().any(|s| {
            s.vaddr <= at && at.checked_add(len).is_some_and(|end| end <= s.vaddr + s.memsz)
                && (!write || s.flags & PF_W != 0)
        })
    };
    let bytes = |at: u64, len: u64| -> Result<&'static [u8], String> {
        if !mapped(at, len, false) {
            return Err(format!("table at {at:#x}+{len:#x} outside the module"));
        }
        Ok(unsafe { core::slice::from_raw_parts((base + at) as *const u8, len as usize) })
    };
    let dynamic = elf::dynamic(bytes(layout.dynamic.0, layout.dynamic.1)?, |at, len| {
        bytes(at, len).ok().map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    })?;
    let symbols = bytes(dynamic.symtab, dynamic.symbols.checked_mul(24).ok_or("symbol count")?)?;
    let strings = bytes(dynamic.strtab.0, dynamic.strtab.1)?;
    let name = |offset: u32| -> Result<&[u8], String> {
        let rest = strings.get(offset as usize..).ok_or("symbol name outside the string table")?;
        let end = rest.iter().position(|&b| b == 0).ok_or("unterminated symbol name")?;
        Ok(&rest[..end])
    };
    let symbol = |index: u32| -> Result<elf::Symbol, String> {
        let at = index as usize * 24;
        symbols.get(at..at + 24).map(elf::symbol).ok_or_else(|| format!("symbol {index} out of range"))
    };
    let mut missing = Vec::new();
    for table in [dynamic.rela, dynamic.jmprel] {
        if table.1 == 0 {
            continue;
        }
        for entry in bytes(table.0, table.1)?.chunks_exact(24) {
            let r = elf::rela(entry);
            let value = match elf::action(MACHINE, r.kind)? {
                Action::Ignore => continue,
                Action::Relative => base.wrapping_add(r.addend as u64),
                Action::Symbol => {
                    let s = symbol(r.symbol)?;
                    let target = if s.defined {
                        base + s.value
                    } else {
                        let n = name(s.name)?;
                        match crate::host_import(n) {
                            Some(address) => address as u64,
                            None if s.weak => 0,
                            None => {
                                missing.push(String::from_utf8_lossy(n).into_owned());
                                continue;
                            }
                        }
                    };
                    target.wrapping_add(r.addend as u64)
                }
            };
            if !mapped(r.offset, 8, true) {
                return Err(format!("relocation at {:#x} outside the writable segments", r.offset));
            }
            unsafe { ((base + r.offset) as *mut u64).write_unaligned(value) };
        }
    }
    if !missing.is_empty() {
        return Err(format!("the module needs what this program doesn't provide: {}", missing.join(", ")));
    }
    for index in 1..dynamic.symbols as u32 {
        let s = symbol(index)?;
        if s.defined && name(s.name)? == ENTRY.as_bytes() {
            if !mapped(s.value, core::mem::size_of::<ModuleV1>() as u64, false) {
                return Err(format!("{ENTRY} outside the module"));
            }
            return Ok(unsafe { &*((base + s.value) as *const ModuleV1) });
        }
    }
    Err(format!("the module exports no {ENTRY}"))
}
