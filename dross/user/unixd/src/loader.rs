//! ELF interpretation and Linux initial-stack construction run in the native supervisor.
use alloc::{string::String, sync::Arc, vec::Vec};
use dross_abi::{Error, USER_TOP, vm};
use dross_rt::{Handle, sys};

pub struct Owned(pub Option<Handle>);
impl Owned {
    pub fn new(h: Handle) -> Self {
        Self(Some(h))
    }
    pub fn handle(&self) -> Handle {
        self.0.unwrap()
    }
    pub fn take(mut self) -> Handle {
        self.0.take().unwrap()
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(h) = self.0.take() {
            let _ = sys::close(h);
        }
    }
}
pub struct Memory {
    handle: Owned,
    at: u64,
    size: u64,
    writable: bool,
}
impl Memory {
    pub fn adopt(h: Handle, writable: bool) -> Result<Self, Error> {
        let handle = Owned::new(h);
        let size = sys::mem_size(h)?;
        let at = sys::vm_map(
            h,
            0,
            size,
            0,
            vm::READ | if writable { vm::WRITE } else { 0 },
        )?;
        Ok(Self {
            handle,
            at,
            size,
            writable,
        })
    }
    pub fn anonymous_in(
        size: u64,
        contiguous: bool,
        below_4g: bool,
        account: Handle,
    ) -> Result<Self, Error> {
        Self::adopt(
            sys::mem_create_in(
                account,
                size,
                if contiguous { vm::CONTIGUOUS } else { 0 }
                    | if below_4g { vm::BELOW_4G } else { 0 },
            )?,
            true,
        )
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn read(&self, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|end| end > self.size)
        {
            return Err(Error::OutOfRange);
        }
        for (i, b) in buf.iter_mut().enumerate() {
            *b = unsafe { ((self.at + offset) as *const u8).add(i).read_volatile() };
        }
        Ok(())
    }
    pub fn write(&self, offset: u64, data: &[u8]) -> Result<(), Error> {
        if !self.writable {
            return Err(Error::AccessDenied);
        }
        if offset
            .checked_add(data.len() as u64)
            .is_none_or(|end| end > self.size)
        {
            return Err(Error::OutOfRange);
        }
        for (i, &b) in data.iter().enumerate() {
            unsafe { ((self.at + offset) as *mut u8).add(i).write_volatile(b) };
        }
        Ok(())
    }
    pub fn copy_from(
        &self,
        offset: u64,
        src: &Memory,
        from: u64,
        length: u64,
    ) -> Result<(), Error> {
        if offset.checked_add(length).is_none_or(|end| end > self.size)
            || from.checked_add(length).is_none_or(|end| end > src.size)
        {
            return Err(Error::OutOfRange);
        }
        let mut bytes = alloc::vec![0; length.min(65536) as usize];
        let mut done = 0;
        while done < length {
            let n = (length - done).min(bytes.len() as u64) as usize;
            src.read(from + done, &mut bytes[..n])?;
            self.write(offset + done, &bytes[..n])?;
            done += n as u64;
        }
        Ok(())
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        let _ = sys::vm_unmap(self.at, self.size);
    }
}
pub struct AddressSpace {
    process: Handle,
}
impl AddressSpace {
    fn map(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        flags: u64,
    ) -> Result<u64, Error> {
        self.map_restricted(
            memory,
            offset,
            length,
            address,
            flags,
            vm::READ | vm::WRITE | vm::EXECUTE,
        )
    }
    fn map_restricted(
        &self,
        memory: Arc<Memory>,
        offset: u64,
        length: u64,
        address: u64,
        flags: u64,
        max_flags: u64,
    ) -> Result<u64, Error> {
        let mapping = [offset, length, address, flags, max_flags, 0];
        sys::raw(
            dross_abi::sys::PROCESS_MAP_EXT,
            [
                self.process.0 as u64,
                memory.handle.handle().0 as u64,
                mapping.as_ptr() as u64,
                0,
                0,
                0,
            ],
        )
    }
}
pub struct Process {
    handle: Owned,
    pub aspace: AddressSpace,
    pub account: Handle,
}
impl Process {
    fn new(
        name: &str,
        account: Handle,
        endpoint: Handle,
        bootstrap: Option<Owned>,
    ) -> Result<Self, Error> {
        let process = sys::process_create(
            Some(account),
            Some(endpoint),
            name,
            bootstrap.as_ref().map(|b| b.handle()),
        )?;
        if let Some(bootstrap) = bootstrap {
            let _ = bootstrap.take();
        };
        Ok(Self {
            handle: Owned::new(process),
            aspace: AddressSpace { process },
            account,
        })
    }
    pub fn handle(&self) -> Handle {
        self.handle.handle()
    }
    pub fn start_with_thread(self, entry: u64, stack: u64) -> Result<(Handle, Handle), Error> {
        let thread = sys::process_start(self.handle.handle(), entry, stack, 0, u64::MAX)?;
        Ok((self.handle.take(), thread))
    }
    pub fn start(self, entry: u64, stack: u64) -> Result<Handle, Error> {
        let (process, thread) = self.start_with_thread(entry, stack)?;
        let _ = sys::close(thread);
        Ok(process)
    }
}
const STACK_SIZE: u64 = 8 << 20;
const STACK_TOP: u64 = crate::cpu::STACK_TOP;
/// Where position-independent executables go.
const PIE_BASE: u64 = crate::cpu::PIE_BASE;
/// Where the interpreter (musl's dynamic linker) goes.
const INTERP_BASE: u64 = crate::cpu::INTERP_BASE;

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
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

/// Maps the segments of an ELF image into `p` (a position-independent one at `pie_base`).
fn map_image(p: &Process, image: &Memory, pie_base: u64) -> Result<Image, Error> {
    let mut hdr = [0u8; 64];
    image.read(0, &mut hdr).map_err(|_| Error::BadElf)?;
    let kind = u16_at(&hdr, 16);
    if &hdr[..4] != b"\x7fELF"
        || hdr[4] != 2
        || hdr[5] != 1
        || !(kind == 2 || kind == 3)
        || u16_at(&hdr, 18) != crate::cpu::ELF_MACHINE
        || !crate::cpu::elf_flags_supported(u32_at(&hdr, 48))
    {
        return Err(Error::BadElf);
    }
    let base = if kind == 3 { pie_base } else { 0 };
    let (phoff, phentsize, phnum) = (
        u64_at(&hdr, 32),
        u16_at(&hdr, 54) as u64,
        u16_at(&hdr, 56) as u64,
    );
    if phentsize < 56 || phnum > 64 {
        return Err(Error::BadElf);
    }
    let mut phdr_addr = 0;
    let mut first_load = None;
    let mut interp = None;
    for i in 0..phnum {
        let mut ph = [0u8; 56];
        let phaddr = phoff.checked_add(i * phentsize).ok_or(Error::BadElf)?;
        image.read(phaddr, &mut ph).map_err(|_| Error::BadElf)?;
        let ty = u32_at(&ph, 0);
        let (flags, offset, vaddr, filesz, memsz) = (
            u32_at(&ph, 4),
            u64_at(&ph, 8),
            u64_at(&ph, 16),
            u64_at(&ph, 32),
            u64_at(&ph, 40),
        );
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
        let seg = Memory::anonymous_in(end - start, false, false, p.account.clone())?;
        seg.copy_from(va - start, image, offset, filesz)
            .map_err(|_| Error::BadElf)?;
        let mut f = vm::READ;
        if flags & 2 != 0 {
            f |= vm::WRITE;
        }
        if flags & 1 != 0 {
            f |= vm::EXECUTE;
        }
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
        .checked_add(u64_at(&hdr, 24))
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

fn interpreter(path: &str, rootfs: Option<&Memory>, account: Handle) -> Result<Arc<Memory>, Error> {
    let rootfs = rootfs.ok_or(Error::NotFound)?;
    let mut offset = 0;
    while offset + 512 <= rootfs.size() {
        let mut header = [0; 512];
        rootfs.read(offset, &mut header)?;
        if header.iter().all(|&b| b == 0) {
            break;
        }
        let field = |b: &[u8]| -> String {
            String::from_utf8_lossy(&b[..b.iter().position(|&v| v == 0).unwrap_or(b.len())])
                .into_owned()
        };
        let size =
            u64::from_str_radix(field(&header[124..136]).trim(), 8).map_err(|_| Error::BadElf)?;
        let name = field(&header[..100]);
        let data = offset.checked_add(512).ok_or(Error::BadElf)?;
        let end = data
            .checked_add(size)
            .filter(|&n| n <= rootfs.size())
            .ok_or(Error::BadElf)?;
        if name.trim_start_matches("./") == path.trim_start_matches('/')
            && matches!(header[156], 0 | b'0')
        {
            let memory =
                Memory::anonymous_in(size.next_multiple_of(4096).max(4096), false, false, account)?;
            memory.copy_from(0, rootfs, data, size)?;
            return Ok(Arc::new(memory));
        }
        offset = end.checked_add(511).ok_or(Error::BadElf)? & !511;
    }
    Err(Error::NotFound)
}

/// Prepare an ELF and initial stack under a generic supervisor. Unixd's Linux
/// launch and fork enroll through `compat::process::Process::new_linux_in`.
/// `execfn` is the path the program was started by (AT_EXECFN).
pub fn load(
    image: &Memory,
    execfn: &[u8],
    argv: &[u8],
    envp: &[u8],
    ids: [u64; 4],
    account: Handle,
    endpoint: Handle,
    bootstrap: Option<Owned>,
    rootfs: Option<&Memory>,
) -> Result<(Process, u64, u64), Error> {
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

    let p = Process::new(name, account, endpoint, bootstrap)?;
    let prog = map_image(&p, image, PIE_BASE)?;
    // A dynamically linked program starts in its interpreter, which finds the program by AT_PHDR.
    let (entry, interp_base) = match &prog.interp {
        Some(path) => {
            let ld = map_image(&p, &*interpreter(path, rootfs, account)?, INTERP_BASE)?;
            if ld.interp.is_some() || ld.base != INTERP_BASE {
                return Err(Error::BadElf);
            }
            (ld.entry, ld.base)
        }
        None => (prog.entry, 0),
    };

    // The stack, built in a kernel buffer and copied into its top page(s).
    #[cfg(not(target_arch = "x86_64"))]
    {
        let restorer = Arc::new(Memory::anonymous_in(4096, false, false, p.account)?);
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

    let stack = Arc::new(Memory::anonymous_in(
        STACK_SIZE,
        false,
        false,
        p.account.clone(),
    )?);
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
    sys::random(&mut random)?;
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
    let sp = (strings_at - words.len() as u64 * 8) & !15;
    let total = STACK_TOP - sp;
    let mut img = alloc::vec![0u8; total as usize];
    for (i, w) in words.iter().enumerate() {
        img[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let so = (strings_at - sp) as usize;
    img[so..so + strings.len()].copy_from_slice(&strings);
    stack.write(STACK_SIZE - total, &img)?;

    Ok((p, entry, sp))
}
