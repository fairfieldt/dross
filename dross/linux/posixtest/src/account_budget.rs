use dross_rt::{sys, Handle, Error};
const LIMIT: u64 = 32 << 20;
fn check() {
    assert_eq!(sys::account_info(Handle(0)).unwrap()[2], LIMIT);
    assert_eq!(sys::mem_create(LIMIT, 0), Err(Error::NoMemory));
}
/// Anonymous memory past what the account allows (selftest gives 32 MiB), touched a page at a time: the first fault the
/// account can't pay for must end the process. Returns only if it wasn't ended.
fn oom_touch() -> ! {
    const SIZE: usize = 128 << 20;
    // SAFETY: a fresh private mapping, touched within its length.
    unsafe {
        let p = libc::mmap(std::ptr::null_mut(), SIZE, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        assert_ne!(p, libc::MAP_FAILED);
        for at in (0..SIZE).step_by(4096) {
            p.cast::<u8>().add(at).write_volatile(1);
        }
    }
    println!("oom: touched {} MiB and was not ended", SIZE >> 20);
    std::process::exit(1)
}
pub fn run(args: &[String]) -> bool {
    match args.get(1).map(String::as_str) {
        Some("--oom-touch") => oom_touch(),
        Some("--oom-fork") => {
            // SAFETY: single-threaded test; the child only touches memory.
            unsafe {
                let child = libc::fork();
                if child < 0 {
                    assert_eq!(*libc::__errno_location(), libc::ENOSYS);
                    println!("oom: default Linux personality has no fork");
                    oom_touch();
                }
                if child == 0 {
                    oom_touch();
                }
                let mut status = 0;
                assert_eq!(libc::waitpid(child, &mut status, 0), child);
                let killed = libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL;
                println!("oom: child {child} ended with status {status:#x}: {}", if killed { "killed by SIGKILL" } else { "not by SIGKILL" });
                std::process::exit(if killed { 0 } else { 1 })
            }
        }
        Some("--budget-exec") => { check(); println!("budget: exec retained its account"); true }
        Some("--budget-probe") => {
            check();
            // SAFETY: single-threaded test; child only checks its account and execs.
            unsafe {
                let child = libc::fork();
                if child < 0 {
                    assert_eq!(*libc::__errno_location(), libc::ENOSYS);
                    println!("budget: default Linux personality has no fork");
                    return true;
                }
                if child == 0 {
                    check();
                    libc::execl(c"/usr/bin/dross-budget-probe".as_ptr(), c"budget-probe".as_ptr(), c"--budget-exec".as_ptr(), core::ptr::null::<libc::c_char>());
                    libc::_exit(77);
                }
                let mut status = 0; assert_eq!(libc::waitpid(child, &mut status, 0), child);
                assert!(libc::WIFEXITED(status)); assert_eq!(libc::WEXITSTATUS(status), 0);
            }
            check(); println!("budget: fork/exec stayed within the ancestor limit"); true
        }
        _ => false,
    }
}
