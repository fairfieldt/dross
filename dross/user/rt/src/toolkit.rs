//! The shared toolkit native desktop programs are linked against (desktop/tools/toolkit.py): which toolkit a program
//! names (its `Dross` TOOLKIT_NOTE) and which one a toolkit is (its TOOLKIT_ID_NOTE), for a spawner that lends it
//! (sys::spawn_with_toolkit) and may have more than one to choose from.
use crate::{Handle, sys};
use dross_abi::layout::{TOOLKIT_ID_BYTES, TOOLKIT_ID_NOTE, TOOLKIT_NOTE};

/// A toolkit's identity, as both notes give it.
pub type Identity = [u8; TOOLKIT_ID_BYTES];

/// The toolkit the program held by `image` was linked against: None for one linked against none, or not readable.
pub fn needed(image: Handle) -> Option<Identity> {
    mapped_note(image, TOOLKIT_NOTE)
}

/// The identity of the toolkit held by `image`.
pub fn identity(image: Handle) -> Option<Identity> {
    mapped_note(image, TOOLKIT_ID_NOTE)
}

/// `identity` as 32 lowercase hex digits, as a toolkit's file name has it (`oscar-toolkit.HEX`).
pub fn hex(identity: &Identity) -> alloc::string::String {
    identity.iter().map(|byte| alloc::format!("{byte:02x}")).collect()
}

fn mapped_note(image: Handle, kind: u32) -> Option<Identity> {
    let size = sys::mem_size(image).ok()?;
    let at = sys::vm_map(image, 0, size, 0, dross_abi::vm::READ).ok()?;
    // SAFETY: the read-only mapping just made holds `size` bytes, and is gone only after the slice.
    let found = note(unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }, kind);
    let _ = sys::vm_unmap(at, size);
    found
}

/// The identity in the `Dross` note of `kind` (TOOLKIT_NOTE or TOOLKIT_ID_NOTE) in the PT_NOTE segments of `elf`, a
/// little-endian ELF32 or ELF64 executable.
pub fn note(elf: &[u8], kind: u32) -> Option<Identity> {
    let bytes = |at: u64, n: u64| elf.get(usize::try_from(at).ok()?..usize::try_from(at.checked_add(n)?).ok()?);
    let u16_at = |at: u64| bytes(at, 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |at: u64| bytes(at, 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let u64_at = |at: u64| bytes(at, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
    if elf.get(..4)? != b"\x7fELF" || *elf.get(5)? != 1 {
        return None;
    }
    let wide = match *elf.get(4)? {
        1 => false,
        2 => true,
        _ => return None,
    };
    let (phoff, phentsize, phnum) = if wide {
        (u64_at(32)?, u16_at(54)?, u16_at(56)?)
    } else {
        (u64::from(u32_at(28)?), u16_at(42)?, u16_at(44)?)
    };
    for i in 0..u64::from(phnum) {
        let ph = phoff.checked_add(i * u64::from(phentsize))?;
        if u32_at(ph)? != 4 {
            continue;
        }
        let (offset, filesz) = if wide {
            (u64_at(ph + 8)?, u64_at(ph + 32)?)
        } else {
            (u64::from(u32_at(ph + 4)?), u64::from(u32_at(ph + 16)?))
        };
        let notes = bytes(offset, filesz)?;
        let mut at = 0usize;
        while at + 12 <= notes.len() {
            let word = |o: usize| u32::from_le_bytes(notes[o..o + 4].try_into().unwrap()) as usize;
            let (name, description, found) = (word(at), word(at + 4), word(at + 8) as u32);
            let named = at + 12;
            let described = named.checked_add(name.next_multiple_of(4))?;
            let next = described.checked_add(description.next_multiple_of(4))?;
            if next > notes.len() {
                break;
            }
            if name == 6 && &notes[named..named + 6] == b"Dross\0" && found == kind && description == TOOLKIT_ID_BYTES {
                return notes[described..described + TOOLKIT_ID_BYTES].try_into().ok();
            }
            at = next;
        }
    }
    None
}
