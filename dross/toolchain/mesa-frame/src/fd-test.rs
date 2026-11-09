extern crate dross_host;
#[path = "../native.rs"]
mod native;
use dross_rt::sys;
fn main() {
    dross_c_runtime::link();
    let memory = sys::mem_create(4096, 0).unwrap();
    let fd = native::dross_mesa_memory_fd(memory.0);
    assert!(fd >= 1024);
    sys::close(memory).unwrap();
    let alias = native::dross_mesa_fd_dup(fd, 2000);
    assert!(alias >= 2000);
    let value = 0xdeadbeefu32;
    assert_eq!(
        unsafe {
            native::dross_mesa_fd_transfer(fd, (&value as *const u32).cast_mut().cast(), 4, 0, 1)
        },
        4
    );
    let mapping = native::dross_mesa_real_mmap(std::ptr::null_mut(), 4096, 3, 1, alias, 0);
    assert_ne!(mapping as usize, usize::MAX);
    assert_eq!(native::dross_mesa_fd_close(fd), 0);
    assert_eq!(native::dross_mesa_fd_close(alias), 0);
    assert_eq!(
        unsafe { std::ptr::read_volatile(mapping.cast::<u32>()) },
        value
    );
    assert_eq!(native::munmap(mapping, 4096), 0);
    assert_eq!(native::dross_mesa_fd_dup(fd, 0), -1);
    let fd = native::dross_mesa_memfd();
    assert!(fd >= 1024);
    let tag = [3u8; 32];
    let mut copy = [0u8; 64];
    assert_eq!(
        unsafe {
            native::dross_mesa_fd_transfer(fd, tag.as_ptr().cast_mut().cast(), tag.len(), 0, 1)
        },
        32
    );
    assert_eq!(
        unsafe { native::dross_mesa_fd_transfer(fd, copy.as_mut_ptr().cast(), copy.len(), 0, 0) },
        32
    );
    assert_eq!(&copy[..32], &tag);
    assert_eq!(native::dross_mesa_fd_seek(fd, 0, 2), 32);
    assert_eq!(native::dross_mesa_fd_truncate(fd, 16), 0);
    assert_eq!(native::dross_mesa_fd_seek(fd, 0, 2), 16);
    assert_eq!(native::dross_mesa_fd_close(fd), 0);
    println!(
        "native-mesa-fd: native Memory descriptors, aliases, mapping lifetime and bounded sync-file records passed"
    );
}
