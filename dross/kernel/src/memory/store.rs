//! The compressed store: the contents of pages reclaim took out of memory (`reclaim.rs`), each an LZ4 block
//! (`pagecomp`) in a slot of a group of frames the kernel holds for the store. A group's slots are all one size, and a
//! block takes the smallest slot that holds it and its 2-byte length. Up to half a page, a group is one frame cut into
//! 2 to 64 slots, in steps of about 6%. Above that, a slot spans frames: a group of 2 to 5 frames (not contiguous) holds
//! a few slots end to end, some across a frame's end, as Linux's zsmalloc does, up to `MOST` (four fifths of a page,
//! where zsmalloc stops too). A page that doesn't compress that far isn't stored: it would save too little.
//!
//! A group goes back to the allocator when its last slot is freed. Nothing moves a block once stored (a handle names
//! its group and slot), so a store that empties unevenly keeps partly used groups; `stats` says how full they are.
//!
//! The store's frames come straight from the frame allocator, never through `memory::allocate`'s reclaim: that can
//! drop memory, whose stored pages free their slots here.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use spin::Mutex;

use crate::mem;

const PAGE: usize = 4096;
/// The classes, by slot size: (slots, frames) per group. Single frames to half a page, then groups whose slots span
/// frames, each about 5% larger than the last.
const CLASSES: [(u8, u8); 31] = [
    (64, 1), (56, 1), (48, 1), (40, 1), (36, 1), (32, 1), (28, 1), (24, 1), (22, 1), (20, 1), (18, 1), (16, 1),
    (14, 1), (13, 1), (12, 1), (11, 1), (10, 1), (9, 1), (8, 1), (7, 1), (6, 1), (5, 1), (4, 1), (3, 1), (2, 1),
    (7, 4), (5, 3), (3, 2), (7, 5), (4, 3), (5, 4),
];
/// The most frames a group has.
const SPAN: usize = 5;
/// The largest block kept: what the largest slot holds beside its length.
pub const MOST: usize = slot_bytes(CLASSES.len() - 1) - 2;

const fn slot_bytes(class: usize) -> usize {
    (CLASSES[class].1 as usize * PAGE / CLASSES[class].0 as usize) & !7
}

struct Group {
    /// Its frames' numbers (physical address / PAGE); the first 0: an entry free for another group.
    frames: [u32; SPAN],
    class: u8,
    /// A bit per slot in use.
    used: u64,
}

impl Group {
    /// Slot `slot`'s first `len` bytes: (address in the direct map, bytes) in its first frame, and in the next.
    fn parts(&self, slot: usize, len: usize) -> [(usize, usize); 2] {
        let at = slot * slot_bytes(self.class as usize);
        let (frame, offset) = (at / PAGE, at % PAGE);
        let first = len.min(PAGE - offset);
        let virt = |i: usize| mem::virt(self.frames[i] as u64 * PAGE as u64) as usize;
        let second = if len > first { (virt(frame + 1), len - first) } else { (0, 0) };
        [(virt(frame) + offset, first), second]
    }
}

struct Store {
    groups: Vec<Group>,
    /// Entries of `groups` with no frames.
    unused: Vec<u32>,
    /// By class, entries that may have a free slot: one is checked when taken.
    partial: [Vec<u32>; CLASSES.len()],
}

static STORE: Mutex<Store> = Mutex::new(Store {
    groups: Vec::new(),
    unused: Vec::new(),
    partial: [const { Vec::new() }; CLASSES.len()],
});

/// A block that spans frames, gathered whole to decompress.
static GATHER: Mutex<[u8; MOST + 2]> = Mutex::new([0; MOST + 2]);

/// Blocks stored, the bytes they take in their slots, and the store's frames.
static BLOCKS: AtomicU64 = AtomicU64::new(0);
static SLOT_BYTES: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

fn full(class: u8) -> u64 {
    let slots = CLASSES[class as usize].0 as u32;
    if slots == 64 { u64::MAX } else { (1u64 << slots) - 1 }
}

/// A new group of `class`'s frames, or None if the allocator hasn't them all.
fn group(class: u8) -> Option<Group> {
    let mut frames = [0u32; SPAN];
    let count = CLASSES[class as usize].1 as usize;
    for i in 0..count {
        match mem::alloc_phys(1, PAGE as u64, u64::MAX) {
            Some(phys) => frames[i] = (phys / PAGE as u64) as u32,
            None => {
                for &frame in &frames[..i] {
                    mem::free_phys(frame as u64 * PAGE as u64, 1);
                }
                return None;
            }
        }
    }
    FRAMES.fetch_add(count as u64, Ordering::Relaxed);
    Some(Group { frames, class, used: 0 })
}

/// Stores `block` (at most `MOST` bytes) and returns its handle (never 0), or None if the store can't take it: no
/// frames or no kernel heap for its index.
pub fn put(block: &[u8]) -> Option<u64> {
    if block.len() > MOST {
        return None;
    }
    let class = (0..CLASSES.len()).find(|&c| slot_bytes(c) >= block.len() + 2)? as u8;
    let mut store = STORE.lock();
    let id = loop {
        match store.partial[class as usize].last().copied() {
            Some(id) => {
                let group = &store.groups[id as usize];
                if group.frames[0] != 0 && group.class == class && group.used != full(class) {
                    break id;
                }
                store.partial[class as usize].pop();
            }
            None => {
                // A new group, at an entry of its own, listed as partly used.
                store.partial[class as usize].try_reserve(1).ok()?;
                let reuse = store.unused.pop();
                if reuse.is_none() {
                    store.groups.try_reserve(1).ok()?;
                }
                let Some(group) = group(class) else {
                    if let Some(id) = reuse {
                        store.unused.push(id);
                    }
                    return None;
                };
                let id = match reuse {
                    Some(id) => {
                        store.groups[id as usize] = group;
                        id
                    }
                    None => {
                        store.groups.push(group);
                        (store.groups.len() - 1) as u32
                    }
                };
                store.partial[class as usize].push(id);
                break id;
            }
        }
    };
    let group = &mut store.groups[id as usize];
    let slot = (!group.used).trailing_zeros() as usize;
    group.used |= 1 << slot;
    let parts = group.parts(slot, block.len() + 2);
    if group.used == full(class) {
        store.partial[class as usize].pop();
    }
    drop(store);
    let mut bytes = (block.len() as u16).to_le_bytes().into_iter().chain(block.iter().copied());
    for (at, len) in parts {
        // SAFETY: this slot of a group the store holds, which is ours until `free`, in the direct map.
        let part = unsafe { core::slice::from_raw_parts_mut(at as *mut u8, len) };
        part.iter_mut().zip(&mut bytes).for_each(|(to, from)| *to = from);
    }
    BLOCKS.fetch_add(1, Ordering::Relaxed);
    SLOT_BYTES.fetch_add(slot_bytes(class as usize) as u64, Ordering::Relaxed);
    Some(((id as u64) << 6 | slot as u64) + 1)
}

/// The parts of `handle`'s whole slot (`Group::parts`).
fn locate(handle: u64) -> [(usize, usize); 2] {
    let store = STORE.lock();
    let (id, slot) = (((handle - 1) >> 6) as usize, ((handle - 1) & 63) as usize);
    let group = &store.groups[id];
    assert!(group.frames[0] != 0 && group.used & 1 << slot != 0, "store: handle {handle:#x} names no stored block");
    group.parts(slot, slot_bytes(group.class as usize))
}

/// Decompresses `handle`'s block into `page`. The block stays stored until `free`.
pub fn get(handle: u64, page: &mut [u8; PAGE]) {
    let [first, second] = locate(handle);
    // SAFETY: the slot stays the handle's until `free`, which its one holder hasn't called.
    let head = unsafe { core::slice::from_raw_parts(first.0 as *const u8, first.1) };
    let length = u16::from_le_bytes([head[0], head[1]]) as usize;
    let end = (2 + length).min(first.1 + second.1);
    let result = if end <= first.1 {
        pagecomp::decompress(&head[2..end], page)
    } else {
        let mut gather = GATHER.lock();
        gather[..first.1].copy_from_slice(head);
        // SAFETY: as above, the slot's part in the group's next frame.
        let tail = unsafe { core::slice::from_raw_parts(second.0 as *const u8, second.1) };
        gather[first.1..end].copy_from_slice(&tail[..end - first.1]);
        pagecomp::decompress(&gather[2..end], page)
    };
    if let Err(error) = result {
        // Only the store writes its frames: this is a kernel bug or memory gone bad, and the page's contents are lost.
        panic!("store: block {handle:#x} of {length} bytes doesn't decompress: {error:?}");
    }
}

/// Frees `handle`'s slot, and its group's frames with its last slot.
pub fn free(handle: u64) {
    let mut store = STORE.lock();
    let (id, slot) = (((handle - 1) >> 6) as u32, ((handle - 1) & 63) as usize);
    let group = &mut store.groups[id as usize];
    assert!(group.frames[0] != 0 && group.used & 1 << slot != 0, "store: handle {handle:#x} names no stored block");
    let class = group.class as usize;
    let was_full = group.used == full(class as u8);
    group.used &= !(1 << slot);
    BLOCKS.fetch_sub(1, Ordering::Relaxed);
    SLOT_BYTES.fetch_sub(slot_bytes(class) as u64, Ordering::Relaxed);
    if group.used == 0 {
        let count = CLASSES[class].1 as usize;
        for &frame in &group.frames[..count] {
            mem::free_phys(frame as u64 * PAGE as u64, 1);
        }
        group.frames = [0; SPAN];
        FRAMES.fetch_sub(count as u64, Ordering::Relaxed);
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
    // Each class's slots fit its group, and each class's are larger than the last's.
    for class in 0..CLASSES.len() {
        let (slots, frames) = CLASSES[class];
        assert!(slots <= 64 && frames as usize <= SPAN && slots as usize * slot_bytes(class) <= frames as usize * PAGE);
        assert!(class == 0 || slot_bytes(class) > slot_bytes(class - 1));
    }
    let before = stats();
    let mut handles = Vec::new();
    // On the heap: a kernel stack has no room for these.
    let mut table = alloc::boxed::Box::new([0u16; pagecomp::TABLE]);
    let mut block = alloc::vec![0u8; PAGE];
    let mut back = alloc::boxed::Box::new([0u8; PAGE]);
    // Pages of noise and then zeroes: their blocks run through every class, the spanning ones across their frames'
    // ends, and many of the smallest fill groups.
    let mut seed = 0x2545_f491u32;
    for noise in (0..MOST - 40).step_by(29).chain(core::iter::repeat_n(0, 200)) {
        let mut page = alloc::boxed::Box::new([0u8; PAGE]);
        for b in page[..noise].iter_mut() {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *b = (seed >> 24) as u8;
        }
        let n = pagecomp::compress(&page, &mut table, &mut block).expect("noise to four fifths compresses");
        if n > MOST {
            continue;
        }
        let handle = put(&block[..n]).expect("store has room");
        handles.push((handle, page));
    }
    assert!(handles.len() > 300);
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
