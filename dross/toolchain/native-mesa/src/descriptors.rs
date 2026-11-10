//! Private Mesa descriptor adapter. Each descriptor owns native Memory, never a Linux fd.
use dross_abi::{rights, vm};
use dross_rt::{Handle, sys};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
    },
};
struct Object {
    memory: Handle,
    size: u64,
    capacity: u64,
    inode: u64,
    position: u64,
    resizable: bool,
}
impl Drop for Object {
    fn drop(&mut self) {
        let _ = sys::close(self.memory);
    }
}
type Shared = Arc<Mutex<Object>>;
static FILES: LazyLock<Mutex<BTreeMap<i32, Shared>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static NEXT: AtomicI32 = AtomicI32::new(1024);
static INODE: AtomicU64 = AtomicU64::new(1);
fn error(errno: i32) -> i32 {
    unsafe {
        *dross_c_runtime::__errno_location() = errno;
    }
    -1
}
fn object(fd: i32) -> Option<Shared> {
    FILES.lock().unwrap().get(&fd).cloned()
}
fn insert(obj: Shared, min: i32) -> i32 {
    if min < 0 {
        return error(22);
    }
    let fd = NEXT.fetch_max(min.max(1024), Ordering::Relaxed);
    let fd = NEXT.fetch_add(1, Ordering::Relaxed).max(fd);
    if fd < 1024 {
        return error(24);
    }
    FILES.lock().unwrap().insert(fd, obj);
    fd
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_memory_fd(handle: u32) -> i32 {
    let Ok(memory) = sys::dup(
        Handle(handle),
        rights::READ | rights::WRITE | rights::MAP | rights::TRANSFER,
    ) else {
        return error(13);
    };
    let Ok(size) = sys::mem_size(memory) else {
        let _ = sys::close(memory);
        return error(9);
    };
    insert(
        Arc::new(Mutex::new(Object {
            memory,
            size,
            capacity: size,
            inode: INODE.fetch_add(1, Ordering::Relaxed),
            position: 0,
            resizable: false,
        })),
        0,
    )
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_memfd() -> i32 {
    let Ok(memory) = sys::mem_create(4096, 0) else {
        return error(12);
    };
    insert(
        Arc::new(Mutex::new(Object {
            memory,
            size: 0,
            capacity: 4096,
            inode: INODE.fetch_add(1, Ordering::Relaxed),
            position: 0,
            resizable: true,
        })),
        0,
    )
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_fd_close(fd: i32) -> i32 {
    if FILES.lock().unwrap().remove(&fd).is_some() {
        0
    } else {
        error(9)
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_fd_dup(fd: i32, min: i32) -> i32 {
    let Some(o) = object(fd) else {
        return error(9);
    };
    insert(o, min)
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_mesa_fd_info(fd: i32, inode: *mut u64, size: *mut u64) -> i32 {
    let Some(o) = object(fd) else {
        return error(9);
    };
    let o = o.lock().unwrap();
    unsafe {
        *inode = o.inode;
        *size = o.size;
    }
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_fd_truncate(fd: i32, size: i64) -> i32 {
    let Some(o) = object(fd) else {
        return error(9);
    };
    let mut o = o.lock().unwrap();
    if !o.resizable || size < 0 || size as u64 > o.capacity {
        return error(27);
    }
    o.size = size as u64;
    0
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_fd_seek(fd: i32, offset: i64, whence: i32) -> i64 {
    let Some(o) = object(fd) else {
        return error(9) as i64;
    };
    let mut o = o.lock().unwrap();
    let base = match whence {
        0 => 0,
        1 => o.position,
        2 => o.size,
        _ => return error(22) as i64,
    };
    let Some(pos) = base.checked_add_signed(offset) else {
        return error(22) as i64;
    };
    o.position = pos;
    pos as i64
}
unsafe fn transfer(fd: i32, buffer: *mut u8, count: usize, offset: i64, write: bool) -> isize {
    if count == 0 {
        return 0;
    }
    if write && (fd == 1 || fd == 2) {
        use std::io::Write;
        let bytes = unsafe { std::slice::from_raw_parts(buffer, count) };
        let result = if fd == 1 {
            std::io::stdout().write(bytes)
        } else {
            std::io::stderr().write(bytes)
        };
        return result.map_or_else(|_| error(5) as isize, |n| n as isize);
    }
    let Some(o) = object(fd) else {
        return error(9) as isize;
    };
    let mut o = o.lock().unwrap();
    let at = if offset < 0 {
        o.position
    } else {
        offset as u64
    };
    let Some(end) = at.checked_add(count as u64) else {
        return error(22) as isize;
    };
    if write && end > o.capacity {
        return error(27) as isize;
    }
    let n = if write {
        count
    } else {
        o.size.saturating_sub(at).min(count as u64) as usize
    };
    if n == 0 {
        return 0;
    }
    let flags = if write {
        vm::READ | vm::WRITE
    } else {
        vm::READ
    };
    let Ok(address) = sys::vm_map(o.memory, 0, o.capacity, 0, flags) else {
        return error(13) as isize;
    };
    unsafe {
        let p = (address as *mut u8).add(at as usize);
        if write {
            std::ptr::copy(buffer, p, n);
        } else {
            std::ptr::copy(p, buffer, n);
        }
    }
    let _ = sys::vm_unmap(address, o.capacity);
    if write {
        o.size = o.size.max(end);
    }
    if offset < 0 {
        o.position = at + n as u64;
    }
    n as isize
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dross_mesa_fd_transfer(
    fd: i32,
    p: *mut c_void,
    n: usize,
    at: i64,
    write: i32,
) -> isize {
    unsafe { transfer(fd, p.cast(), n, at, write != 0) }
}
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_real_mmap(
    address: *mut c_void,
    length: usize,
    prot: i32,
    flags: i32,
    fd: i32,
    offset: i64,
) -> *mut c_void {
    let fail = || {
        error(22);
        usize::MAX as *mut c_void
    };
    let Some(size) = (length as u64).checked_add(4095).map(|n| n & !4095) else {
        return fail();
    };
    if size == 0 || offset < 0 || offset % 4096 != 0 {
        return fail();
    }
    // No replacement of live mappings. The first native port has no placed-map extension.
    if flags & 0x10 != 0 || prot & !7 != 0 || (fd >= 0 && flags & 3 != 1) {
        return fail();
    }
    let shared = if fd >= 0 {
        let Some(o) = object(fd) else {
            error(9);
            return usize::MAX as *mut c_void;
        };
        Some(o)
    } else {
        None
    };
    let temporary;
    if let Some(ref shared) = shared {
        temporary = shared.lock().unwrap().memory;
    } else {
        if flags & 0x20 == 0 {
            return fail();
        }
        let Ok(m) = sys::mem_create(size, 0) else {
            error(12);
            return usize::MAX as *mut c_void;
        };
        temporary = m;
    }
    let result = sys::vm_map(
        temporary,
        offset as u64,
        size,
        address as u64,
        (if prot & 1 != 0 { vm::READ } else { 0 })
            | (if prot & 2 != 0 { vm::WRITE } else { 0 })
            | (if prot & 4 != 0 { vm::EXECUTE } else { 0 }),
    );
    if shared.is_none() {
        let _ = sys::close(temporary);
    }
    match result {
        Ok(p) => p as *mut c_void,
        Err(_) => fail(),
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn munmap(address: *mut c_void, length: usize) -> i32 {
    let Some(size) = (length as u64).checked_add(4095).map(|n| n & !4095) else {
        return error(22);
    };
    sys::vm_unmap(address as u64, size).map_or_else(|_| error(22), |_| 0)
}

/// Borrow a delegated BO capability for VM_MAP; no HANDLE_DUP or fd bridge.
#[unsafe(no_mangle)]
pub extern "C" fn dross_mesa_map_memory(
    handle: u32,
    address: *mut c_void,
    length: usize,
    prot: i32,
    flags: i32,
    offset: i64,
) -> *mut c_void {
    let fail = || {
        error(22);
        usize::MAX as *mut c_void
    };
    let Some(size) = (length as u64).checked_add(4095).map(|n| n & !4095) else {
        return fail();
    };
    if size == 0
        || offset < 0
        || offset % 4096 != 0
        || flags & 0x10 != 0
        || flags & 3 != 1
        || prot & !7 != 0
    {
        return fail();
    }
    sys::vm_map(
        Handle(handle),
        offset as u64,
        size,
        address as u64,
        (if prot & 1 != 0 { vm::READ } else { 0 })
            | (if prot & 2 != 0 { vm::WRITE } else { 0 })
            | (if prot & 4 != 0 { vm::EXECUTE } else { 0 }),
    )
    .map_or_else(|_| fail(), |p| p as *mut c_void)
}
