//! Adjacent PROT_NONE mappings until the kernel refuses another: ENOMEM, at its mapping limit or the account's
//! quota, with nothing else changed; mprotect that would split a mapping past it fails the same way.
pub fn check() -> (bool, String) {
    const PAGE: usize = 4096;
    const MAX: usize = 70_000;
    // SAFETY: plain libc calls on address space this function reserves and releases.
    unsafe {
        let none = libc::PROT_NONE;
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
        let span = libc::mmap(std::ptr::null_mut(), (MAX + 3) * PAGE, none, flags, -1, 0);
        if span == libc::MAP_FAILED {
            return (false, "no room to start".into());
        }
        let base = span.cast::<u8>();
        libc::munmap(span, (MAX + 3) * PAGE);
        let fixed = flags | libc::MAP_FIXED_NOREPLACE;
        let at = |i: usize| base.add(i * PAGE).cast::<libc::c_void>();
        // One three-page mapping, then single pages after it, each a mapping of its own.
        if libc::mmap(at(0), 3 * PAGE, none, fixed, -1, 0) != at(0) {
            return (false, "first mapping".into());
        }
        let mut count = 0;
        let errno = loop {
            if count == MAX {
                break 0;
            }
            let p = libc::mmap(at(3 + count), PAGE, none, fixed, -1, 0);
            if p == libc::MAP_FAILED {
                break *libc::__errno_location();
            }
            count += 1;
        };
        // Splitting the first mapping in three needs two more.
        let split = libc::mprotect(at(1), PAGE, libc::PROT_READ);
        let split_errno = *libc::__errno_location();
        let unmapped = libc::munmap(at(0), (3 + count) * PAGE) == 0;
        let again = libc::mmap(std::ptr::null_mut(), PAGE, libc::PROT_READ | libc::PROT_WRITE, flags, -1, 0);
        let usable = again != libc::MAP_FAILED && libc::munmap(again, PAGE) == 0;
        let ok = errno == libc::ENOMEM && count > 1000 && split == -1 && split_errno == libc::ENOMEM && unmapped && usable;
        (ok, format!("{count} mappings, then errno {errno}; split errno {split_errno}"))
    }
}
