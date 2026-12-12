//! The compressed store: the contents of pages reclaim took out of memory (`reclaim.rs`), each an LZ4 block
//! (`pagecomp`) in a slot of a frame the kernel holds for the store. A frame's slots are all one size, from half a
//! page to 64 bytes in 25 classes, and a block takes the smallest slot that holds it and its 2-byte length, so a slot
//! wastes at most the step to the next class (about 6%). A page that doesn't compress to half a page isn't stored: it
//! would save nothing.
//!
//! A frame goes back to the allocator when its last slot is freed. Nothing moves a block once stored (a handle names
//! its frame and slot), so a store that empties unevenly keeps partly used frames; `stats` says how full they are.
//!
//! The store's frames come straight from the frame allocator, never through `memory::allocate`'s reclaim: that can
//! drop memory, whose stored pages free their slots here.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

use crate::mem;

const PAGE: usize = 4096;
/// Slots per frame, by class.
const SLOTS: [u8; 25] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 18, 20, 22, 24, 28, 32, 36, 40, 48, 56, 64];
const CLASSES: usize = SLOTS.len();
/// The largest block kept: what half a page holds beside its length.
pub const MOST: usize = slot_bytes(0) - 2;

const fn slot_bytes(class: usize) -> usize {
    (PAGE / SLOTS[class] as usize) & !7
}

struct Frame {
    /// 0: an entry free for another frame.
    phys: u64,
    class: u8,
    /// A bit per slot in use.
    used: u64,
}

struct Store {
    frames: Vec<Frame>,
    /// Entries of `frames` with no frame.
    unused: Vec<u32>,
    /// By class, entries that may have a free slot: one is checked when taken.
    partial: [Vec<u32>; CLASSES],
}

static STORE: Mutex<Store> = Mutex::new(Store {
    frames: Vec::new(),
    unused: Vec::new(),
    partial: [const { Vec::new() }; CLASSES],
});

/// Blocks stored, the bytes they take in their slots, and the store's frames.
static BLOCKS: AtomicU64 = AtomicU64::new(0);
static SLOT_BYTES: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

fn full(class: u8) -> u64 {
    let slots = SLOTS[class as usize] as u32;
    if slots == 64 { u64::MAX } else { (1u64 << slots) - 1 }
}

/// Stores `block` (at most `MOST` bytes) and returns its handle (never 0), or None if the store can't take it: no
/// frame or no kernel heap for its index.
pub fn put(block: &[u8]) -> Option<u64> {
    if block.len() > MOST {
        return None;
    }
    let class = (0..CLASSES).rev().find(|&c| slot_bytes(c) >= block.len() + 2)? as u8;
    let mut store = STORE.lock();
    let id = loop {
        match store.partial[class as usize].last().copied() {
            Some(id) => {
                let frame = &store.frames[id as usize];
                if frame.phys != 0 && frame.class == class && frame.used != full(class) {
                    break id;
                }
                store.partial[class as usize].pop();
            }
            None => {
                // A new frame, at an entry of its own, listed as partly used.
                store.partial[class as usize].try_reserve(1).ok()?;
                let reuse = store.unused.pop();
                if reuse.is_none() {
                    store.frames.try_reserve(1).ok()?;
                }
                let Some(phys) = mem::alloc_phys(1, PAGE as u64, u64::MAX) else {
                    if let Some(id) = reuse {
                        store.unused.push(id);
                    }
                    return None;
                };
                FRAMES.fetch_add(1, Ordering::Relaxed);
                let frame = Frame { phys, class, used: 0 };
                let id = match reuse {
                    Some(id) => {
                        store.frames[id as usize] = frame;
                        id
                    }
                    None => {
                        store.frames.push(frame);
                        (store.frames.len() - 1) as u32
                    }
                };
                store.partial[class as usize].push(id);
                break id;
            }
        }
    };
    let frame = &mut store.frames[id as usize];
    let slot = (!frame.used).trailing_zeros() as usize;
    frame.used |= 1 << slot;
    let at = mem::virt(frame.phys) as usize + slot * slot_bytes(class as usize);
    if frame.used == full(class) {
        store.partial[class as usize].pop();
    }
    drop(store);
    // SAFETY: this slot of a frame the store holds, which is ours until `free`, in the direct map.
    unsafe {
        let slot = core::slice::from_raw_parts_mut(at as *mut u8, block.len() + 2);
        slot[..2].copy_from_slice(&(block.len() as u16).to_le_bytes());
        slot[2..].copy_from_slice(block);
    }
    BLOCKS.fetch_add(1, Ordering::Relaxed);
    SLOT_BYTES.fetch_add(slot_bytes(class as usize) as u64, Ordering::Relaxed);
    Some(((id as u64) << 6 | slot as u64) + 1)
}

/// Where `handle`'s slot is, and its size.
fn locate(store: &Store, handle: u64) -> (u64, usize, usize) {
    let (id, slot) = (((handle - 1) >> 6) as usize, ((handle - 1) & 63) as usize);
    let frame = &store.frames[id];
    assert!(frame.phys != 0 && frame.used & 1 << slot != 0, "store: handle {handle:#x} names no stored block");
    (frame.phys, slot, frame.class as usize)
}

/// Decompresses `handle`'s block into `page`. The block stays stored until `free`.
pub fn get(handle: u64, page: &mut [u8; PAGE]) {
    let (phys, slot, class) = locate(&STORE.lock(), handle);
    // SAFETY: the slot stays the handle's until `free`, which its one holder hasn't called.
    let slot = unsafe {
        core::slice::from_raw_parts(
            (mem::virt(phys) as usize + slot * slot_bytes(class)) as *const u8,
            slot_bytes(class),
        )
    };
    let length = u16::from_le_bytes([slot[0], slot[1]]) as usize;
    if let Err(error) = pagecomp::decompress(&slot[2..2 + length.min(slot.len() - 2)], page) {
        // Only the store writes its frames: this is a kernel bug or memory gone bad, and the page's contents are lost.
        panic!("store: block {handle:#x} of {length} bytes doesn't decompress: {error:?}");
    }
}

/// Frees `handle`'s slot, and its frame with its last slot.
pub fn free(handle: u64) {
    let mut store = STORE.lock();
    let (phys, slot, class) = locate(&store, handle);
    let id = ((handle - 1) >> 6) as u32;
    let frame = &mut store.frames[id as usize];
    let was_full = frame.used == full(class as u8);
    frame.used &= !(1 << slot);
    BLOCKS.fetch_sub(1, Ordering::Relaxed);
    SLOT_BYTES.fetch_sub(slot_bytes(class) as u64, Ordering::Relaxed);
    if frame.used == 0 {
        frame.phys = 0;
        mem::free_phys(phys, 1);
        FRAMES.fetch_sub(1, Ordering::Relaxed);
        // Without room to list the entry it stays unused; its stale listing in `partial` is skipped when taken.
        if store.unused.try_reserve(1).is_ok() {
            store.unused.push(id);
        }
    } else if was_full && store.partial[class].try_reserve(1).is_ok() {
        store.partial[class].push(id);
    }
}

/// Blocks stored, the bytes of their slots, and the store's frames (bytes).
pub fn stats() -> (u64, u64, u64) {
    (
        BLOCKS.load(Ordering::Relaxed),
        SLOT_BYTES.load(Ordering::Relaxed),
        FRAMES.load(Ordering::Relaxed) * PAGE as u64,
    )
}

#[cfg(feature = "audit-test")]
pub fn audit_test() {
    let before = stats();
    let mut handles = Vec::new();
    // On the heap: a kernel stack has no room for these.
    let mut table = alloc::boxed::Box::new([0u16; pagecomp::TABLE]);
    let mut block = alloc::vec![0u8; MOST];
    let mut back = alloc::boxed::Box::new([0u8; PAGE]);
    // Pages of noise and then zeroes: their blocks run through every class, and many of the smallest fill frames.
    let mut seed = 0x2545_f491u32;
    for noise in (0..MOST - 40).step_by(37).chain(core::iter::repeat_n(0, 200)) {
        let mut page = alloc::boxed::Box::new([0u8; PAGE]);
        for b in page[..noise].iter_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *b = (seed >> 24) as u8;
        }
        let n = pagecomp::compress(&page, &mut table, &mut block).expect("half noise compresses");
        let handle = put(&block[..n]).expect("store has room");
        handles.push((handle, page));
    }
    for (handle, page) in handles.iter().step_by(2) {
        get(*handle, &mut back);
        assert!(*back == **page, "stored page differs");
    }
    for (handle, _) in handles.iter().step_by(2) {
        free(*handle);
    }
    for (handle, page) in handles.iter().skip(1).step_by(2) {
        get(*handle, &mut back);
        assert!(*back == **page, "stored page differs after its neighbours were freed");
        free(*handle);
    }
    assert_eq!(stats(), before, "store gave back every frame");
    crate::println!("store: {} blocks in every class stored, read back and freed", handles.len());
}
