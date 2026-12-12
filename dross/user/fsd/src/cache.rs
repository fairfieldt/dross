//! What was read from the disk, whichever way it was asked for. lwext4 keeps metadata in its block cache but reads file
//! data straight from the device, a 1 KiB read(2) as one small command (results/selfhost-perf/prof3), and a mapped file's
//! memory goes with its last mapping, so without this every program run reads the same libraries again.
//! All reads and writes pass through `Disk::blocks` and nothing else writes to the volume, so nothing here goes stale.
use alloc::vec::Vec;
use dross_abi::vm;
use dross_rt::sys;

/// Runs of this length are read and kept together, so small reads along a file share one command.
pub const CHUNK: u64 = 64 << 10;
/// The cache's memory is taken an arena at a time as it fills, and pinned from then on. A 32-bit machine has at most
/// 512 MiB (the kernel's direct map), and the first such machine 112 MB: its arenas are 2 MiB, and it has one
/// (`LARGEST`).
#[cfg(target_pointer_width = "64")]
const ARENA: u64 = 64 << 20;
#[cfg(target_pointer_width = "32")]
const ARENA: u64 = 2 << 20;
/// The most this holds, once read: nothing asks for it back, so a share of the machine that a program won't miss.
/// A kernel build reads 590 MiB (results/selfhost-perf/lad5), the toolchain's libraries most of it; results/selfhost-perf/cap
/// has what less costs it.
const MACHINE_SHARE: u64 = 32;
/// At least one arena, whatever the share comes to.
const SMALLEST: u64 = ARENA;
/// At most: on a 32-bit machine, one arena. The 112 MB VAIO's share was 3.5 MiB, in two arenas, and the first program
/// read from the disk after the boot (Python's 5 MB terminal on vaio-vm) pinned the second for the session: 2 MiB less
/// for apps, for a cache that a program larger than it, read from its start, goes through without finding its own
/// first chunks again (results/vaio-c1msx-memfit-20261212).
#[cfg(target_pointer_width = "64")]
const LARGEST: u64 = 1 << 30;
#[cfg(target_pointer_width = "32")]
const LARGEST: u64 = ARENA;
const NONE: u32 = u32::MAX;

struct Slot {
    chunk: u64,
    next: u32,
    used: bool,
}

pub struct Cache {
    /// The first slot of each hash chain.
    buckets: Vec<u32>,
    slots: Vec<Slot>,
    arenas: Vec<*mut u8>,
    capacity: usize,
    hand: usize,
}

impl Cache {
    pub fn new() -> Cache {
        let capacity = ((sys::memory_total() / MACHINE_SHARE).clamp(SMALLEST, LARGEST) / CHUNK) as usize;
        Cache {
            buckets: alloc::vec![NONE; (capacity * 2).next_power_of_two()],
            slots: Vec::new(),
            arenas: Vec::new(),
            capacity,
            hand: 0,
        }
    }
    fn bucket(&self, chunk: u64) -> usize {
        (chunk.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize & (self.buckets.len() - 1)
    }
    fn memory(&self, slot: usize) -> *mut u8 {
        let per_arena = (ARENA / CHUNK) as usize;
        // SAFETY: a slot only exists once its arena does, and its chunk is inside it.
        unsafe { self.arenas[slot / per_arena].add(slot % per_arena * CHUNK as usize) }
    }
    fn find(&self, chunk: u64) -> Option<usize> {
        let mut at = self.buckets[self.bucket(chunk)];
        while at != NONE {
            let slot = &self.slots[at as usize];
            if slot.chunk == chunk {
                return Some(at as usize);
            }
            at = slot.next;
        }
        None
    }
    pub fn holds(&self, chunk: u64) -> bool {
        self.find(chunk).is_some()
    }
    /// The chunk's bytes, if they are here.
    pub fn get(&mut self, chunk: u64) -> Option<*const u8> {
        let slot = self.find(chunk)?;
        self.slots[slot].used = true;
        Some(self.memory(slot))
    }
    fn unlink(&mut self, slot: usize) {
        let (bucket, next) = (self.bucket(self.slots[slot].chunk), self.slots[slot].next);
        let mut at = self.buckets[bucket];
        if at as usize == slot {
            self.buckets[bucket] = next;
            return;
        }
        while at != NONE {
            let current = at as usize;
            at = self.slots[current].next;
            if at as usize == slot {
                self.slots[current].next = next;
                return;
            }
        }
    }
    /// A slot to fill: a new one, or the next one not used since the hand last passed.
    fn free_slot(&mut self) -> Option<usize> {
        if self.slots.len() < self.capacity {
            let slot = self.slots.len();
            let per_arena = (ARENA / CHUNK) as usize;
            if slot / per_arena == self.arenas.len() {
                let memory = sys::mem_create(ARENA, 0).ok();
                let mapped = memory.and_then(|memory| sys::vm_map(memory, 0, ARENA, 0, vm::READ | vm::WRITE).ok());
                match mapped {
                    Some(at) => self.arenas.push(at as *mut u8),
                    // No more to be had: this much will do.
                    None => self.capacity = slot,
                }
            }
            if self.slots.len() < self.capacity {
                self.slots.push(Slot { chunk: u64::MAX, next: NONE, used: false });
                return Some(slot);
            }
        }
        if self.slots.is_empty() {
            return None;
        }
        loop {
            let slot = self.hand;
            self.hand = (slot + 1) % self.slots.len();
            if !core::mem::take(&mut self.slots[slot].used) {
                self.unlink(slot);
                return Some(slot);
            }
        }
    }
    /// Keeps a chunk just read, which isn't here yet.
    pub fn put(&mut self, chunk: u64, bytes: *const u8) {
        let Some(slot) = self.free_slot() else { return };
        // SAFETY: `bytes` is a whole chunk, and a slot's memory isn't what was read into.
        unsafe { core::ptr::copy_nonoverlapping(bytes, self.memory(slot), CHUNK as usize) };
        let bucket = self.bucket(chunk);
        self.slots[slot] = Slot { chunk, next: self.buckets[bucket], used: true };
        self.buckets[bucket] = slot as u32;
    }
    /// Bytes at `offset` in a chunk have reached the disk.
    pub fn wrote(&mut self, chunk: u64, offset: usize, bytes: *const u8, len: usize) {
        if let Some(slot) = self.find(chunk) {
            // SAFETY: `offset + len` is within a chunk, and the source is the caller's.
            unsafe { core::ptr::copy_nonoverlapping(bytes, self.memory(slot).add(offset), len) };
        }
    }
    /// What the disk holds for this chunk is no longer known.
    pub fn forget(&mut self, chunk: u64) {
        if let Some(slot) = self.find(chunk) {
            self.unlink(slot);
            // Unreachable, and the first the hand takes.
            self.slots[slot].chunk = u64::MAX;
            self.slots[slot].next = NONE;
            self.slots[slot].used = false;
        }
    }
}
