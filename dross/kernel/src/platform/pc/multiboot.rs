//! What a Multiboot (version 1) loader hands over: GRUB from the machine's own disk, or QEMU's `-kernel`.
//!
//! The structure and everything it points to are in low physical memory the loader chose, read here through the
//! direct map. `reserved` lists all of it, so the frame allocator leaves it alone: the kernel reads the command
//! line and the memory map after the allocator is up, and the modules for as long as it runs.
use crate::mem::virt;
use crate::paging::DIRECT_BYTES;

/// What the loader leaves in EAX.
pub const MAGIC: u32 = 0x2bad_b002;

const MEMORY: u32 = 1 << 0;
const COMMAND_LINE: u32 = 1 << 2;
const MODULES: u32 = 1 << 3;
const MEMORY_MAP: u32 = 1 << 6;
const LOADER_NAME: u32 = 1 << 9;
const FRAMEBUFFER: u32 = 1 << 12;

/// The longest string taken from the loader.
const STRING_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
pub struct Info {
    base: u64,
}

/// A linear framebuffer the loader set up (GRUB's `gfxpayload`), as `bootinfo` describes one.
pub type Framebuffer = bootinfo::Framebuffer;

/// A memory map entry's kind, as the BIOS (INT 15h, E820h) numbers them.
pub mod kind {
    pub const AVAILABLE: u32 = 1;
    pub const ACPI_TABLES: u32 = 3;
    pub const ACPI_NVS: u32 = 4;
}

/// Device memory or RAM the loader pointed at, if the direct map reaches all of it.
fn reachable(physical: u64, bytes: u64) -> bool {
    physical.checked_add(bytes).is_some_and(|end| end <= DIRECT_BYTES)
}

/// A NUL-terminated string of the loader's.
fn string(physical: u32) -> &'static str {
    let physical = physical as u64;
    if physical == 0 || !reachable(physical, STRING_LIMIT as u64) {
        return "";
    }
    // SAFETY: loader memory in the direct map, which nothing writes; the length stops at the first NUL.
    let bytes = unsafe { core::slice::from_raw_parts(virt(physical) as *const u8, STRING_LIMIT) };
    let bytes = &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(STRING_LIMIT)];
    core::str::from_utf8(bytes).unwrap_or("")
}

fn string_span(physical: u32) -> (u64, u64) {
    (physical as u64, string(physical).len() as u64 + 1)
}

impl Info {
    /// # Safety
    /// `physical` is what a Multiboot loader left in EBX, and the direct map is live.
    pub unsafe fn at(physical: u32) -> Self {
        assert!(reachable(physical as u64, 120), "the Multiboot information is past the direct map");
        Info { base: physical as u64 }
    }

    fn word(&self, offset: u64) -> u32 {
        // SAFETY: within the structure `at` checked.
        unsafe { core::ptr::read_unaligned(virt(self.base + offset) as *const u32) }
    }

    fn has(&self, flag: u32) -> bool {
        self.word(0) & flag != 0
    }

    pub fn command_line(&self) -> &'static str {
        if self.has(COMMAND_LINE) { string(self.word(16)) } else { "" }
    }

    pub fn loader(&self) -> &'static str {
        if self.has(LOADER_NAME) { string(self.word(64)) } else { "" }
    }

    /// Each module's physical start and end, and the string the loader was given with it.
    pub fn modules(&self) -> impl Iterator<Item = (u64, u64, &'static str)> + use<> {
        let (count, list) = if self.has(MODULES) { (self.word(20) as u64, self.word(24) as u64) } else { (0, 0) };
        assert!(reachable(list, count.saturating_mul(16)), "the Multiboot module list is past the direct map");
        (0..count).map(move |i| {
            // SAFETY: an entry of the list just checked.
            let field = |offset: u64| unsafe { core::ptr::read_unaligned(virt(list + i * 16 + offset) as *const u32) };
            (field(0) as u64, field(4) as u64, string(field(8)))
        })
    }

    /// The BIOS's memory map: base, length and kind (`kind`). Without one, the two sizes a loader always has: the
    /// memory below 640 KiB and the memory from 1 MiB up.
    pub fn memory(&self) -> impl Iterator<Item = (u64, u64, u32)> + use<> {
        let (mut at, end) = if self.has(MEMORY_MAP) {
            let (length, address) = (self.word(44) as u64, self.word(48) as u64);
            assert!(reachable(address, length), "the Multiboot memory map is past the direct map");
            (address, address + length)
        } else {
            (0, 0)
        };
        let sizes = if !self.has(MEMORY_MAP) && self.has(MEMORY) {
            [(0, (self.word(4) as u64) << 10, kind::AVAILABLE), (1 << 20, (self.word(8) as u64) << 10, kind::AVAILABLE)]
        } else {
            [(0, 0, 0); 2]
        };
        let map = core::iter::from_fn(move || {
            if at + 24 > end {
                return None;
            }
            // SAFETY: within the map just checked. Each entry is preceded by its own size, which excludes that word.
            let (size, base, length, kind) = unsafe {
                let p = virt(at) as *const u8;
                (
                    core::ptr::read_unaligned(p as *const u32) as u64,
                    core::ptr::read_unaligned(p.add(4) as *const u64),
                    core::ptr::read_unaligned(p.add(12) as *const u64),
                    core::ptr::read_unaligned(p.add(20) as *const u32),
                )
            };
            at += size.max(20) + 4;
            Some((base, length, kind))
        });
        map.chain(sizes).filter(|&(_, length, _)| length != 0)
    }

    /// The loader's framebuffer, if it set a graphics mode of 32-bit pixels with a byte for each colour: the only
    /// kind the kernel's console and the display service's plain scanout draw on.
    pub fn framebuffer(&self) -> Option<Framebuffer> {
        if !self.has(FRAMEBUFFER) {
            return None;
        }
        let base = self.word(88) as u64 | (self.word(92) as u64) << 32;
        let (pitch, width, height) = (self.word(96), self.word(100), self.word(104));
        let (depth, model) = ((self.word(108) & 0xff) as u8, (self.word(108) >> 8 & 0xff) as u8);
        if model != 1 || depth != 32 || pitch % 4 != 0 || base == 0 || base % 4096 != 0 || base >= 1 << 32 {
            return None;
        }
        // Type 1 is direct colour, with each channel's bit position and width in a byte pair. They start at 112:
        // the specification's table says 110, but in its header file, which GRUB is built from, they are in a union
        // with a 32-bit word, and the compiler aligns that.
        let channel = |offset: u64| ((self.word(offset) & 0xff) as u8, (self.word(offset) >> 8 & 0xff) as u8);
        let format = match (channel(112), channel(114), channel(116)) {
            ((16, 8), (8, 8), (0, 8)) => bootinfo::PixelFormat::Bgr,
            ((0, 8), (8, 8), (16, 8)) => bootinfo::PixelFormat::Rgb,
            _ => return None,
        };
        Some(Framebuffer { base, size: pitch as u64 * height as u64, width, height, stride: pitch / 4, format })
    }

    /// Whether the loader left the display in a graphics mode, of any kind: the text console isn't on screen then.
    pub fn graphics(&self) -> bool {
        self.has(FRAMEBUFFER) && (self.word(108) >> 8 & 0xff) != 2
    }

    /// Every range the loader's data occupies: the structure, its strings and lists, and the modules.
    pub fn reserved(&self, mut each: impl FnMut(u64, u64)) {
        each(self.base, 120);
        if self.has(COMMAND_LINE) {
            let (base, bytes) = string_span(self.word(16));
            each(base, bytes);
        }
        if self.has(LOADER_NAME) {
            let (base, bytes) = string_span(self.word(64));
            each(base, bytes);
        }
        if self.has(MODULES) {
            each(self.word(24) as u64, self.word(20) as u64 * 16);
            for i in 0..self.word(20) as u64 {
                let (base, bytes) = string_span(self.word_at(self.word(24) as u64 + i * 16 + 8));
                each(base, bytes);
            }
        }
        for (start, end, _) in self.modules() {
            each(start, end.saturating_sub(start));
        }
        if self.has(MEMORY_MAP) {
            each(self.word(48) as u64, self.word(44) as u64);
        }
    }

    fn word_at(&self, physical: u64) -> u32 {
        // SAFETY: callers pass addresses inside lists `modules` has checked.
        unsafe { core::ptr::read_unaligned(virt(physical) as *const u32) }
    }
}
