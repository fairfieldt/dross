//! Fonts as shared read-only memory objects on dross.
#![no_std]
extern crate alloc;
use alloc::{string::String, vec::Vec};
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
use oscar_text::TextSystem;

/// Maps a read-only file object for the life of the process. Every program mapping the same
/// object shares its pages, and the bytes stay out of the heap.
///
/// The object's bytes must not change: whoever delegates it closes every writable handle first.
pub fn map_font(handle: Handle) -> Result<&'static [u8], Error> {
    let len = sys::mem_size(handle)?;
    if len == 0 {
        return Ok(&[]);
    }
    let at = sys::vm_map(handle, 0, len, 0, dross_abi::vm::READ)?;
    // SAFETY: the kernel validated a live read-only mapping of `len` bytes that is never
    // unmapped, and the delegating supervisor holds no writable handle to it.
    Ok(unsafe { core::slice::from_raw_parts(at as *const u8, len as usize) })
}

/// The fonts in the bootstrap's `fonts-pack`, if it has one: an image's fonts as one file in its root
/// (desktop/tools/desktop_graph.py), mapped once, by name.
pub fn packed_fonts(bootstrap: &Bootstrap) -> Vec<(&'static str, &'static [u8])> {
    let Some(bytes) = bootstrap.handle("fonts-pack").and_then(|handle| map_font(handle).ok()) else {
        return Vec::new();
    };
    oscar_desktop::pack::unpack(bytes).unwrap_or_default()
}

/// Registers every font the program has: those of the resource service, through its `resources` view (an app's
/// reach), or, for a program started without one, each `file/NAME` that holds a font and those in its `fonts-pack`.
/// Returns the names of those that hold no font or can't be mapped.
pub fn register_fonts(system: &mut TextSystem, bootstrap: &Bootstrap) -> Vec<String> {
    let mut rejected = Vec::new();
    if let Some(mut resources) = oscar_resources::client::Resources::new(bootstrap) {
        for name in resources.list(FONTS) {
            match resources.bytes(&name) {
                Some(bytes) if !system.register(bytes).is_empty() => {}
                _ => rejected.push(String::from(&name[FONTS.len()..])),
            }
        }
    }
    for (name, bytes) in packed_fonts(bootstrap) {
        if system.register(bytes).is_empty() {
            rejected.push(String::from(name));
        }
    }
    for (name, handle) in &bootstrap.handles {
        let Some(file) = name.strip_prefix("file/") else {
            continue;
        };
        match map_font(*handle) {
            Ok(bytes) if !system.register(bytes).is_empty() => {}
            _ => rejected.push(String::from(file)),
        }
    }
    rejected
}

/// Where the resource service keeps the fonts.
pub const FONTS: &str = "fonts/";
