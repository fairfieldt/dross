//! Narrow FFI surface; lwext4 descriptors stay in C. The server calls it serially.
use core::ffi::{c_char, c_int, c_void};
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Info {
    pub inode: u64,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub links: u32,
}
#[repr(C)]
#[derive(Default)]
pub struct Stat {
    pub size: u64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime: u32,
}
#[repr(C)]
pub struct DirEntry {
    pub inode: u32,
    pub length: u16,
    pub name_length: u8,
    pub kind: u8,
    pub name: [u8; 255],
}
unsafe extern "C" {
    pub fn oscar_info(path: *const c_char, info: *mut Info) -> c_int;
    pub fn oscar_link(path: *const c_char, next: *const c_char) -> c_int;
    pub fn oscar_open(path: *const c_char, flags: c_int, fd: *mut c_int) -> c_int;
    pub fn oscar_close(fd: c_int) -> c_int;
    pub fn oscar_dup(fd: c_int, copy: *mut c_int) -> c_int;
    pub fn oscar_open_inode(inode: u32, flags: c_int, fd: *mut c_int) -> c_int;
    pub fn oscar_inode_info(inode: u32, info: *mut Info) -> c_int;
    pub fn oscar_fd_info(fd: c_int, info: *mut Info) -> c_int;
    pub fn oscar_fd_read(
        fd: c_int,
        off: u64,
        buf: *mut c_void,
        len: usize,
        done: *mut usize,
    ) -> c_int;
    pub fn oscar_fd_write(
        fd: c_int,
        off: u64,
        buf: *const c_void,
        len: usize,
        done: *mut usize,
        end: *mut u64,
    ) -> c_int;
    pub fn oscar_fd_truncate(fd: c_int, size: u64) -> c_int;
    pub fn oscar_fd_setattr(fd: c_int, mode: u32, uid: u32, gid: u32) -> c_int;
    pub fn oscar_fd_times(fd: c_int, flags: u32, atime: u64, mtime: u64) -> c_int;

    pub fn oscar_setattr(path: *const c_char, mode: u32, uid: u32, gid: u32) -> c_int;
    pub fn oscar_error() -> c_int;
    pub fn oscar_remount(block_size: u32, blocks: u64, readonly: c_int) -> c_int;
    pub fn oscar_format(block_size: u32, blocks: u64, label: *const core::ffi::c_char, uuid: *const u8, replace: c_int) -> c_int;
    pub fn oscar_mount(size: u32, blocks: u64, readonly: c_int) -> c_int;
    pub fn oscar_sync() -> c_int;
    pub fn oscar_sync_begin() -> c_int;
    pub fn oscar_flight() -> c_int;
    pub fn oscar_land() -> c_int;
    pub fn oscar_checkpoint_begin() -> c_int;
    pub fn oscar_flush_failed(e: c_int);
    pub fn oscar_end_run() -> c_int;
    pub fn oscar_statfs(out: *mut u64) -> c_int;
    pub fn oscar_dirty() -> c_int;
    pub fn oscar_maintain() -> c_int;
    pub fn oscar_unmount() -> c_int;
    pub fn oscar_stat(path: *const c_char, stat: *mut Stat) -> c_int;
    pub fn oscar_read(
        path: *const c_char,
        off: u64,
        buf: *mut c_void,
        len: usize,
        done: *mut usize,
    ) -> c_int;
    pub fn oscar_write(
        path: *const c_char,
        off: u64,
        buf: *const c_void,
        len: usize,
        done: *mut usize,
    ) -> c_int;
    pub fn oscar_create(path: *const c_char, mode: u32, uid: u32, gid: u32) -> c_int;
    pub fn oscar_truncate(path: *const c_char, size: u64) -> c_int;
    pub fn oscar_remove(path: *const c_char, directory: c_int) -> c_int;
    pub fn oscar_rename(path: *const c_char, next: *const c_char, directory: c_int) -> c_int;
    pub fn oscar_symlink(path: *const c_char, target: *const c_char) -> c_int;
    pub fn oscar_readlink(
        path: *const c_char,
        buf: *mut c_char,
        len: usize,
        done: *mut usize,
    ) -> c_int;
    pub fn oscar_dir_open(path: *const c_char) -> c_int;
    pub fn oscar_dir_next() -> usize;
    pub fn oscar_dir_tell() -> u64;
    pub fn oscar_dir_close() -> c_int;
}
/// Cache blocks live apart from the program's heap: the cache alone holds up to 32 MiB, or 4 MiB on a 32-bit machine,
/// which has at most 512 MiB in all (build.rs gives lwext4 the same count), and on a smaller machine a 64th of its
/// memory (fsd_cache_bytes). Their memory is pinned a chunk at a time as the
/// cache fills, not all at the first: a desktop session on the 112 MB VAIO used 180 of the 1,280 slots, and pinned the
/// other 4.3 MiB for nothing (results/vaio-c1msx-slim-20261212). A chunk that can't be had leaves the block to the heap,
/// as a full set of slots does. The server calls this serially.
const SLOT: usize = 4096;
const CACHE_BLOCKS: usize = if cfg!(target_pointer_width = "32") { 1024 } else { 8192 };
const SLOTS: usize = CACHE_BLOCKS + 256;
/// Slots pinned together: 256 KiB.
const CHUNK_SLOTS: usize = 64;
const CHUNKS: usize = SLOTS.div_ceil(CHUNK_SLOTS);
static mut CHUNK_AT: [usize; CHUNKS] = [0; CHUNKS];
static mut FREE_SLOT: *mut c_void = core::ptr::null_mut();
static mut NEXT_SLOT: usize = 0;
fn in_slots(p: *mut c_void) -> bool {
    let chunks = unsafe { NEXT_SLOT.div_ceil(CHUNK_SLOTS) };
    (0..chunks).any(|i| (p as usize).wrapping_sub(unsafe { CHUNK_AT[i] }) < SLOT * CHUNK_SLOTS)
}
unsafe fn slot() -> *mut c_void {
    unsafe {
        if !FREE_SLOT.is_null() {
            let p = FREE_SLOT;
            FREE_SLOT = p.cast::<*mut c_void>().read();
            return p;
        }
        if NEXT_SLOT == SLOTS { return core::ptr::null_mut(); }
        let (chunk, index) = (NEXT_SLOT / CHUNK_SLOTS, NEXT_SLOT % CHUNK_SLOTS);
        if index == 0 {
            let bytes = (SLOT * CHUNK_SLOTS) as u64;
            let Ok(memory) = dross_rt::sys::mem_create(bytes, 0) else { return core::ptr::null_mut() };
            let mapped = dross_rt::sys::vm_map(memory, 0, bytes, 0, dross_abi::vm::READ | dross_abi::vm::WRITE);
            let _ = dross_rt::sys::close(memory);
            let Ok(at) = mapped else { return core::ptr::null_mut() };
            CHUNK_AT[chunk] = at as usize;
        }
        NEXT_SLOT += 1;
        (CHUNK_AT[chunk] + index * SLOT) as *mut c_void
    }
}
// C allocations use the process heap and report exhaustion as null. The stored
// layout makes all success/error paths compatible with the same deallocator.
// Return values are `usize`, not pointers: LLVM's m68k "C" ABI returns pointers in A0, while GNU
// m68k GCC (which builds lwext4 and the adapter) takes them from D0. A usize comes back in D0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> usize {
    if (1024..=SLOT).contains(&size) {
        let p = unsafe { slot() };
        if !p.is_null() { return p as usize; }
    }
    let Some(total) = size.checked_add(16) else {
        return 0;
    };
    let Ok(layout) = alloc::alloc::Layout::from_size_align(total, 16) else {
        return 0;
    };
    let p = unsafe { alloc::alloc::alloc(layout) };
    if p.is_null() {
        return 0;
    }
    unsafe {
        p.cast::<usize>().write(total);
        p.add(16) as usize
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if p.is_null() {
        return;
    }
    if in_slots(p) {
        unsafe {
            p.cast::<*mut c_void>().write(FREE_SLOT);
            FREE_SLOT = p;
        }
        return;
    }
    let base = unsafe { p.cast::<u8>().sub(16) };
    let total = unsafe { base.cast::<usize>().read() };
    unsafe {
        alloc::alloc::dealloc(
            base,
            alloc::alloc::Layout::from_size_align_unchecked(total, 16),
        )
    };
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, size: usize) -> usize {
    let Some(bytes) = n.checked_mul(size) else {
        return 0;
    };
    let p = unsafe { malloc(bytes) } as *mut c_void;
    if !p.is_null() {
        unsafe { core::ptr::write_bytes(p.cast::<u8>(), 0, bytes) }
    }
    p as usize
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> usize {
    if p.is_null() {
        return unsafe { malloc(size) };
    }
    if size == 0 {
        unsafe { free(p) };
        return 0;
    }
    let next = unsafe { malloc(size) };
    if next == 0 {
        return 0;
    }
    let nextp = next as *mut c_void;
    let old = if in_slots(p) { SLOT } else { (unsafe { p.cast::<u8>().sub(16).cast::<usize>().read() }) - 16 };
    unsafe {
        core::ptr::copy_nonoverlapping(p.cast::<u8>(), nextp.cast::<u8>(), old.min(size));
        free(p)
    };
    next
}
