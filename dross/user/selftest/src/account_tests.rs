use super::*;
const APP_LIMIT: u64 = 32 << 20;
/// What every program holds from its start, whatever it then uses.
const ARENA: u64 = dross_rt::heap::FIRST_ARENA as u64;
fn empty_account(account: Handle) {
    let deadline = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
}
pub fn probe(boot: &Bootstrap) -> i32 {
    assert_eq!(sys::account_info(Handle(0)).unwrap()[2], APP_LIMIT);
    assert_eq!(sys::mem_create(APP_LIMIT, 0), Err(Error::NoMemory));
    assert!(sys::account_create(Handle(0), u64::MAX).is_err());
    // What is left of the budget must be less than a child's first heap arena, whatever this program's own start
    // took: a 32-bit program's first arena is small enough that two programs fit in APP_LIMIT. (Charges are in bytes,
    // memory in pages.)
    let left = APP_LIMIT - sys::account_info(Handle(0)).unwrap()[0];
    let held = (left >= ARENA).then(|| sys::mem_create(((left - ARENA) & !4095) + 4096, 0).unwrap());
    let image = boot.handle("module/selftest").unwrap();
    let nested = bootstrap::spawn(image, "budget-nested", Builder::default().value("mode", "exit42"), u64::MAX);
    match nested {
        Err(Error::NoMemory) => (),
        Ok(child) => {
            // Its startup heap would exceed the common ancestor. Failure ends
            // only that child; a new process must not acquire an unlimited budget.
            assert_eq!(sys::process_wait(child, sys::after_ms(5000)).unwrap(), -1);
            sys::close(child).unwrap();
        }
        result => panic!("budget spawn: {result:?}"),
    }
    assert_eq!(sys::mem_create(APP_LIMIT, 0), Err(Error::NoMemory));
    if let Some(held) = held {
        sys::close(held).unwrap();
    }
    0
}
/// Demand-zero memory past what its account allows, touched a page at a time: the first fault the account can't pay
/// for must end this process. Returns only if it wasn't ended.
pub fn oom_touch() -> i32 {
    let size = OOM_TOUCHED;
    // Demand-zero memory is made on an account handle: a child of this process's own, so its charges reach that limit.
    let account = sys::account_child(Handle(0), u64::MAX).unwrap();
    let memory = sys::mem_create_in(account, size, vm::PAGED).unwrap();
    let at = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).unwrap();
    for offset in (0..size).step_by(4096) {
        // SAFETY: inside the mapping just made.
        unsafe { ((at + offset) as *mut u8).write_volatile(1) };
    }
    println!("selftest: oom-touch touched {} MiB under a {} MiB account and was not ended", size >> 20, OOM_LIMIT >> 20);
    1
}
/// The account the out-of-memory checks run in, and how much demand-zero memory their child touches.
const OOM_LIMIT: u64 = 32 << 20;
const OOM_TOUCHED: u64 = 128 << 20;
/// The kernel log from `cursor` on; moves `cursor` past it.
fn log_since(system: Handle, cursor: &mut u64) -> alloc::string::String {
    let mut text = alloc::string::String::new();
    let mut record = [0u8; 4096];
    while let Ok(entry) = sys::log_read_record(system, cursor, &mut record) {
        text.push_str(&alloc::string::String::from_utf8_lossy(entry.text));
        text.push('\n');
    }
    text
}
/// Runs a child made by `spawn` in a fresh account of OOM_LIMIT and checks that it ends with `want`, that the kernel says
/// it killed a process for a page it couldn't give (this one, when `own` names it), and that the account empties.
fn oom_case(t: &mut Tally, system: Handle, image: Handle, name: &str, want: i64, own: bool, spawn: impl FnOnce(Handle) -> Handle) {
    let mut cursor = 0;
    log_since(system, &mut cursor);
    let account = sys::account_create(system, OOM_LIMIT).unwrap();
    let child = spawn(account);
    let pid = sys::process_info(child).unwrap().pid;
    let code = sys::process_wait(child, sys::after_ms(20_000));
    sys::close(child).unwrap();
    let log = log_since(system, &mut cursor);
    let line = if own { alloc::format!("paging: out of memory for a page of pid {pid} (") } else { "paging: out of memory for a page of pid ".into() };
    let logged = log.lines().any(|l| l.contains(line.as_str()) && l.ends_with("; killed"));
    // The kernel notes lines it couldn't add to its log (log_ring::add); a missing line with one is a lost line.
    let lost = log.lines().any(|l| l.contains(" log records lost"));
    let deadline = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
    let left = sys::account_info(account).unwrap()[0];
    // The account still serves a new process once the killed one is gone.
    let again = bootstrap::spawn_in(account, image, "oom-after", Builder::default().value("mode", "exit42"), u64::MAX)
        .and_then(|p| { let code = sys::process_wait(p, sys::after_ms(10_000)); sys::close(p).unwrap(); code });
    empty_account(account);
    sys::close(account).unwrap();
    t.check(&alloc::format!("out of memory at a fault ends only {name}"), code == Ok(want) && logged && left == 0 && again == Ok(42),
        &alloc::format!("(exit {code:?}, logged {logged}{}, {left} bytes left on its account, a new process there exits {again:?})",
            if lost { " (the kernel log lost records meanwhile)" } else { "" }));
}
fn spawn_hosted(boot: &Bootstrap, account: Handle, image: Handle, mode: &str) -> sys::Result<Handle> {
    let argv = ["posixtest", mode];
    match boot.handle("unix-launch") {
        Some(endpoint) => sys::spawn_linux_served(endpoint, image, &argv, &[], None, Some(account)),
        None => sys::spawn_linux_in(account, image, &argv, &[], None),
    }
}

/// Out of memory at fault time, for a native program and a Linux one, while a process on another account goes on.
fn oom(t: &mut Tally, boot: &Bootstrap) {
    let system = boot.handle("resource/system").unwrap();
    let image = boot.handle("module/selftest").unwrap();
    // A bystander on its own account, which must be unaffected.
    let other = sys::account_create(system, 64 << 20).unwrap();
    let (control, child_end) = sys::channel_create().unwrap();
    let bystander = bootstrap::spawn_in(other, image, "oom-bystander",
        Builder::default().value("mode", "budget-hold").handle("control", child_end), u64::MAX).unwrap();
    sys::channel_read(control, &mut [0; 5], &mut [], sys::after_ms(5000)).unwrap();
    oom_case(t, system, image, "a native process", 137, true, |account| {
        bootstrap::spawn_in(account, image, "oom-touch",
            Builder::default().value("mode", "oom-touch"), u64::MAX).unwrap()
    });
    if let Some(posix) = boot.handle("module/posixtest") {
        oom_case(t, system, image, "a Linux process", 137, true, |account| {
            spawn_hosted(boot, account, posix, "--oom-touch").unwrap()
        });
        // Its Linux parent sees it killed by SIGKILL, and goes on.
        oom_case(t, system, image, "a Linux child, whose parent sees SIGKILL", 0, false, |account| {
            spawn_hosted(boot, account, posix, "--oom-fork").unwrap()
        });
    }
    sys::channel_write(control, &[], &[]).unwrap();
    let mut bytes = [0u8; 8];
    let answered = sys::channel_read(control, &mut bytes, &mut [], sys::after_ms(5000)).is_ok();
    sys::channel_write(control, &[], &[]).unwrap();
    let code = sys::process_wait(bystander, sys::after_ms(5000));
    sys::close(bystander).unwrap(); sys::close(control).unwrap();
    empty_account(other); sys::close(other).unwrap();
    t.check("a process on another account goes on through out-of-memory kills", answered && code == Ok(0),
        &alloc::format!("(answered {answered}, exit {code:?})"));
}
pub fn hold(boot: &Bootstrap) -> i32 {
    let control = boot.handle("control").unwrap();
    sys::channel_write(control, b"ready", &[]).unwrap();
    sys::channel_read(control, &mut [], &mut [], FOREVER).unwrap();
    let stats = sys::account_info(Handle(0)).unwrap();
    sys::channel_write(control, &stats[0].to_le_bytes(), &[]).unwrap();
    sys::channel_read(control, &mut [], &mut [], FOREVER).unwrap();
    0
}
pub fn run(t: &mut Tally, boot: &Bootstrap) {
    let system = boot.handle("resource/system").unwrap();
    // Narrowing a read-only resource must not recover authority discarded by its parent.
    let read_resource = sys::dup(system, rights::READ | rights::DUPLICATE).unwrap();
    let narrow_resource = sys::resource_sub(read_resource, 0, 1).unwrap();
    let nested_resource = sys::resource_sub(narrow_resource, 0, 1).unwrap();
    assert_eq!(sys::account_create(narrow_resource, 4096), Err(Error::AccessDenied));
    assert_eq!(sys::account_create(nested_resource, 4096), Err(Error::AccessDenied));
    let no_duplicate = sys::dup(system, rights::READ).unwrap();
    assert_eq!(sys::resource_sub(no_duplicate, 0, 1), Err(Error::AccessDenied));
    let full_resource = sys::resource_sub(system, 0, 1).unwrap();
    let allowed_account = sys::account_create(full_resource, 4096).unwrap();
    for handle in [allowed_account, full_resource, no_duplicate, nested_resource, narrow_resource, read_resource] {
        sys::close(handle).unwrap();
    }
    t.check("derived resources preserve discarded rights through further derivation", true, "");
    let parent = sys::account_create(system, 16384).unwrap();
    let a = sys::account_child(parent, 12288).unwrap(); let b = sys::account_child(parent, 12288).unwrap();
    let baseline = sys::account_info(parent).unwrap()[0];
    let memory = sys::mem_create_in(a, 8192, 0).unwrap();
    assert_eq!(sys::mem_create_in(b, 8192, 0), Err(Error::NoMemory));
    assert_eq!(sys::account_info(b).unwrap()[0], 0);
    assert_eq!(sys::account_info(parent).unwrap()[0], baseline + 8192);
    sys::close(memory).unwrap(); assert_eq!(sys::account_info(parent).unwrap()[0], baseline);
    let reader = sys::dup(parent, rights::READ).unwrap();
    assert_eq!(sys::account_child(reader, 4096), Err(Error::AccessDenied));
    for h in [reader, a, b] { sys::close(h).unwrap(); }
    assert_eq!(sys::account_info(parent).unwrap()[0], 0); sys::close(parent).unwrap();
    t.check("ancestor budgets reserve atomically and roll back siblings", true, "");

    let image = boot.handle("module/selftest").unwrap();
    let account = sys::account_create(system, APP_LIMIT).unwrap();
    let child = bootstrap::spawn_in(account, image, "budget-probe", Builder::default().value("mode", "budget-probe")
        .handle("module/selftest", sys::dup(image, rights::ALL).unwrap()), u64::MAX).unwrap();
    assert_eq!(sys::process_wait(child, sys::after_ms(10000)), Ok(0));
    assert!(sys::account_info(account).unwrap()[1] <= APP_LIMIT);
    sys::close(child).unwrap(); empty_account(account);
    sys::close(account).unwrap();
    t.check("selected default budget cannot be escaped by native spawn", true, "");

    let account = sys::account_create(system, 64 << 20).unwrap();
    let mut children = alloc::vec::Vec::new();
    for _ in 0..2 {
        let (control, child_end) = sys::channel_create().unwrap();
        let child = bootstrap::spawn_in(account, image, "shared-budget", Builder::default().value("mode", "budget-hold").handle("control", child_end), u64::MAX).unwrap();
        sys::channel_read(control, &mut [0; 5], &mut [], sys::after_ms(5000)).unwrap();
        children.push((child, control));
    }
    let shared = sys::account_info(account).unwrap()[0]; assert!(shared >= 2 * ARENA);
    for &(_, control) in &children {
        sys::channel_write(control, &[], &[]).unwrap(); let mut bytes = [0u8; 8];
        sys::channel_read(control, &mut bytes, &mut [], sys::after_ms(5000)).unwrap();
        assert_eq!(u64::from_le_bytes(bytes), shared);
    }
    for (child, control) in children {
        sys::channel_write(control, &[], &[]).unwrap(); assert_eq!(sys::process_wait(child, sys::after_ms(5000)), Ok(0));
        sys::close(child).unwrap(); sys::close(control).unwrap();
    }
    empty_account(account); sys::close(account).unwrap();
    t.check("supervisor-selected shared accounts fund multiple applications", true, "");

    if let Some(image) = boot.handle("module/posixtest") {
        let account = sys::account_create(system, APP_LIMIT).unwrap();
        let child = spawn_hosted(boot, account, image, "--budget-probe").unwrap();
        assert_eq!(sys::process_wait(child, sys::after_ms(10000)), Ok(0)); sys::close(child).unwrap();
        empty_account(account); sys::close(account).unwrap();
        t.check("Linux spawn, fork and exec preserve ancestor budget", true, "");
    }
    oom(t, boot);
}
