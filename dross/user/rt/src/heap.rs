//! The program heap. Small allocations come from arenas that are added as needed and kept. A large one is a memory
//! object of its own, returned to the kernel when freed. Running out of the program's memory account fails the
//! allocation, so `try_reserve` reports it.
use crate::{Lock, sys};
use core::{
    alloc::{GlobalAlloc, Layout},
    ptr::{self, NonNull},
    sync::atomic::{AtomicUsize, Ordering},
};
use dross_abi::vm;
use linked_list_allocator::Heap;

const ARENA: usize = 16 << 20;
const MAX_ARENAS: usize = 64;
const LARGE: usize = 1 << 20;
const PAGE: usize = 4096;

struct Arenas {
    heaps: [Heap; MAX_ARENAS],
    count: usize,
}

impl Arenas {
    /// False if there is no room for another of `size` bytes.
    fn add(&mut self, size: usize) -> bool {
        if self.count == MAX_ARENAS {
            return false;
        }
        let Some(at) = map(size) else { return false };
        // SAFETY: a fresh private mapping, used for nothing else.
        unsafe { self.heaps[self.count].init(at, size) };
        self.count += 1;
        true
    }
}

pub struct ProgramHeap {
    arenas: Lock<Arenas>,
    large_bytes: AtomicUsize,
}

fn page_rounded(size: usize) -> usize {
    (size + PAGE - 1) & !(PAGE - 1)
}

fn is_large(layout: Layout) -> bool {
    layout.size() >= LARGE && layout.align() <= PAGE
}

/// Fresh zeroed pages. The mapping keeps the memory object alive.
fn map(size: usize) -> Option<*mut u8> {
    let memory = sys::mem_create(size as u64, 0).ok()?;
    let at = sys::vm_map(memory, 0, size as u64, 0, vm::READ | vm::WRITE);
    let _ = sys::close(memory);
    at.ok().map(|at| at as *mut u8)
}

impl ProgramHeap {
    pub const fn new() -> Self {
        Self {
            arenas: Lock::new(Arenas { heaps: [const { Heap::empty() }; MAX_ARENAS], count: 0 }),
            large_bytes: AtomicUsize::new(0),
        }
    }

    pub fn add_first_arena(&self) -> bool {
        self.arenas.with(|a| a.add(ARENA))
    }

    /// Bytes currently allocated.
    pub fn used(&self) -> usize {
        let small = self.arenas.with(|a| a.heaps[..a.count].iter().map(Heap::used).sum::<usize>());
        small + self.large_bytes.load(Ordering::Relaxed)
    }

    fn alloc_large(&self, layout: Layout) -> *mut u8 {
        let size = page_rounded(layout.size());
        let Some(at) = map(size) else { return ptr::null_mut() };
        self.large_bytes.fetch_add(size, Ordering::Relaxed);
        at
    }
}

// SAFETY: blocks come from distinct arena allocations or fresh mappings, sized and aligned for their layouts.
unsafe impl GlobalAlloc for ProgramHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_large(layout) {
            return self.alloc_large(layout);
        }
        self.arenas.with(|a| {
            let count = a.count;
            for heap in a.heaps[..count].iter_mut().rev() {
                if let Ok(block) = heap.allocate_first_fit(layout) {
                    return block.as_ptr();
                }
            }
            // Only an over-aligned block can need more than one arena's bytes.
            if !a.add(ARENA.max(page_rounded(layout.size() + layout.align()))) {
                return ptr::null_mut();
            }
            a.heaps[count].allocate_first_fit(layout).map_or(ptr::null_mut(), NonNull::as_ptr)
        })
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        if is_large(layout) {
            let size = page_rounded(layout.size());
            self.large_bytes.fetch_sub(size, Ordering::Relaxed);
            let _ = sys::vm_unmap(block as u64, size as u64);
            return;
        }
        self.arenas.with(|a| {
            let count = a.count;
            let heap = a.heaps[..count].iter_mut().find(|h| (h.bottom()..h.top()).contains(&block));
            // SAFETY: the caller allocated this block with this layout, from this arena.
            unsafe { heap.expect("freed block in an arena").deallocate(NonNull::new_unchecked(block), layout) };
        });
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_large(layout) {
            // The kernel zeroes a memory object when creating it.
            return self.alloc_large(layout);
        }
        // SAFETY: the caller's layout, passed on; the block is `layout.size()` writable bytes.
        unsafe {
            let block = self.alloc(layout);
            if !block.is_null() {
                ptr::write_bytes(block, 0, layout.size());
            }
            block
        }
    }
}
