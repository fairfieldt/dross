//! The part of a module's ELF a loader needs: its segments, then its dynamic section's relocations and symbols.
//! Pure functions over bytes, so the host tests them.
use alloc::{format, string::String, vec::Vec};

pub const PAGE: u64 = 4096;

pub const EM_X86_64: u16 = 62;
pub const EM_AARCH64: u16 = 183;
pub const EM_RISCV: u16 = 243;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;
const PT_GNU_RELRO: u32 = 0x6474_e552;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

pub fn page_down(v: u64) -> u64 {
    v & !(PAGE - 1)
}
pub fn page_up(v: u64) -> Option<u64> {
    Some(v.checked_add(PAGE - 1)? & !(PAGE - 1))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub vaddr: u64,
    pub memsz: u64,
    pub offset: u64,
    pub filesz: u64,
    pub flags: u32,
}

impl Segment {
    /// The pages it occupies, relative to the load base.
    pub fn pages(&self) -> (u64, u64) {
        (page_down(self.vaddr), page_up(self.vaddr + self.memsz).unwrap())
    }
    pub fn writable(&self) -> bool {
        self.flags & PF_W != 0
    }
}

#[derive(Debug)]
pub struct Layout {
    pub segments: Vec<Segment>,
    /// Bytes of address space from the load base, page-rounded.
    pub span: u64,
    /// Where the dynamic section is, relative to the base, and its size.
    pub dynamic: (u64, u64),
    /// Pages to make read-only once relocated, relative to the base.
    pub relro: Option<(u64, u64)>,
    /// How far into the file the segments reach.
    pub file_extent: u64,
}

/// Checks the ELF header and program headers in `head` (the file's first bytes, which must hold them) for a
/// module of `machine`.
pub fn parse(head: &[u8], machine: u16) -> Result<Layout, String> {
    if head.get(..4) != Some(b"\x7fELF") || head.get(4) != Some(&2) || head.get(5) != Some(&1) {
        return Err("not a 64-bit little-endian ELF".into());
    }
    let short = || String::from("truncated ELF header");
    let kind = u16_at(head, 16).ok_or_else(short)?;
    if kind != 3 {
        return Err(format!("ELF type {kind}: a module is a shared object (ET_DYN)"));
    }
    let found = u16_at(head, 18).ok_or_else(short)?;
    if found != machine {
        return Err(format!("built for ELF machine {found}, this is {machine}"));
    }
    let phoff = u64_at(head, 32).ok_or_else(short)? as usize;
    let phentsize = u16_at(head, 54).ok_or_else(short)? as usize;
    let phnum = u16_at(head, 56).ok_or_else(short)? as usize;
    if phentsize != 56 || phnum == 0 || phnum > 64 {
        return Err("unexpected program headers".into());
    }
    let mut segments = Vec::new();
    let mut dynamic = None;
    let mut relro = None;
    for i in 0..phnum {
        let at = phoff
            .checked_add(i * phentsize)
            .filter(|end| end + phentsize <= head.len())
            .ok_or("program headers past the first page")?;
        let p = &head[at..at + phentsize];
        let kind = u32_at(p, 0).unwrap();
        let flags = u32_at(p, 4).unwrap();
        let offset = u64_at(p, 8).unwrap();
        let vaddr = u64_at(p, 16).unwrap();
        let filesz = u64_at(p, 32).unwrap();
        let memsz = u64_at(p, 40).unwrap();
        match kind {
            PT_LOAD => {
                if memsz == 0 {
                    continue;
                }
                if filesz > memsz || offset % PAGE != vaddr % PAGE || vaddr.checked_add(memsz).is_none()
                    || offset.checked_add(filesz).is_none()
                {
                    return Err(format!("bad load segment at {vaddr:#x}"));
                }
                if flags & PF_W != 0 && flags & PF_X != 0 {
                    return Err(format!("segment at {vaddr:#x} is writable and executable"));
                }
                if flags & PF_W == 0 && filesz != memsz {
                    return Err(format!("read-only segment at {vaddr:#x} has zero-fill"));
                }
                segments.push(Segment { vaddr, memsz, offset, filesz, flags });
            }
            PT_DYNAMIC => dynamic = Some((vaddr, memsz)),
            PT_GNU_RELRO => relro = Some((page_down(vaddr), page_down(vaddr + memsz))),
            PT_INTERP => return Err("a module has no interpreter".into()),
            PT_TLS => return Err("a module has no thread-local segment (build with emulated TLS)".into()),
            _ => {}
        }
    }
    segments.sort_by_key(|s| s.vaddr);
    if segments.is_empty() {
        return Err("no load segments".into());
    }
    if segments[0].vaddr >= PAGE {
        return Err("the first segment must start at address 0".into());
    }
    for pair in segments.windows(2) {
        if pair[0].pages().1 > pair[1].pages().0 {
            return Err(format!("segments at {:#x} and {:#x} share a page", pair[0].vaddr, pair[1].vaddr));
        }
    }
    let last = segments.last().unwrap();
    let span = last.pages().1;
    let dynamic = dynamic.ok_or("no dynamic section")?;
    let inside = |at: u64, len: u64, writable: bool| {
        segments.iter().any(|s| s.vaddr <= at && at + len <= s.vaddr + s.memsz && (!writable || s.writable()))
    };
    if !inside(dynamic.0, dynamic.1, false) {
        return Err("dynamic section outside the segments".into());
    }
    if let Some((start, end)) = relro {
        let covered = segments.iter().any(|s| s.writable() && s.pages().0 <= start && end <= s.pages().1);
        if end > start && !covered {
            return Err("RELRO outside the writable segments".into());
        }
    }
    let file_extent = segments.iter().map(|s| s.offset + s.filesz).max().unwrap();
    Ok(Layout { segments, span, dynamic, relro, file_extent })
}

const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_PLTRELSZ: u64 = 2;
const DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const DT_SYMTAB: u64 = 6;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_STRSZ: u64 = 10;
const DT_SYMENT: u64 = 11;
const DT_REL: u64 = 17;
const DT_PLTREL: u64 = 20;
const DT_TEXTREL: u64 = 22;
const DT_JMPREL: u64 = 23;
const DT_FLAGS: u64 = 30;
const DT_RELR: u64 = 36;
const DF_TEXTREL: u64 = 4;
const DF_STATIC_TLS: u64 = 0x10;

/// The dynamic section's tables, as addresses relative to the base.
#[derive(Debug, Default)]
pub struct Dynamic {
    pub rela: (u64, u64),
    pub jmprel: (u64, u64),
    pub symtab: u64,
    pub strtab: (u64, u64),
    pub symbols: u64,
}

/// Reads the dynamic section `bytes` (8-byte tag, value pairs). `image` gives bytes of the loaded image by
/// relative address, for the symbol count in DT_HASH.
pub fn dynamic(bytes: &[u8], image: impl Fn(u64, u64) -> Option<u32>) -> Result<Dynamic, String> {
    let mut d = Dynamic::default();
    let (mut relasz, mut pltrelsz, mut hash, mut pltrel) = (0, 0, None, 7);
    for entry in bytes.chunks_exact(16) {
        let tag = u64_at(entry, 0).unwrap();
        let value = u64_at(entry, 8).unwrap();
        match tag {
            DT_NULL => break,
            DT_NEEDED => return Err("a module depends on no other library".into()),
            DT_TEXTREL => return Err("text relocations".into()),
            DT_REL => return Err("REL relocations (only RELA)".into()),
            DT_RELR => return Err("RELR relocations (link without -z pack-relative-relocs)".into()),
            DT_FLAGS if value & (DF_TEXTREL | DF_STATIC_TLS) != 0 => {
                return Err("text relocations or static TLS".into());
            }
            DT_RELA => d.rela.0 = value,
            DT_RELASZ => relasz = value,
            DT_RELAENT if value != 24 => return Err("unexpected RELA entry size".into()),
            DT_JMPREL => d.jmprel.0 = value,
            DT_PLTRELSZ => pltrelsz = value,
            DT_PLTREL => pltrel = value,
            DT_SYMTAB => d.symtab = value,
            DT_SYMENT if value != 24 => return Err("unexpected symbol size".into()),
            DT_STRTAB => d.strtab.0 = value,
            DT_STRSZ => d.strtab.1 = value,
            DT_HASH => hash = Some(value),
            _ => {}
        }
    }
    if pltrel != DT_RELA {
        return Err("PLT relocations are not RELA".into());
    }
    d.rela.1 = relasz;
    d.jmprel.1 = pltrelsz;
    let hash = hash.ok_or("no DT_HASH (link with --hash-style=sysv or both)")?;
    // DT_HASH is nbucket, nchain, ...; nchain is the number of symbols.
    d.symbols = image(hash + 4, 4).ok_or("DT_HASH outside the image")? as u64;
    if d.symtab == 0 || d.strtab.0 == 0 {
        return Err("no dynamic symbol table".into());
    }
    Ok(d)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rela {
    pub offset: u64,
    pub kind: u32,
    pub symbol: u32,
    pub addend: i64,
}

pub fn rela(entry: &[u8]) -> Rela {
    let info = u64_at(entry, 8).unwrap();
    Rela {
        offset: u64_at(entry, 0).unwrap(),
        kind: info as u32,
        symbol: (info >> 32) as u32,
        addend: u64_at(entry, 16).unwrap() as i64,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: u32,
    pub weak: bool,
    pub defined: bool,
    pub value: u64,
}

pub fn symbol(entry: &[u8]) -> Symbol {
    let info = entry[4];
    Symbol {
        name: u32_at(entry, 0).unwrap(),
        weak: info >> 4 == 2,
        defined: u16_at(entry, 6).unwrap() != 0,
        value: u64_at(entry, 8).unwrap(),
    }
}

/// What a relocation needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// base + addend
    Relative,
    /// symbol + addend
    Symbol,
    Ignore,
}

/// The relocations a PIC module linked with `-z now` has. Anything else (TLS, IFUNC, COPY) is refused.
pub fn action(machine: u16, kind: u32) -> Result<Action, String> {
    Ok(match (machine, kind) {
        (_, 0) => Action::Ignore,
        (EM_AARCH64, 1027) | (EM_X86_64, 8) | (EM_RISCV, 3) => Action::Relative,
        // ABS64, GLOB_DAT, JUMP_SLOT
        (EM_AARCH64, 257 | 1025 | 1026) | (EM_X86_64, 1 | 6 | 7) | (EM_RISCV, 2 | 5) => Action::Symbol,
        _ => return Err(format!("unsupported relocation type {kind}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(machine: u16, phdrs: &[(u32, u32, u64, u64, u64, u64)]) -> Vec<u8> {
        let mut b = alloc::vec![0u8; 64];
        b[..4].copy_from_slice(b"\x7fELF");
        b[4] = 2;
        b[5] = 1;
        b[16..18].copy_from_slice(&3u16.to_le_bytes());
        b[18..20].copy_from_slice(&machine.to_le_bytes());
        b[32..40].copy_from_slice(&64u64.to_le_bytes());
        b[54..56].copy_from_slice(&56u16.to_le_bytes());
        b[56..58].copy_from_slice(&(phdrs.len() as u16).to_le_bytes());
        for &(kind, flags, offset, vaddr, filesz, memsz) in phdrs {
            let mut p = [0u8; 56];
            p[0..4].copy_from_slice(&kind.to_le_bytes());
            p[4..8].copy_from_slice(&flags.to_le_bytes());
            p[8..16].copy_from_slice(&offset.to_le_bytes());
            p[16..24].copy_from_slice(&vaddr.to_le_bytes());
            p[32..40].copy_from_slice(&filesz.to_le_bytes());
            p[40..48].copy_from_slice(&memsz.to_le_bytes());
            b.extend_from_slice(&p);
        }
        b
    }

    const RO: u32 = PF_R;
    const RX: u32 = PF_R | PF_X;
    const RW: u32 = PF_R | PF_W;

    #[test]
    fn lld_layout() {
        // ld.lld -shared: R, RX, RW (RELRO with .dynamic), RW (.data, .bss).
        let h = header(EM_AARCH64, &[
            (PT_LOAD, RO, 0, 0, 0x1234, 0x1234),
            (PT_LOAD, RX, 0x1234, 0x2234, 0x500, 0x500),
            (PT_LOAD, RW, 0x1734, 0x3734, 0x200, 0x8cc),
            (PT_DYNAMIC, RW, 0x1734, 0x3734, 0x100, 0x100),
            (PT_GNU_RELRO, PF_R, 0x1734, 0x3734, 0x200, 0x8cc),
            (PT_LOAD, RW, 0x1934, 0x4934, 0x10, 0x2000),
        ]);
        let l = parse(&h, EM_AARCH64).unwrap();
        assert_eq!(l.segments.len(), 4);
        assert_eq!(l.span, 0x7000);
        assert_eq!(l.relro, Some((0x3000, 0x4000)));
        assert_eq!(l.file_extent, 0x1944);
    }

    #[test]
    fn refusals() {
        let ok = [(PT_LOAD, RX, 0, 0, 0x100, 0x100), (PT_LOAD, RW, 0x100, 0x1100, 0x10, 0x10),
                  (PT_DYNAMIC, RW, 0x100, 0x1100, 0x10, 0x10)];
        assert!(parse(&header(EM_AARCH64, &ok), EM_AARCH64).is_ok());
        assert!(parse(&header(EM_AARCH64, &ok), EM_X86_64).unwrap_err().contains("machine"));
        let wx = [(PT_LOAD, RW | PF_X, 0, 0, 0x100, 0x100), ok[2]];
        assert!(parse(&header(EM_AARCH64, &wx), EM_AARCH64).unwrap_err().contains("writable and executable"));
        let shared = [(PT_LOAD, RX, 0, 0, 0x100, 0x100), (PT_LOAD, RW, 0x100, 0x100, 0x10, 0x10), ok[2]];
        assert!(parse(&header(EM_AARCH64, &shared), EM_AARCH64).unwrap_err().contains("share a page"));
        let tls = [ok[0], ok[1], ok[2], (PT_TLS, RO, 0, 0, 0, 8)];
        assert!(parse(&header(EM_AARCH64, &tls), EM_AARCH64).is_err());
        let interp = [ok[0], ok[1], ok[2], (PT_INTERP, RO, 0, 0, 0, 8)];
        assert!(parse(&header(EM_AARCH64, &interp), EM_AARCH64).is_err());
        let mut exec = header(EM_AARCH64, &ok);
        exec[16] = 2;
        assert!(parse(&exec, EM_AARCH64).unwrap_err().contains("ET_DYN"));
        let zero_fill = [(PT_LOAD, RX, 0, 0, 0x100, 0x200), ok[1], ok[2]];
        assert!(parse(&header(EM_AARCH64, &zero_fill), EM_AARCH64).is_err());
    }

    #[test]
    fn dynamic_tables() {
        let mut d = Vec::new();
        for (t, v) in [(DT_RELA, 0x100), (DT_RELASZ, 48), (DT_RELAENT, 24), (DT_JMPREL, 0x200), (DT_PLTRELSZ, 24),
                       (DT_PLTREL, DT_RELA), (DT_SYMTAB, 0x300), (DT_STRTAB, 0x400), (DT_STRSZ, 9),
                       (DT_HASH, 0x500), (DT_NULL, 0)] {
            d.extend_from_slice(&u64::to_le_bytes(t));
            d.extend_from_slice(&u64::to_le_bytes(v));
        }
        let t = dynamic(&d, |at, _| (at == 0x504).then_some(7)).unwrap();
        assert_eq!((t.rela, t.jmprel, t.symtab, t.strtab, t.symbols),
                   ((0x100, 48), (0x200, 24), 0x300, (0x400, 9), 7));
        let mut needed = Vec::new();
        needed.extend_from_slice(&DT_NEEDED.to_le_bytes());
        needed.extend_from_slice(&1u64.to_le_bytes());
        assert!(dynamic(&[needed.as_slice(), &d].concat(), |_, _| Some(0)).is_err());
    }

    #[test]
    fn relocation_kinds() {
        assert_eq!(action(EM_AARCH64, 1027), Ok(Action::Relative));
        assert_eq!(action(EM_AARCH64, 1026), Ok(Action::Symbol));
        assert_eq!(action(EM_X86_64, 8), Ok(Action::Relative));
        assert_eq!(action(EM_X86_64, 7), Ok(Action::Symbol));
        assert!(action(EM_AARCH64, 1028).is_err()); // TLS
        assert!(action(EM_AARCH64, 1032).is_err()); // IRELATIVE
        assert!(action(EM_X86_64, 37).is_err()); // IRELATIVE
        assert!(action(EM_X86_64, 16).is_err()); // DTPMOD64
    }
}
