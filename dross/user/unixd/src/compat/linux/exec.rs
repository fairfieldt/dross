//! Starting a Linux executable: its segments (static or static-PIE, which relocates itself, or dynamically linked,
//! with the interpreter its PT_INTERP names loaded beside it), an 8 MiB stack with argv, envp and the auxiliary
//! vector, and the first thread.
//!
//! A read-only segment of an immutable image (a boot module, a page-aligned file of the root or of the launcher's
//! pack, or a slice of one) is mapped from the image's own pages, shared by every process running it and kept across
//! fork, as the kernel maps a boot module program's (kernel/src/process.rs); every other segment is copied.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use dross_abi::{Error, USER_TOP, vm};

use crate::memory::Memory;
use crate::object::Entry;
use crate::process::Process;
use crate::sched;

const STACK_SIZE: u64 = 8 << 20;
const STACK_TOP: u64 = crate::cpu::STACK_TOP;
/// Where position-independent executables go.
const PIE_BASE: u64 = crate::cpu::PIE_BASE;
/// Where the interpreter (musl's dynamic linker) goes.
const INTERP_BASE: u64 = crate::cpu::INTERP_BASE;

pub fn spawn_served(
    image: &Arc<Memory>,
    argv: &[u8],
    envp: &[u8],
    bootstrap: Option<Entry>,
    account: Option<Arc<crate::account::Account>>,
    endpoint: Option<Arc<crate::ipc::ChannelEnd>>,
) -> Result<Arc<Process>, Error> {
    if let Some(endpoint) = &endpoint {
        Process::set_endpoint(endpoint.clone());
    }
    let execfn = argv.split(|&b| b == 0).next().unwrap_or_default();
    let (p, entry, sp) = load(image, execfn, argv, envp, [0; 4], account)?;
    if let Some(e) = bootstrap {
        let h = p.handles.lock().insert(e)?;
        debug_assert_eq!(h, 1);
    }
    let thread = sched::spawn_user(p.clone(), sched::pick_cpu(), entry, sp, 0)?;
    sched::publish(&thread);
    Ok(p)
}

/// What mapping an ELF image placed.
struct Image {
    base: u64,
    entry: u64,
    phdr: u64,
    phent: u64,
    phnum: u64,
    interp: Option<String>,
}

/// Whether segment (ELF `flags`, file `offset`, address `va`, `filesz` and `memsz` bytes) can be the image's own pages:
/// an immutable image, a segment that isn't writable and has no bss to zero, at the same offset in its page in the file
/// as in memory, and whose last page the image holds whole.
fn shares_segment(image: &Memory, flags: u32, offset: u64, va: u64, filesz: u64, memsz: u64) -> bool {
    const PAGE: u64 = 4096;
    image.is_immutable()
        && image.is_ram()
        && !image.writable()
        && flags & 2 == 0
        && filesz == memsz
        && offset % PAGE == va % PAGE
        && offset.checked_add(filesz).is_some_and(|end| end.div_ceil(PAGE) * PAGE <= image.size())
}

/// Maps the segments of an ELF image into `p` (a position-independent one at `pie_base`).
fn map_image(p: &Process, image: &Arc<Memory>, pie_base: u64) -> Result<Image, Error> {
    let mut hdr = [0u8; 64];
    image.read(0, &mut hdr).map_err(|_| Error::BadElf)?;
    let class = crate::compat::elf::CLASS;
    let header = class
        .header(&hdr)
        .filter(|header| {
            (header.kind == 2 || header.kind == 3)
                && header.machine == crate::cpu::ELF_MACHINE
                && crate::cpu::elf_flags_supported(header.flags)
        })
        .ok_or(Error::BadElf)?;
    let base = if header.kind == 3 { pie_base } else { 0 };
    let (phoff, phentsize, phnum) = (header.segments, header.segment_bytes, header.segment_count);
    if phentsize < class.segment_bytes() as u64 || phnum > 64 {
        return Err(Error::BadElf);
    }
    let mut phdr_addr = 0;
    let mut first_load = None;
    let mut interp = None;
    for i in 0..phnum {
        let mut ph = [0u8; 56];
        let ph = &mut ph[..class.segment_bytes()];
        let phaddr = phoff.checked_add(i * phentsize).ok_or(Error::BadElf)?;
        image.read(phaddr, ph).map_err(|_| Error::BadElf)?;
        let crate::compat::elf::Segment { kind: ty, flags, offset, address: vaddr, file_bytes: filesz, memory_bytes: memsz } =
            class.segment(ph);
        if ty == 3 {
            if filesz > 4096 {
                return Err(Error::BadElf);
            }
            let mut path = alloc::vec![0u8; filesz as usize];
            image.read(offset, &mut path).map_err(|_| Error::BadElf)?;
            let path = path.strip_suffix(&[0]).unwrap_or(&path);
            interp = Some(String::from(
                core::str::from_utf8(path).map_err(|_| Error::BadElf)?,
            ));
        }
        if ty == 6 {
            phdr_addr = base.checked_add(vaddr).ok_or(Error::BadElf)?;
        }
        if ty != 1 || memsz == 0 {
            continue;
        }
        if first_load.is_none() {
            first_load = Some((vaddr, offset));
        }
        let va = base.checked_add(vaddr).ok_or(Error::BadElf)?;
        let start = va & !0xfff;
        let end = va
            .checked_add(memsz)
            .and_then(|v| v.checked_add(4095))
            .ok_or(Error::BadElf)?
            & !4095;
        if filesz > memsz
            || offset
                .checked_add(filesz)
                .is_none_or(|end| end > image.size())
            || end > USER_TOP
            || start == 0
        {
            return Err(Error::BadElf);
        }
        let mut f = vm::READ;
        if flags & 2 != 0 {
            f |= vm::WRITE;
        }
        if flags & 1 != 0 {
            f |= vm::EXECUTE;
        }
        if shares_segment(image, flags, offset, va, filesz, memsz) {
            // The image's pages from the one holding the segment's first byte, as many as a copy would take; never
            // writable (the kernel refuses WRITE on immutable memory), and the same memory in a forked child.
            p.aspace.map_restricted(
                image.clone(),
                offset - (va - start),
                end - start,
                start,
                f | crate::paging::FORK_SHARED,
                vm::READ | vm::EXECUTE,
            )?;
            continue;
        }
        // Demand-zero: what the image doesn't fill (bss, the rest of the last page's neighbours) gets a frame only
        // when the program touches it, and a fork copies only what is there.
        let seg = Memory::anonymous_paged_in(end - start, p.account.clone())?;
        seg.copy_from(va - start, image, offset, filesz)
            .map_err(|_| Error::BadElf)?;
        p.aspace.map(Arc::new(seg), 0, end - start, start, f)?;
    }
    if phdr_addr == 0 {
        let (v, off) = first_load.ok_or(Error::BadElf)?;
        phdr_addr = base
            .checked_add(v)
            .and_then(|x| x.checked_sub(off))
            .and_then(|x| x.checked_add(phoff))
            .ok_or(Error::BadElf)?;
    }
    let entry = base
        .checked_add(header.entry)
        .filter(|entry| *entry < USER_TOP && *entry >= 4096)
        .ok_or(Error::BadElf)?;
    Ok(Image {
        base,
        entry,
        phdr: phdr_addr,
        phent: phentsize,
        phnum,
        interp,
    })
}

/// The interpreter's file, from the rootfs (with `unix`, the VFS), as a memory object.
fn interpreter(path: &str) -> Result<Arc<Memory>, Error> {
    {
        let (_, node) = super::unix::vfs::lookup(path, true).map_err(|_| Error::NotFound)?;
        node.image().map_err(|_| Error::NotFound)
    }
}

/// `execfn` is the path the program was started by (AT_EXECFN).
pub(super) fn load(
    image: &Arc<Memory>,
    execfn: &[u8],
    argv: &[u8],
    envp: &[u8],
    ids: [u64; 4],
    account: Option<Arc<crate::account::Account>>,
) -> Result<(Arc<Process>, u64, u64), Error> {
    let packed = |bytes: &[u8]| -> Vec<Vec<u8>> {
        if bytes.is_empty() {
            Vec::new()
        } else {
            bytes
                .strip_suffix(&[0])
                .unwrap_or(bytes)
                .split(|&b| b == 0)
                .map(|s| s.to_vec())
                .collect()
        }
    };
    let args = packed(argv);
    let envs = packed(envp);
    let name = args
        .first()
        .and_then(|a| core::str::from_utf8(a).ok())
        .map(|a| a.rsplit('/').next().unwrap_or(a))
        .unwrap_or("linux");

    let p = match account {
        Some(account) => Process::new_linux_in(name, account)?,
        None => Process::new_linux(name)?,
    };

    {
        *super::unix::state(&p).cmdline.lock() = argv.to_vec();
        *super::unix::state(&p).exe.lock() = String::from_utf8_lossy(execfn).into_owned();
    }
    let prog = map_image(&p, image, PIE_BASE)?;
    // A dynamically linked program starts in its interpreter, which finds the program by AT_PHDR.
    let (entry, interp_base) = match &prog.interp {
        Some(path) => {
            let ld = map_image(&p, &interpreter(path)?, INTERP_BASE)?;
            if ld.interp.is_some() || ld.base != INTERP_BASE {
                return Err(Error::BadElf);
            }
            (ld.entry, ld.base)
        }
        None => (prog.entry, 0),
    };

    #[cfg(not(target_arch = "x86_64"))]
    {
        let restorer = Arc::new(Memory::anonymous_in(4096, false, false, p.account.clone())?);
        restorer.write(0, &crate::cpu::SIGRETURN_CODE)?;
        p.aspace.map_restricted(
            restorer,
            0,
            4096,
            crate::cpu::SIGRETURN_ADDRESS,
            vm::READ | vm::EXECUTE | crate::paging::FORK_SHARED,
            vm::READ | vm::EXECUTE,
        )?;
    }

    // The stack, built in a supervisor buffer and copied into its top page(s).
    // Demand-zero, as Linux's is: 8 MiB of zeroed frames at every exec, copied at every fork, was most of their cost.
    let stack = Arc::new(Memory::anonymous_paged_in(STACK_SIZE, p.account.clone())?);
    p.aspace.map(
        stack.clone(),
        0,
        STACK_SIZE,
        STACK_TOP - STACK_SIZE,
        vm::READ | vm::WRITE,
    )?;
    let mut strings: Vec<u8> = Vec::new();
    fn place(strings: &mut Vec<u8>, s: &[u8]) -> u64 {
        let at = strings.len() as u64;
        strings.extend_from_slice(s);
        strings.push(0);
        at
    }
    let arg_off: Vec<u64> = args.iter().map(|a| place(&mut strings, a)).collect();
    let env_off: Vec<u64> = envs.iter().map(|e| place(&mut strings, e)).collect();
    let rand_off = strings.len() as u64;
    let mut random = [0u8; 16];
    super::random_bytes(&mut random);
    strings.extend_from_slice(&random);
    let platform_off = place(&mut strings, crate::cpu::PLATFORM);
    let execfn_off = place(&mut strings, execfn);
    let strings_at = (STACK_TOP - strings.len() as u64 - 64) & !15;
    let hwcap = crate::cpu::hwcap();
    let aux: [(u64, u64); 15] = [
        (3, prog.phdr),
        (4, prog.phent),
        (5, prog.phnum),
        (6, 4096),
        (7, interp_base),
        (9, prog.entry),
        (11, ids[0]),
        (12, ids[1]),
        (13, ids[2]),
        (14, ids[3]),
        (16, hwcap),
        (23, 0),
        (25, strings_at + rand_off),
        (15, strings_at + platform_off),
        (31, strings_at + execfn_off),
    ];
    let mut words: Vec<u64> = Vec::new();
    words.push(args.len() as u64);
    words.extend(arg_off.iter().map(|o| strings_at + o));
    words.push(0);
    words.extend(env_off.iter().map(|o| strings_at + o));
    words.push(0);
    for (k, v) in aux {
        words.push(k);
        words.push(v);
    }
    words.push(0);
    words.push(0);
    let words = crate::compat::elf::CLASS.words(&words);
    let sp = (strings_at - words.len() as u64) & !15;
    let total = STACK_TOP - sp;
    let mut img = alloc::vec![0u8; total as usize];
    img[..words.len()].copy_from_slice(&words);
    let so = (strings_at - sp) as usize;
    img[so..so + strings.len()].copy_from_slice(&strings);
    stack.write(STACK_SIZE - total, &img)?;
    let pairs: Vec<u64> = aux.into_iter().chain(core::iter::once((0, 0))).flat_map(|(key, value)| [key, value]).collect();
    *super::unix::state(&p).auxv.lock() = crate::compat::elf::CLASS.words(&pairs);

    Ok((p, entry, sp))
}
