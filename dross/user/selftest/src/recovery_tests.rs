//! Repeat failure -> retry -> cleanup, including resource ownership after errors.
use super::*;

pub fn admission_probe(boot: &Bootstrap) -> i32 {
    let control = boot.handle("control").unwrap();
    let (sender, receiver) = sys::channel_create().unwrap();
    let memory = sys::mem_create(4096, 0).unwrap();
    sys::channel_write(control, b"ready", &[]).unwrap();
    let mut command = [0; 5];
    let (len, _) = sys::channel_read(control, &mut command, &mut [], sys::after_ms(10000)).unwrap();
    if &command[..len] == b"full" {
        let before = sys::account_info(Handle(0)).unwrap()[0];
        assert_eq!(sys::notify_create(), Err(Error::NoMemory));
        assert_eq!(sys::account_info(Handle(0)).unwrap()[0], before);
        assert_eq!(sys::channel_create(), Err(Error::NoMemory));
        assert_eq!(sys::account_info(Handle(0)).unwrap()[0], before);
        assert_eq!(sys::event_queue_create(1), Err(Error::NoMemory));
        assert_eq!(sys::account_info(Handle(0)).unwrap()[0], before);
        assert_eq!(sys::mem_create(4096, 0), Err(Error::NoMemory));
        assert_eq!(sys::account_info(Handle(0)).unwrap()[0], before);
        assert_eq!(sys::channel_write(sender, &[0; 4096], &[memory]), Err(Error::NoMemory));
        assert_eq!(sys::mem_size(memory), Ok(4096));
        assert_eq!(sys::account_info(Handle(0)).unwrap()[0], before);
    } else {
        assert_eq!(&command[..len], b"retry");
        let notification = sys::notify_create().unwrap();
        let pair = sys::channel_create().unwrap();
        let events = sys::event_queue_create(1).unwrap();
        let allocation = sys::mem_create(4096, 0).unwrap();
        sys::channel_write(sender, b"retry", &[memory]).unwrap();
        assert_eq!(sys::mem_size(memory), Err(Error::BadHandle));
        let mut received = [Handle(0)];
        assert_eq!(sys::channel_read(receiver, &mut [0; 5], &mut received, sys::after_ms(2000)), Ok((5, 1)));
        assert_eq!(sys::mem_size(received[0]), Ok(4096));
        for h in [notification, pair.0, pair.1, events, allocation, received[0]] { sys::close(h).unwrap(); }
    }
    0
}

pub fn run(t: &mut Tally, boot: &Bootstrap) {
    let system = boot.handle("resource/system").unwrap();
    let stats = sys::system_memory_info(system).unwrap();
    assert!(stats.physical_free > 0 && stats.heap_used > 0 && stats.heap_used <= stats.heap_committed);
    let readonly = sys::dup(system, rights::READ).unwrap();
    assert!(sys::system_memory_info(readonly).is_ok());
    sys::close(readonly).unwrap();
    let denied = sys::dup(system, rights::WRITE).unwrap();
    assert_eq!(sys::system_memory_info(denied), Err(Error::AccessDenied));
    sys::close(denied).unwrap();
    assert_eq!(sys::system_memory_info(Handle(0)), Err(Error::BadHandle));
    let wrong_type = sys::notify_create().unwrap();
    assert_eq!(sys::system_memory_info(wrong_type), Err(Error::WrongType));
    sys::close(wrong_type).unwrap();
    let status: i64;
    // SAFETY: the invalid output address deliberately checks complete copyout validation.
    unsafe {
        core::arch::asm!("syscall", inlateout("rax") dross_abi::sys::SYSTEM_MEMORY_INFO as i64 => status,
            in("rdi") system.0 as u64, in("rsi") 1u64, inlateout("rdx") 0u64 => _,
            in("r10") 0u64, in("r8") 0u64, in("r9") 0u64, out("rcx") _, out("r11") _, options(nostack));
    }
    assert_eq!(status, Error::InvalidArgs as i64);
    assert!(sys::system_memory_info(system).is_ok());
    t.check("system memory sampling requires supervisor read authority", true, "");
    let account = sys::account_create(system, 8192).unwrap();
    for round in 0..32u64 {
        let memory = sys::mem_create_in(account, 4096, 0).unwrap();
        let full = sys::mem_create_in(account, 4096, 0).unwrap();
        assert_eq!(sys::mem_create_in(account, 4096, 0), Err(Error::NoMemory));
        assert_eq!(sys::account_info(account).unwrap()[0], 8192);
        sys::close(full).unwrap();
        let retry = sys::mem_create_in(account, 4096, 0).unwrap();
        sys::close(retry).unwrap();

        let (closed, peer) = sys::channel_create().unwrap();
        sys::close(peer).unwrap();
        assert_eq!(sys::channel_write(closed, b"retry", &[memory]), Err(Error::PeerClosed));
        assert_eq!(sys::mem_size(memory), Ok(4096));
        assert_eq!(sys::account_info(account).unwrap()[0], 4096);
        sys::close(closed).unwrap();
        let (sender, receiver) = sys::channel_create().unwrap();
        assert_eq!(sys::channel_read(receiver, &mut [], &mut [], sys::after_ms(1)), Err(Error::TimedOut));
        sys::channel_write(sender, b"retry", &[memory]).unwrap();
        assert_eq!(sys::mem_size(memory), Err(Error::BadHandle));
        let mut bytes = [0; 5];
        let mut handles = [Handle(0)];
        assert_eq!(sys::channel_read(receiver, &mut bytes, &mut handles, sys::after_ms(2000)), Ok((5, 1)));
        assert_eq!(&bytes, b"retry");
        let memory = handles[0];
        let readonly = sys::dup(memory, rights::ALL & !rights::WRITE).unwrap();
        assert_eq!(sys::vm_map(readonly, 0, 4096, 0, vm::READ | vm::WRITE), Err(Error::AccessDenied));
        let address = sys::vm_map(memory, 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
        // SAFETY: this page is mapped writable above, and unmapped after use.
        unsafe {
            (address as *mut u64).write_volatile(round);
            assert_eq!((address as *const u64).read_volatile(), round);
        }
        sys::close(readonly).unwrap();
        sys::close(memory).unwrap();
        assert_eq!(sys::account_info(account).unwrap()[0], 4096);
        sys::vm_unmap(address, 4096).unwrap();
        for h in [sender, receiver] { sys::close(h).unwrap(); }
        assert_eq!(sys::account_info(account).unwrap()[0], 0);
    }
    sys::close(account).unwrap();
    t.check("recovery: 32 quota, peer-close, timeout and mapping retries reclaim backing", true, "");

    let account = sys::account_create(system, 64 << 20).unwrap();
    let bad_image = sys::mem_create(4096, 0).unwrap();
    let image = boot.handle("module/selftest").unwrap();
    for _ in 0..8 {
        let (parent, child_end) = sys::channel_create().unwrap();
        assert_eq!(sys::spawn_in(account, bad_image, "bad-image", Some(child_end), u64::MAX), Err(Error::BadElf));
        // Failed spawn must return the bootstrap slot to the caller unchanged.
        sys::channel_write(child_end, b"owned", &[]).unwrap();
        assert_eq!(sys::channel_read(parent, &mut [0; 5], &mut [], sys::after_ms(2000)), Ok((5, 0)));
        sys::close(parent).unwrap(); sys::close(child_end).unwrap();
        assert_eq!(sys::account_info(account).unwrap()[0], 0);
        let child = bootstrap::spawn_in(account, image, "recovery-child",
            Builder::default().value("mode", "exit42"), u64::MAX).unwrap();
        assert_eq!(sys::process_wait(child, sys::after_ms(5000)), Ok(42));
        sys::close(child).unwrap();
        let deadline = sys::after_ms(2000);
        while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
        assert_eq!(sys::account_info(account).unwrap()[0], 0);
    }
    sys::close(bad_image).unwrap(); sys::close(account).unwrap();
    t.check("recovery: 8 failed launches preserve bootstrap and successful children reclaim account", true, "");

    let account = sys::account_create(system, 24 << 20).unwrap();
    for _ in 0..4 {
        for pressure in [true, false] {
            let (control, child_control) = sys::channel_create().unwrap();
            let child = bootstrap::spawn_in(account, image, "admission-probe",
                Builder::default().value("mode", "admission-probe").handle("control", child_control), u64::MAX).unwrap();
            let mut ready = [0; 5];
            assert_eq!(sys::channel_read(control, &mut ready, &mut [], sys::after_ms(5000)), Ok((5, 0)));
            assert_eq!(&ready, b"ready");
            let mut held = alloc::vec::Vec::new();
            if pressure {
                let [used, _, limit] = sys::account_info(account).unwrap();
                let bytes = (limit - used) / 4096 * 4096;
                held.push(sys::mem_create_in(account, bytes, 0).unwrap());
                // Account metadata consumes the remaining sub-page capacity.
                // Fill from the supervisor so its own control traffic can proceed.
                loop {
                    match sys::account_child(account, 0) {
                        Ok(h) => held.push(h),
                        Err(Error::NoMemory) => break,
                        other => panic!("account admission: {other:?}"),
                    }
                }
            }
            sys::channel_write(control, if pressure { b"full" } else { b"retry" }, &[]).unwrap();
            assert_eq!(sys::process_wait(child, sys::after_ms(10000)), Ok(0));
            for h in held { sys::close(h).unwrap(); }
            sys::close(control).unwrap(); sys::close(child).unwrap();
            let deadline = sys::after_ms(2000);
            while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline { sys::yield_now(); }
            assert_eq!(sys::account_info(account).unwrap()[0], 0);
        }
    }
    sys::close(account).unwrap();
    t.check("recovery: 4 exhausted IPC admission cycles preserve ownership and recover", true, "");
}
