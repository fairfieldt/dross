//! Linux anonymous memory takes frames, and charges its account, only for the pages a program touches: 8 GiB
//! reserved PROT_NONE, made read-write, three pages touched, then all of it discarded with MADV_DONTNEED.
pub fn check() -> (bool, String) {
    const SIZE: usize = 8 << 30;
    const PAGE: usize = 4096;
    let charged = || dross_rt::sys::account_info(dross_rt::Handle(0)).unwrap()[0];
    // SAFETY: plain libc calls on a mapping this function makes and removes.
    unsafe {
        let baseline = charged();
        let p = libc::mmap(std::ptr::null_mut(), SIZE, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0);
        if p == libc::MAP_FAILED {
            return (false, format!("mmap errno {}", *libc::__errno_location()));
        }
        if libc::mprotect(p, SIZE, libc::PROT_READ | libc::PROT_WRITE) != 0 {
            let errno = *libc::__errno_location();
            libc::munmap(p, SIZE);
            return (false, format!("mprotect errno {errno}"));
        }
        let base = p.cast::<u8>();
        let pages = [0, SIZE / 2 + 5 * PAGE, SIZE - PAGE];
        for (i, &at) in pages.iter().enumerate() {
            base.add(at + 7).write_volatile(0x41 + i as u8);
        }
        let touched = charged() - baseline;
        let values: Vec<u8> = pages.iter().map(|&at| base.add(at + 7).read_volatile()).collect();
        let untouched = base.add(SIZE / 4).read_volatile();
        let advised = libc::madvise(p, SIZE, libc::MADV_DONTNEED) == 0;
        let after = charged() - baseline;
        let zeroed = pages.iter().all(|&at| base.add(at + 7).read_volatile() == 0);
        let unmapped = libc::munmap(p, SIZE) == 0;
        let end = charged() - baseline;
        // Three pages and their chunks' metadata (16 KiB each), the object's per-2-MiB pointers (32 KiB) and views.
        let ok = values == [0x41, 0x42, 0x43] && untouched == 0 && touched < 160 << 10 && advised && after < 64 << 10
            && zeroed && unmapped && end < 16 << 10;
        (ok, format!("charged {touched} bytes for 3 touched pages of 8 GiB, {after} after MADV_DONTNEED, {end} after munmap"))
    }
}
