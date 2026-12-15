//! Checks the kernel from user space: memory, channels, notifications, deadlines, threads on every CPU, extended
//! state across switches, preemption, rights, port I/O, and that faults end only the faulting process. Run by
//! init at boot; exits 0 when everything passed.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use dross_abi::{dma, rights, vm, Error};
use dross_rt::bootstrap::{self, Bootstrap, Builder};
use dross_rt::{println, sys, thread, Handle, FOREVER};

mod bench;
mod event_tests;
mod race_tests;
mod timer_tests;
mod join_tests;
mod sched_tests;
mod account_tests;
mod recovery_tests;
mod soak;
mod channel_cycles;
mod launch_tests;
mod sdk_tests;
mod file_tests;
mod log_tests;
mod network_tests;
mod network_extension_tests;
mod service_tests;
mod sync_tests;

dross_rt::main!(main);

fn main(boot: Handle) -> i32 {
    let b = Bootstrap::read(boot).expect("bootstrap");
    match b.value("mode").unwrap_or("main") {
        "exit42" => 42,
        "bench" => bench::run(&b, false),
        "clock" => bench::run(&b, true),
        "native-log" => log_tests::run(&b),
        "native-protocols" => {
            let mut t = Tally { passed: 0, failed: 0 };
            network_tests::run(&mut t);
            network_extension_tests::run(&mut t);
            file_tests::adverse(&mut t);
            if b.handle("files").is_some() {
                file_tests::real(&mut t, &b);
            }
            println!("selftest native protocols: {} passed, {} failed", t.passed, t.failed);
            i32::from(t.failed != 0)
        },
        "sdk-exhaustion" => sdk_tests::exhaustion(),
        "budget-probe" => account_tests::probe(&b),
        "budget-hold" => account_tests::hold(&b),
        "oom-touch" => account_tests::oom_touch(),
        "admission-probe" => recovery_tests::admission_probe(&b),
        "churn-worker" => soak::worker(&b),
        "churn" => soak::run(&b),
        "event-child" => {
            sys::channel_read(b.handle("control").unwrap(), &mut [0], &mut [], FOREVER).unwrap();
            42
        },
        "share-account-memory" => {
            let account = b.handle("account").unwrap();
            let memory = sys::mem_create_in(account, 4096, 0).unwrap();
            sys::channel_write(b.handle("reply").unwrap(), b"memory", &[memory]).unwrap();
            0
        }
        "reclaim" => {
            let memory = b.handle("memory").unwrap();
            let size = sys::mem_size(memory).unwrap();
            let _ = sys::vm_map(memory, 0, size, 0, vm::READ | vm::WRITE).unwrap();
            sys::close(memory).unwrap();
            let worker = thread::spawn((sys::cpu_count() - 1) as u64, || loop { sys::yield_now(); }).unwrap();
            let reply = b.handle("reply").unwrap();
            sys::channel_write(reply, b"ready", &[worker]).unwrap();
            sys::channel_read(reply, &mut [0u8; 1], &mut [], FOREVER).unwrap();
            0
        }
        "vm-window" => vm_window(b.handle("memory").unwrap()),
        "page-fault" => {
            // SAFETY: deliberately touches an unmapped address.
            unsafe { (0x10 as *mut u64).write_volatile(1) };
            0
        }
        "port-denied" => {
            // SAFETY: deliberately uses a port this process may not use (x86 only).
            #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
            unsafe { core::arch::asm!("out dx, al", in("dx") 0x80u16, in("al") 0u8) };
            0
        }
        "illegal-insn" => {
            // SAFETY: deliberately executes an illegal instruction to verify user fault isolation.
            #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
            unsafe { core::arch::asm!("unimp") };
            #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
            unsafe { core::arch::asm!("ud2") };
            #[cfg(target_arch = "aarch64")]
            unsafe { core::arch::asm!("udf #0") };
            0
        }
        "read-only" => {
            let m = sys::mem_create(4096, 0).unwrap();
            let ro = sys::dup(m, rights::ALL & !rights::WRITE).unwrap();
            assert_eq!(sys::vm_map(ro, 0, 4096, 0, vm::READ | vm::WRITE), Err(Error::AccessDenied));
            let a = sys::vm_map(ro, 0, 4096, 0, vm::READ).unwrap();
            // SAFETY: deliberately writes a read-only mapping.
            unsafe { (a as *mut u64).write_volatile(1) };
            0
        }
        "serial" => {
            com1_write(&b, b"selftest: this line went straight to COM1 from user mode\r\n");
            0
        }
        // Part of a line to the log as a stream, then LOG WAIT, then a line straight to COM1: run-qemu.sh checks that
        // the log line came out first.
        "log-wait" => {
            sys::log_stream(b"log wait: partial line");
            sys::log_written();
            com1_write(&b, b"\r\nlog wait returned\r\n");
            0
        }
        _ => run_all(&b),
    }
}

/// Writes `text` to COM1 from user mode, past the kernel's console.
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
fn com1_write(b: &Bootstrap, text: &[u8]) {
    let r = b.handle("resource/com1").expect("com1");
    sys::ioport_enable(r, 0x3f8, 8).expect("ioport_enable");
    for &c in text {
        // SAFETY: COM1, which this process was given.
        unsafe {
            while { let s: u8; core::arch::asm!("in al, dx", in("dx") 0x3fdu16, out("al") s); s } & 0x20 == 0 {}
            core::arch::asm!("out dx, al", in("dx") 0x3f8u16, in("al") c);
        }
    }
}
#[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
fn com1_write(_b: &Bootstrap, _text: &[u8]) {}

/// Maps pages 4 to 7 of a 16-page object (page N holds N + 1) that came READ | MAP | TRANSFER; returns 0 when
/// VM_MEMORY reaches only those pages with no more rights, else the number of the first failed check.
fn vm_window(memory: Handle) -> i32 {
    let at = sys::vm_map(memory, 4 << 12, 4 << 12, 0, vm::READ).unwrap();
    sys::close(memory).unwrap();
    let Ok((derived, offset, rest)) = sys::vm_memory(at + 4096 + 8) else { return 1 };
    if (offset, rest) != (8, (3 << 12) - 8) {
        return 2;
    }
    if sys::mem_size(derived) != Ok(3 << 12) {
        return 3;
    }
    if sys::vm_map(derived, 0, 4 << 12, 0, vm::READ) != Err(Error::OutOfRange) {
        return 4;
    }
    let Ok(view) = sys::vm_map(derived, 0, 3 << 12, 0, vm::READ) else { return 5 };
    // SAFETY: three pages just mapped readable.
    let seen = unsafe { [0, 1, 2].map(|page| ((view + (page << 12)) as *const u64).read_volatile()) };
    if seen != [6, 7, 8] {
        return 6;
    }
    if sys::vm_map(derived, 0, 4096, 0, vm::READ | vm::WRITE) != Err(Error::AccessDenied) {
        return 7;
    }
    if sys::dup(derived, rights::READ) != Err(Error::AccessDenied) {
        return 8;
    }
    let (x, y) = sys::channel_create().unwrap();
    if sys::channel_write(x, b"", &[derived]).is_err() {
        return 9;
    }
    let _ = (x, y);
    0
}

/// One-way latencies (ns, sorted) of 1000 messages from cpu 0 to a thread on cpu 1 that waits for each blocked
/// in the kernel or spinning on non-blocking reads, of its replies (cpu 0 always blocks), and the round trips;
/// `pause`: 50 us between messages, so both sides have settled. The TSCs agree to well under a microsecond, not always
/// to less than a message takes, under a loaded host.
fn one_way(blocking: bool, pause: bool) -> (alloc::vec::Vec<u64>, alloc::vec::Vec<u64>, alloc::vec::Vec<u64>) {
    let (p, q) = sys::channel_create().unwrap();
    let out = Arc::new(dross_rt::Lock::new(alloc::vec::Vec::new()));
    let o = out.clone();
    thread::spawn(1, move || {
        let mut b = [0u8; 8];
        let mut h = [Handle(0); 1];
        loop {
            let r = sys::channel_read(q, &mut b, &mut h, if blocking { FOREVER } else { 0 });
            let now = sys::clock();
            match r {
                Ok(_) => {
                    o.with(|v| v.push(now.saturating_sub(u64::from_le_bytes(b))));
                    if sys::channel_write(q, &sys::clock().to_le_bytes(), &[]).is_err() {
                        break;
                    }
                }
                Err(Error::TimedOut) => core::hint::spin_loop(),
                Err(_) => break,
            }
        }
        sys::thread_exit();
    })
    .unwrap();
    let mut b = [0u8; 8];
    let mut h = [Handle(0); 1];
    let (mut back, mut rt) = (alloc::vec::Vec::new(), alloc::vec::Vec::new());
    for _ in 0..1000 {
        if pause {
            let until = sys::clock() + 50_000;
            while sys::clock() < until {}
        }
        let t0 = sys::clock();
        sys::channel_write(p, &t0.to_le_bytes(), &[]).unwrap();
        sys::channel_read(p, &mut b, &mut h, FOREVER).unwrap();
        let now = sys::clock();
        back.push(now.saturating_sub(u64::from_le_bytes(b)));
        rt.push(now - t0);
    }
    sys::close(p).unwrap();
    let mut v = out.with(core::mem::take);
    for l in [&mut v, &mut back, &mut rt] {
        l.sort_unstable();
        if l.is_empty() {
            l.push(0);
        }
    }
    (v, back, rt)
}

struct Tally {
    passed: u32,
    failed: u32,
}

impl Tally {
    fn check(&mut self, name: &str, ok: bool, detail: &str) {
        if ok {
            self.passed += 1;
            println!("ok   {name} {detail}");
        } else {
            self.failed += 1;
            println!("FAIL {name} {detail}");
        }
    }
}

fn run_all(b: &Bootstrap) -> i32 {
    let mut t = Tally { passed: 0, failed: 0 };
    let me = b.handle("module/selftest").expect("own image");
    let cpus = sys::cpu_count();
    event_tests::run(&mut t, b);
    race_tests::run(&mut t, b);
    timer_tests::run(&mut t);
    sync_tests::run(&mut t);
    join_tests::run(&mut t);
    t.check("sched: affinity moves a parked thread and its deadline", sched_tests::affinity_timer(), "");
    {
        // The last CPU, where pick_cpu puts unpinned threads last.
        let cpu = (cpus - 1) as u64;
        let us = |ns: u64| if ns == u64::MAX { u64::MAX } else { ns / 1000 };
        let joined = sched_tests::join_wake(cpu);
        t.check("sched: join wakes a thread on a CPU busy in user mode", joined == 0,
            &alloc::format!("(cpu {cpu}: the spinner ran {joined} loops first)"));
        let killed = sched_tests::kill_preempted(cpu);
        t.check("sched: kill ends a thread switched out on its way to user mode", killed == 0,
            &alloc::format!("(cpu {cpu}: it ran {killed} loops after the kill)"));
        if cpus > 1 {
            let killed = sched_tests::kill_new(cpu, 0);
            t.check("sched: kill ends a new thread on another CPU", killed != u64::MAX,
                &alloc::format!("(cpu {cpu}: worst of 16 took {} us)", us(killed)));
            // The audit NMI and a thread pointer in FS are the 64-bit kernel's.
            #[cfg(target_arch = "x86_64")]
            {
                if let Some(running) = sched_tests::nmi_in_user_mode(cpu, 0) {
                    t.check("NMI in user mode leaves the program running", running, "");
                }
                let tls = sched_tests::tls_running(cpu, 0);
                t.check("sched: TLS set on a thread running alone reaches it", tls != u64::MAX,
                    &alloc::format!("(cpu {cpu}: took {} us)", us(tls)));
            }
        }
    }
    account_tests::run(&mut t, b);
    recovery_tests::run(&mut t, b);
    channel_cycles::run(&mut t, b);
    launch_tests::run(&mut t, b);
    sdk_tests::run(&mut t, b);
    network_tests::run(&mut t);
    network_extension_tests::run(&mut t);
    file_tests::adverse(&mut t);
    service_tests::run(&mut t, b);

    if let Some(account) = b.handle("account/test") {
        let full = sys::mem_create_in(account, 8192, 0).unwrap();
        let exhausted = sys::mem_create_in(account, 4096, 0) == Err(Error::NoMemory);
        let reader = sys::dup(account, rights::READ | rights::DUPLICATE).unwrap();
        let denied = sys::mem_create_in(reader, 4096, 0) == Err(Error::AccessDenied);
        sys::close(full).unwrap();
        let recovered = sys::mem_create_in(account, 4096, 0).unwrap();
        sys::close(recovered).unwrap();
        t.check("backing budget failure and recovery", exhausted && denied && sys::account_info(account).unwrap()[0] == 0, "");
        sys::close(reader).unwrap();

        let (reply, child_reply) = sys::channel_create().unwrap();
        let child = bootstrap::spawn(me, "share-account-memory", Builder::default().value("mode", "share-account-memory")
            .handle("account", sys::dup(account, rights::ALL).unwrap()).handle("reply", child_reply), 0).unwrap();
        let mut memory = [Handle(0); 1];
        let received = sys::channel_read(reply, &mut [0u8; 6], &mut memory, sys::after_ms(5000));
        let exited = sys::process_wait(child, sys::after_ms(5000));
        let survives = sys::account_info(account).unwrap()[0] == 4096;
        let duplicate = sys::dup(memory[0], rights::ALL).unwrap();
        let mapped = sys::vm_map(memory[0], 0, 4096, 0, vm::READ | vm::WRITE).unwrap();
        let once = sys::account_info(account).unwrap()[0] == 4096;
        sys::close(memory[0]).unwrap();
        sys::close(duplicate).unwrap();
        let kept_by_mapping = sys::account_info(account).unwrap()[0] == 4096;
        sys::vm_unmap(mapped, 4096).unwrap();
        let released = sys::account_info(account).unwrap()[0] == 0;
        t.check("shared backing charged once through creator exit", received == Ok((6, 1)) && exited == Ok(0) && survives && once && kept_by_mapping && released, "");
        sys::close(child).unwrap();
        sys::close(reply).unwrap();
    }

    // Keep both child identities after exit. Only status should survive, not its
    // address space, even when another process retains a handle to a dead thread.
    let before = backing_bytes();
    let (reply, child_reply) = sys::channel_create().unwrap();
    let payload = sys::mem_create(8 << 20, 0).unwrap();
    let child = bootstrap::spawn(me, "reclaim", Builder::default().value("mode", "reclaim")
        .handle("memory", payload).handle("reply", child_reply), 0).unwrap();
    let mut retained_thread = [Handle(0); 1];
    let ready = sys::channel_read(reply, &mut [0u8; 5], &mut retained_thread, sys::after_ms(5000));
    let allocated = backing_bytes() >= before + (8 << 20);
    sys::channel_write(reply, b"x", &[]).unwrap();
    let status = sys::process_wait(child, sys::after_ms(5000));
    let released = backing_bytes() <= before + 8192;
    t.check("exited process releases backing with retained handles", ready == Ok((5, 1)) && allocated && status == Ok(0) && released, "");
    sys::close(retained_thread[0]).unwrap();
    sys::close(child).unwrap();
    sys::close(reply).unwrap();

    // Memory: two mappings of one object see the same bytes.
    let m = sys::mem_create(64 << 10, 0).unwrap();
    let a = sys::vm_map(m, 0, 64 << 10, 0, vm::READ | vm::WRITE).unwrap();
    let c = sys::vm_map(m, 0, 64 << 10, 0, vm::READ).unwrap();
    // SAFETY: both mappings cover 64 KiB.
    let same = unsafe {
        for i in 0..8192u64 {
            (a as *mut u64).add(i as usize).write_volatile(i * 3);
        }
        (0..8192u64).all(|i| (c as *const u64).add(i as usize).read_volatile() == i * 3)
    };
    let unmapped = sys::vm_unmap(a, 64 << 10).is_ok() && sys::vm_unmap(a, 64 << 10) == Err(Error::NotFound);
    t.check("memory", same && unmapped, "");
    let no_read = sys::dup(m, rights::ALL & !rights::READ).unwrap();
    let no_execute = sys::dup(m, rights::ALL & !rights::EXECUTE).unwrap();
    let denied = sys::vm_map(no_read, 0, 4096, 0, vm::READ) == Err(Error::AccessDenied)
        && sys::vm_map(no_execute, 0, 4096, 0, vm::READ | vm::EXECUTE) == Err(Error::AccessDenied)
        && sys::vm_map(m, 0, 4096, 0, vm::WRITE) == Err(Error::AccessDenied)
        && sys::vm_map(m, 0, 4096, 0, 1 << 20) == Err(Error::InvalidArgs);
    let (derived, _, _) = sys::vm_memory(c).unwrap();
    let exact = sys::vm_map(derived, 0, 4096, 0, vm::READ | vm::WRITE) == Err(Error::AccessDenied)
        && sys::vm_map(derived, 0, 4096, 0, vm::READ | vm::EXECUTE) == Err(Error::AccessDenied);
    t.check("native mapping rights and exact VM_MEMORY authority", denied && exact, "");
    for h in [no_read, no_execute, derived] { sys::close(h).unwrap(); }

    // VM_MEMORY gives the mapping's window, not the object behind it, and no right its mapper lacked.
    let object = sys::mem_create(16 << 12, 0).unwrap();
    let at = sys::vm_map(object, 0, 16 << 12, 0, vm::READ | vm::WRITE).unwrap();
    for page in 0..16u64 {
        // SAFETY: the 16 pages just mapped writable.
        unsafe { ((at + (page << 12)) as *mut u64).write_volatile(page + 1) };
    }
    sys::vm_unmap(at, 16 << 12).unwrap();
    let grant = sys::dup(object, rights::READ | rights::MAP | rights::TRANSFER).unwrap();
    let code = bootstrap::spawn(me, "vm-window", Builder::default().value("mode", "vm-window").handle("memory", grant), u64::MAX)
        .and_then(|p| sys::process_wait(p, sys::after_ms(10_000)));
    let sealed = sys::dup(object, rights::READ | rights::MAP | rights::DUPLICATE).unwrap();
    let at = sys::vm_map(sealed, 0, 4096, 0, vm::READ).unwrap();
    let (derived, _, _) = sys::vm_memory(at).unwrap();
    let (x, y) = sys::channel_create().unwrap();
    let kept_seal = sys::channel_write(x, b"", &[derived]) == Err(Error::AccessDenied);
    let duplicable = sys::dup(derived, rights::READ).map(|h| sys::close(h).unwrap()).is_ok();
    t.check("VM_MEMORY gives only the mapping's window and the mapper's rights",
        code == Ok(0) && kept_seal && duplicable, &alloc::format!("(child exit {code:?})"));
    sys::vm_unmap(at, 4096).unwrap();
    for h in [derived, sealed, object, x, y] { sys::close(h).unwrap(); }

    if let Some(resource) = b.handle("resource/test-mmio") {
        let mmio_base = b
            .value("test-mmio-base")
            .and_then(|s| s.parse::<u64>().ok())
            .map(|a| a & !4095)
            .unwrap_or(0xfec00000);
        // Only mapping permissions are tested; no device register is read or written.
        let maps = |memory, flags| match sys::vm_map(memory, 0, 4096, 0, flags) {
            Ok(address) => { sys::vm_unmap(address, 4096).unwrap(); true }
            Err(Error::AccessDenied) => false,
            Err(error) => panic!("MMIO mapping check: {error:?}"),
        };
        let readonly = sys::dup(resource, rights::READ | rights::DUPLICATE | rights::TRANSFER).unwrap();
        let memory = sys::mem_physical(readonly, mmio_base, 4096).unwrap();
        let reduced = maps(memory, vm::READ)
            && !maps(memory, vm::READ | vm::WRITE)
            && !maps(memory, vm::READ | vm::EXECUTE);
        let duplicate = sys::dup(memory, rights::ALL).unwrap();
        let (send, receive) = sys::channel_create().unwrap();
        sys::channel_write(send, b"", &[duplicate]).unwrap();
        let mut received = [Handle(0)];
        let transfer = sys::channel_read(receive, &mut [], &mut received, dross_rt::FOREVER) == Ok((0, 1));
        t.check("physical read-only authority survives duplicate and transfer", reduced && transfer
            && maps(received[0], vm::READ) && !maps(received[0], vm::READ | vm::WRITE), "");
        for handle in [received[0], send, receive, memory, readonly] { sys::close(handle).unwrap(); }

        let restricted = sys::dup(resource, rights::READ).unwrap();
        let memory = sys::mem_physical(restricted, mmio_base, 4096).unwrap();
        let duplication = sys::dup(memory, rights::ALL);
        let (send, receive) = sys::channel_create().unwrap();
        let transfer = sys::channel_write(send, b"", &[memory]);
        t.check("physical memory preserves delegation restrictions", duplication == Err(Error::AccessDenied)
            && transfer == Err(Error::AccessDenied) && maps(memory, vm::READ), "");
        if let Ok(handle) = duplication { sys::close(handle).unwrap(); }
        if transfer.is_ok() {
            let mut handles = [Handle(0)];
            sys::channel_read(receive, &mut [], &mut handles, dross_rt::FOREVER).unwrap();
            sys::close(handles[0]).unwrap();
        } else { sys::close(memory).unwrap(); }
        for handle in [restricted, send, receive] { sys::close(handle).unwrap(); }

        let neither = sys::dup(resource, rights::DUPLICATE).unwrap();
        let result = sys::mem_physical(neither, mmio_base, 4096);
        t.check("physical resource requires read or write authority", result == Err(Error::AccessDenied), "");
        if let Ok(handle) = result { sys::close(handle).unwrap(); }
        sys::close(neither).unwrap();
        let memory = sys::mem_physical(resource, mmio_base, 4096).unwrap();
        t.check("physical full authority remains writable and non-executable", maps(memory, vm::READ | vm::WRITE)
            && !maps(memory, vm::READ | vm::EXECUTE), "");
        sys::close(memory).unwrap();
    }

    if let Some(iommu) = b.handle("resource/iommu") {
        let read_only = sys::dup(iommu, rights::ALL & !rights::WRITE).unwrap();
        t.check("DMA domain creation requires write authority", sys::dma_domain_create(read_only) == Err(Error::AccessDenied), "");
        sys::close(read_only).unwrap();
        if let Ok(domain) = sys::dma_domain_create(iommu) {
            // Deliberately supplies a BDF wider than the native ABI permits.
            let oversized = sys::raw(dross_abi::sys::DMA_ATTACH, [domain.0 as u64, iommu.0 as u64, 1 << 16, 0, 0, 0]);
            t.check("oversized DMA device rejected", oversized == Err(Error::InvalidArgs), "");
            let unreadable = sys::dup(m, rights::ALL & !rights::READ).unwrap();
            let denied_read = sys::dma_map(domain, unreadable, 0, 4096, 0x100000, dma::READ) == Err(Error::AccessDenied);
            let invalid = sys::dma_map(domain, m, 0, 4096, 0x100000, 1 << 20) == Err(Error::InvalidArgs);
            t.check("DMA read authority and valid flags", denied_read && invalid, "");
            let msi = [dma::MSI_WINDOW.start, dma::MSI_WINDOW.end - 4096].iter()
                .all(|&iova| sys::dma_map(domain, m, 0, 4096, iova, dma::READ) == Err(Error::OutOfRange));
            t.check("DMA refuses the MSI window", msi, "");
            sys::close(unreadable).unwrap();
            let readonly = sys::dup(m, rights::ALL & !rights::WRITE).unwrap();
            let denied = sys::dma_map(domain, readonly, 0, 4096, 0x100000, dma::WRITE) == Err(Error::AccessDenied)
                && sys::dma_map(domain, me, 0, 4096, 0x100000, dma::WRITE) == Err(Error::AccessDenied);
            let readable = sys::dma_map(domain, readonly, 0, 4096, 0x100000, dma::READ).is_ok()
                && sys::dma_unmap(domain, 0x100000, 4096).is_ok();
            t.check("DMA respects memory write rights", denied && readable, "");
            sys::close(readonly).unwrap(); sys::close(domain).unwrap();
        }
    }
    if let Some(irq) = b.handle("resource/irq") {
        let notification = sys::notify_create().unwrap();
        t.check("oversized interrupt CPU rejected", sys::irq_msi(irq, notification, 1, 1u64 << 32, None) == Err(Error::InvalidArgs), "");
        let read_only = sys::dup(irq, rights::ALL & !rights::WRITE).unwrap();
        t.check("interrupt allocation requires write authority", sys::irq_msi(read_only, notification, 1, 0, None) == Err(Error::AccessDenied), "");
        sys::close(read_only).unwrap();
        // A resource covering one number allows one live MSI; closing it makes room again. Where the IOMMU remaps
        // interrupts an MSI needs its sending function: name QEMU's edu device (00:02.0), which is ignored otherwise.
        let edu = Some(0x0010);
        let one = sys::resource_sub(irq, 7, 1).unwrap();
        let first = sys::irq_msi(one, notification, 1, 0, edu);
        let full = sys::irq_msi(one, notification, 1, 0, edu) == Err(Error::NoResources);
        let again = first.map(|(h, _, _)| sys::close(h).unwrap()).is_ok()
            && sys::irq_msi(one, notification, 1, 0, edu).map(|(h, _, _)| sys::close(h).unwrap()).is_ok();
        t.check("an Irq resource's range bounds its live MSIs", full && again, "");
        sys::close(one).unwrap();
        sys::close(notification).unwrap();
    }
    if let Some(system) = b.handle("resource/system") {
        let system = sys::dup(system, rights::READ).unwrap();
        let exit = sys::raw(dross_abi::sys::SYSTEM_EXIT, [system.0 as u64, 0, 0, 0, 0, 0]) == Err(Error::AccessDenied);
        if let Some(com1) = b.handle("resource/com1") {
            let com1 = sys::dup(com1, rights::READ).unwrap();
            let ports = sys::ioport_enable(com1, 0x3f8, 8) == Err(Error::AccessDenied);
            t.check("IOPORT_ENABLE and SYSTEM_EXIT need WRITE", ports && exit, "");
            sys::close(com1).unwrap();
        } else {
            t.check("SYSTEM_EXIT needs WRITE", exit, "");
        }
        sys::close(system).unwrap();
    }

    // The kernel writes control characters in a program's log line as \xNN (the harness looks for this line).
    sys::log("log line escapes \x1b[31m and \n[    0.000000] end");

    // A line written to the log in pieces as a stream (as eprintln! does) is logged whole, once its newline comes;
    // an unfinished one waits, and is logged whole too after its time limit.
    if let Some(system) = b.handle("resource/system") {
        for piece in ["log stream: CRTC", "0", " ends at frame", "1357", ", ", "482", " completed flips\npartial ", "line"] {
            sys::log_stream(piece.as_bytes());
        }
        let whole = log_has(system, "selftest: log stream: CRTC0 ends at frame1357, 482 completed flips");
        let pieces = log_has(system, "selftest: 482") || log_has(system, "selftest:  completed flips");
        let waiting = !log_has(system, "selftest: partial line");
        thread::sleep(dross_rt::deadline::Duration::from_millis(300));
        let timed_out = log_has(system, "selftest: partial line");
        t.check("log stream pieces make whole lines", whole && !pieces && waiting && timed_out,
            &alloc::format!("(whole {whole}, pieces {pieces}, waiting {waiting}, after the limit {timed_out})"));
    }

    // A read into a bad buffer fails without taking the message.
    {
        let mut buf = [0u8; 16];
        let (x, y) = sys::channel_create().unwrap();
        let (keep, other) = sys::channel_create().unwrap();
        sys::channel_write(x, b"kept", &[keep]).unwrap();
        sys::channel_write(x, b"bytes", &[]).unwrap();
        let read = |n, buffer: u64, handles: u64| sys::raw(n, [y.0 as u64, buffer, 8, handles, 1, 0]);
        let refused = read(dross_abi::sys::CHANNEL_READ, 0x1000, 0) == Err(Error::InvalidArgs)
            && read(dross_abi::sys::CHANNEL_READ, buf.as_mut_ptr() as u64, 0x1000) == Err(Error::InvalidArgs);
        let mut h = [Handle(0); 1];
        let first = sys::channel_read(y, &mut buf, &mut h, 0) == Ok((4, 1)) && &buf[..4] == b"kept";
        let bytes_refused = sys::raw(dross_abi::sys::CHANNEL_READ_BYTES, [y.0 as u64, 0x1000, 8, 0, 0, 0]) == Err(Error::InvalidArgs);
        let second = sys::channel_read_bytes(y, &mut buf[..8], 0) == Ok(5) && &buf[..5] == b"bytes";
        t.check("a read into a bad buffer keeps the message", refused && first && bytes_refused && second, "");
        for handle in [x, y, h[0], other] { sys::close(handle).unwrap(); }
    }

    // Malformed ELF segment ranges must not overflow or allocate from their claimed file size.
    let image = sys::mem_create(8192, 0).unwrap();
    let addr = sys::vm_map(image, 0, 8192, 0, vm::READ | vm::WRITE).unwrap();
    // SAFETY: this mapping covers two writable pages for the whole test.
    let elf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, 8192) };
    // In this machine's ELF class (`elf_image`): one program header right after the file header.
    use elf_image::{MACHINE, P_FILESZ, P_MEMSZ, P_OFFSET, P_TYPE, P_VADDR};
    let word = |elf: &mut [u8], at: usize, value: u64| {
        elf[at..at + elf_image::WORD].copy_from_slice(&value.to_le_bytes()[..elf_image::WORD]);
    };
    elf[..4].copy_from_slice(b"\x7fELF");
    elf[4] = elf_image::CLASS; elf[5] = 1;
    elf[16..18].copy_from_slice(&2u16.to_le_bytes());
    elf[18..20].copy_from_slice(&MACHINE.to_le_bytes());
    word(elf, elf_image::PHOFF, elf_image::HEADER);
    elf[elf_image::PHENTSIZE..elf_image::PHENTSIZE + 2].copy_from_slice(&elf_image::PROGRAM_HEADER.to_le_bytes());
    elf[elf_image::PHNUM..elf_image::PHNUM + 2].copy_from_slice(&1u16.to_le_bytes());
    elf[P_TYPE..P_TYPE + 4].copy_from_slice(&1u32.to_le_bytes());
    // The last 2047 bytes an address can name, whatever its width.
    word(elf, P_VADDR, u64::MAX - 2047);
    word(elf, P_MEMSZ, 1);
    let wrap = sys::spawn(image, "bad-elf", None, u64::MAX) == Err(Error::BadElf);
    word(elf, P_VADDR, 0x400000);
    word(elf, P_OFFSET, u64::MAX);
    word(elf, P_FILESZ, 1);
    let bad_offset = sys::spawn(image, "bad-elf", None, u64::MAX) == Err(Error::BadElf);
    word(elf, P_OFFSET, 0);
    word(elf, P_FILESZ, elf_image::OVERSIZED);
    word(elf, P_MEMSZ, elf_image::OVERSIZED);
    let oversized = sys::spawn(image, "bad-elf", None, u64::MAX) == Err(Error::BadElf);
    t.check("malformed ELF ranges", wrap && bad_offset && oversized, "");
    let boot = sys::notify_create().unwrap();
    let bad_cpu = sys::spawn(image, "bad-elf", Some(boot), 1u64 << 32) == Err(Error::InvalidArgs);
    let kept_boot = sys::notify_signal(boot, 1).is_ok() && sys::notify_wait(boot, 0) == Ok(1);
    t.check("oversized spawn CPU rejected", bad_cpu && kept_boot, "");
    let bad_image = sys::spawn(image, "bad-elf", Some(boot), u64::MAX) == Err(Error::BadElf);
    let restored = sys::notify_signal(boot, 2).is_ok() && sys::notify_wait(boot, 0) == Ok(2);
    let unix_launch = b.handle("unix-launch");
    // Without a Unix personality in the boot there is no Linux loader to refuse anything.
    if unix_launch.is_some() {
        let bad_linux = sys::spawn_linux_on(unix_launch, image, &["bad-elf"], &[], Some(boot)) == Err(Error::BadElf);
        let restored_linux = sys::notify_signal(boot, 4).is_ok() && sys::notify_wait(boot, 0) == Ok(4);
        t.check("failed spawn preserves bootstrap", bad_image && restored && bad_linux && restored_linux, "");
    } else {
        t.check("failed native spawn preserves bootstrap", bad_image && restored, "");
    }
    sys::close(boot).unwrap();
    if unix_launch.is_some() {
        // Linux PIE PT_PHDR arithmetic and the fallback address must not wrap either.
        elf[16..18].copy_from_slice(&3u16.to_le_bytes());
        elf[P_TYPE..P_TYPE + 4].copy_from_slice(&6u32.to_le_bytes());
        word(elf, P_VADDR, u64::MAX);
        let phdr_wrap = sys::spawn_linux_on(unix_launch, image, &["bad-elf"], &[], None) == Err(Error::BadElf);
        elf[16..18].copy_from_slice(&2u16.to_le_bytes());
        elf[P_TYPE..P_TYPE + 4].copy_from_slice(&1u32.to_le_bytes());
        word(elf, P_OFFSET, 8192);
        word(elf, P_VADDR, 4096);
        word(elf, P_FILESZ, 0);
        word(elf, P_MEMSZ, 4096);
        let phdr_underflow = sys::spawn_linux_on(unix_launch, image, &["bad-elf"], &[], None) == Err(Error::BadElf);
        t.check("malformed Linux ELF headers", phdr_wrap && phdr_underflow, "");
    }
    sys::vm_unmap(addr, 8192).unwrap();
    sys::close(image).unwrap();

    struct DropCount(Arc<AtomicU64>);
    impl Drop for DropCount { fn drop(&mut self) { self.0.fetch_add(1, Ordering::Relaxed); } }
    let drops = Arc::new(AtomicU64::new(0));
    let mut failed = true;
    for _ in 0..64 {
        let token = DropCount(drops.clone());
        failed &= thread::spawn(1u64 << 32, move || drop(token)) == Err(Error::InvalidArgs);
    }
    t.check("failed thread creation cleanup", failed && drops.load(Ordering::Relaxed) == 64, "");

    // A channel carries bytes and a handle; the handle works on the other side.
    let (x, y) = sys::channel_create().unwrap();
    let n = sys::notify_create().unwrap();
    let n2 = sys::dup(n, rights::ALL).unwrap();
    sys::channel_write(x, b"hello", &[n2]).unwrap();
    // The handle moved: it is gone here (the slot may be reused by the read below).
    let gone = sys::notify_signal(n2, 1) == Err(Error::BadHandle);
    let mut buf = [0u8; 16];
    let mut hs = [Handle(0); 4];
    let (nb, nh) = sys::channel_read(y, &mut buf, &mut hs, FOREVER).unwrap();
    sys::notify_signal(hs[0], 1 << 5).unwrap();
    let bits = sys::notify_wait(n, FOREVER).unwrap();
    t.check("channel", &buf[..nb] == b"hello" && nh == 1 && bits == 1 << 5 && gone, "");
    sys::close(x).unwrap();
    t.check("peer closed", sys::channel_read(y, &mut buf, &mut hs, FOREVER) == Err(Error::PeerClosed), "");
    // A read offers FIRST_READ_BYTES, then room for a longer message, which waits for it rather than being lost.
    {
        let (x, y) = sys::channel_create().unwrap();
        let long = alloc::vec![7u8; sys::FIRST_READ_BYTES + 1];
        sys::channel_write(x, b"short", &[]).unwrap();
        sys::channel_write(x, &long, &[]).unwrap();
        let mut bytes = alloc::vec::Vec::new();
        let short = sys::channel_read_sized(y, &mut bytes, &mut hs, 0) == Ok((5, 0))
            && &bytes[..5] == b"short" && bytes.len() == sys::FIRST_READ_BYTES;
        let grown = sys::channel_read_sized(y, &mut bytes, &mut hs, 0) == Ok((long.len(), 0))
            && bytes[..long.len()] == long[..] && bytes.len() == dross_abi::MSG_BYTES;
        t.check("sized channel read", short && grown, "");
        // PERSONALITY_NEXT leaves a request longer than offered queued; one with more handles than offered goes.
        let first = sys::notify_create().unwrap();
        let second = sys::notify_create().unwrap();
        sys::channel_write(x, &long, &[]).unwrap();
        sys::channel_write(x, b"many", &[first, second]).unwrap();
        sys::channel_write(x, b"after", &[]).unwrap();
        let mut small = [0u8; 64];
        let mut one = [Handle(0); 1];
        let kept = sys::personality_next(y, None, &mut small, &mut one) == Err(Error::BufferTooSmall);
        let mut room = alloc::vec![0u8; dross_abi::MSG_BYTES];
        let taken = sys::personality_next(y, None, &mut room, &mut one) == Ok((long.len(), 0, false));
        let skipped = sys::personality_next(y, None, &mut small, &mut one) == Ok((5, 0, false)) && &small[..5] == b"after";
        t.check("personality next keeps a long request", kept && taken && skipped, "");
        sys::close(x).unwrap();
        sys::close(y).unwrap();
    }
    // Paged memory that names the faulting page (PAGED_PAGE_REQUESTS): the request says which page, and an answer
    // with other pages of the cluster makes the fault ask again.
    {
        let (kernel_end, requests) = sys::channel_create().unwrap();
        let size = 2 * dross_abi::PAGER_CLUSTER;
        let memory = sys::mem_create_paged_flags(size, kernel_end, 5, dross_abi::PAGED_PAGE_REQUESTS).unwrap();
        let at = sys::vm_map(memory, 0, size, 0, vm::READ).unwrap();
        let wanted = dross_abi::PAGER_CLUSTER + 5 * 4096;
        let seen = Arc::new(AtomicU64::new(0));
        let reader = seen.clone();
        let toucher = thread::spawn_joinable(u64::MAX, move || {
            // SAFETY: a read-only mapping of `size` bytes, read once.
            let byte = unsafe { core::ptr::read_volatile((at + wanted) as *const u8) };
            reader.store(u64::from(byte) + 1, Ordering::Release);
        }).unwrap();
        let mut request = [0u8; 32];
        let mut asked = |request: &mut [u8; 32]| {
            let words = |r: &[u8; 32], i: usize| u64::from_le_bytes(r[i * 8..i * 8 + 8].try_into().unwrap());
            sys::channel_read(requests, request, &mut [], sys::after_ms(5000)) == Ok((24, 0))
                && (words(request, 0), words(request, 1), words(request, 2)) == (5, 1, wanted)
        };
        let first = asked(&mut request);
        // Another page of the same cluster: the fault asks again for its own.
        sys::mem_supply(memory, dross_abi::PAGER_CLUSTER, &[1u8; 4096]).unwrap();
        let again = asked(&mut request);
        sys::mem_supply(memory, wanted, &[42u8; 4096]).unwrap();
        let joined = toucher.join().is_ok();
        t.check("paged memory asks for the page that faulted", first && again && joined
            && seen.load(Ordering::Acquire) == 43, "");
        let _ = sys::vm_unmap(at, size);
        for h in [memory, requests, kernel_end] {
            let _ = sys::close(h);
        }
    }
    let first = sys::notify_create().unwrap();
    let second = sys::notify_create().unwrap();
    let failed = sys::channel_write(y, b"", &[second, first]) == Err(Error::PeerClosed);
    let restored = sys::notify_signal(first, 1).is_ok() && sys::notify_signal(second, 2).is_ok()
        && sys::notify_wait(first, 0) == Ok(1) && sys::notify_wait(second, 0) == Ok(2);
    t.check("failed transfer preserves handles", failed && restored, "");
    sys::close(first).unwrap();
    sys::close(second).unwrap();

    let (send, recv) = sys::channel_create().unwrap();
    let original = sys::notify_create().unwrap();
    let transferred = sys::dup(original, rights::ALL).unwrap();
    sys::channel_write(send, &[], &[transferred]).unwrap();
    // Deliberately passes an unmapped handle-output pointer to test error cleanup.
    let status = sys::raw(dross_abi::sys::CHANNEL_READ, [recv.0 as u64, 0, 0, 0, 1, 0]);
    t.check("channel read invalid handle output", status == Err(Error::InvalidArgs)
        && sys::notify_signal(transferred, 1) == Err(Error::BadHandle), "");
    sys::close(send).unwrap(); sys::close(recv).unwrap(); sys::close(original).unwrap();

    // Race a sender transferring a handle with the peer closing on another CPU.
    if cpus > 1 {
        struct Race { phase: AtomicU64, send: AtomicU64, handle: AtomicU64, result: AtomicU64 }
        let race = Arc::new(Race { phase: AtomicU64::new(0), send: AtomicU64::new(0), handle: AtomicU64::new(0), result: AtomicU64::new(0) });
        let other = race.clone();
        thread::spawn(1, move || {
            for _ in 0..512 {
                while other.phase.load(Ordering::Acquire) != 1 { core::hint::spin_loop(); }
                let send = Handle(other.send.load(Ordering::Relaxed) as u32);
                let handle = Handle(other.handle.load(Ordering::Relaxed) as u32);
                other.phase.store(2, Ordering::Release);
                let good = match sys::channel_write(send, b"race", &[handle]) {
                    Ok(()) => sys::notify_signal(handle, 1) == Err(Error::BadHandle),
                    Err(Error::PeerClosed) => sys::notify_signal(handle, 1).is_ok() && sys::close(handle).is_ok(),
                    _ => false,
                };
                let good = good && sys::close(send).is_ok();
                other.result.store(good as u64, Ordering::Relaxed);
                other.phase.store(3, Ordering::Release);
                while other.phase.load(Ordering::Acquire) != 0 { core::hint::spin_loop(); }
                other.phase.store(4, Ordering::Release);
            }
        }).unwrap();
        let mut good = true;
        let wait_for = |wanted: u64, different: bool| {
            let deadline = sys::after_ms(5000);
            while (race.phase.load(Ordering::Acquire) == wanted) == different {
                if sys::clock() >= deadline { return false; }
                core::hint::spin_loop();
            }
            true
        };
        for _ in 0..512 {
            let (send, recv) = sys::channel_create().unwrap();
            let n = sys::notify_create().unwrap();
            let h = sys::dup(n, rights::ALL).unwrap();
            race.send.store(send.0 as u64, Ordering::Relaxed);
            race.handle.store(h.0 as u64, Ordering::Relaxed);
            race.phase.store(1, Ordering::Release);
            if !wait_for(1, true) { good = false; break; }
            good &= sys::close(recv).is_ok();
            if !wait_for(3, false) { good = false; break; }
            good &= race.result.load(Ordering::Relaxed) == 1;
            good &= sys::close(n).is_ok();
            race.phase.store(0, Ordering::Release);
            if !wait_for(4, false) { good = false; break; }
        }
        t.check("channel close and transfer race", good, "(512 attempts)");
    }

    // Rights: a handle without SIGNAL can't signal.
    let weak = sys::dup(n, rights::WAIT | rights::DUPLICATE).unwrap();
    t.check("rights", sys::notify_signal(weak, 1) == Err(Error::AccessDenied), "");

    // A deadline.
    let t0 = sys::clock();
    let r = sys::notify_wait(n, sys::after_ms(20));
    let waited = sys::clock() - t0;
    t.check("deadline", r == Err(Error::TimedOut) && waited >= 20_000_000, &alloc::format!("(20 ms wait took {} us)", waited / 1000));

    // A thread on every CPU signals its bit.
    let done = sys::notify_create().unwrap();
    let t0 = sys::clock();
    for cpu in 0..cpus {
        let d = sys::dup(done, rights::ALL).unwrap();
        thread::spawn(cpu as u64, move || {
            sys::notify_signal(d, 1 << cpu).unwrap();
        })
        .unwrap();
    }
    let want = if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 };
    let mut got = 0;
    while got != want {
        match sys::notify_wait(done, sys::after_ms(5000)) {
            Ok(b) => got |= b,
            Err(_) => break,
        }
    }
    t.check("threads", got == want, &alloc::format!("({} cpus in {} us)", cpus, (sys::clock() - t0) / 1000));

    // Every CPU's timer: a 10 ms deadline on each.
    let waits = Arc::new((0..cpus).map(|_| AtomicU64::new(0)).collect::<alloc::vec::Vec<_>>());
    let tdone = sys::notify_create().unwrap();
    for cpu in 0..cpus {
        let (w, d) = (waits.clone(), sys::dup(tdone, rights::ALL).unwrap());
        thread::spawn(cpu as u64, move || {
            let n = sys::notify_create().unwrap();
            let t0 = sys::clock();
            let r = sys::notify_wait(n, sys::after_ms(10));
            w[cpu as usize].store(if r == Err(Error::TimedOut) { (sys::clock() - t0) / 1000 } else { u64::MAX - 1 }, Ordering::Relaxed);
            sys::notify_signal(d, 1 << cpu).unwrap();
        })
        .unwrap();
    }
    let mut got = 0;
    let t_end = sys::after_ms(2000);
    while got != want && sys::clock() < t_end {
        got |= sys::notify_wait(tdone, t_end).unwrap_or(0);
    }
    let us: alloc::vec::Vec<u64> = waits.iter().map(|w| w.load(Ordering::Relaxed)).collect();
    // On hardware within 5 ms; under QEMU on macOS the host delays timers by tens of ms, so only that they fire.
    #[cfg(target_arch = "x86_64")]
    let vm = core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0;
    #[cfg(target_arch = "x86")]
    let vm = core::arch::x86::__cpuid(1).ecx & (1 << 31) != 0;
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    let vm = true;
    let late = if vm { 1_000_000 } else { 15_000 };
    let fine = got == want && us.iter().all(|&u| (10_000..late).contains(&u));
    t.check("timers", fine, &alloc::format!("(10 ms on each cpu took {:?} us; 0 = never woke)", us));

    // The cost of entering and leaving the kernel: THREAD_SELF does nothing else. Median of 21 runs, so a
    // time slice lost to the host or another thread doesn't count.
    let runs = bench::null_syscall_runs();
    let tenths = runs[10] / 2_000;
    t.check("null system call", true, &alloc::format!("(median {}.{} ns per call, {}.{} to {}.{} over 21 runs of 20000)",
        tenths / 10, tenths % 10, runs[0] / 2_000 / 10, runs[0] / 2_000 % 10, runs[20] / 2_000 / 10, runs[20] / 2_000 % 10));

    // Duplicating and closing a channel handle: this once asked for a trace of every channel at each close.
    {
        let (x, y) = sys::channel_create().unwrap();
        let start = sys::clock();
        for _ in 0..20_000 {
            sys::close(sys::dup(x, rights::ALL).unwrap()).unwrap();
        }
        let ns = (sys::clock() - start) / 20_000;
        t.check("dup and close", true, &alloc::format!("({ns} ns per pair over 20000)"));
        sys::close(x).unwrap();
        sys::close(y).unwrap();
    }
    // Messages streamed to a thread on another CPU, as fast as the queue takes them.
    if cpus > 1 {
        const COUNT: u64 = 50_000;
        let (p, q) = sys::channel_create().unwrap();
        let received = Arc::new(AtomicU64::new(0));
        let counted = received.clone();
        let reader = thread::spawn_joinable(1, move || {
            let mut b = [0u8; 256];
            while counted.load(Ordering::Relaxed) < COUNT && sys::channel_read(q, &mut b, &mut [], FOREVER).is_ok() {
                counted.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap();
        let payload = [7u8; 256];
        let start = sys::clock();
        let mut sent = 0;
        while sent < COUNT {
            match sys::channel_write(p, &payload, &[]) {
                Ok(()) => sent += 1,
                Err(Error::ShouldWait) => sys::yield_now(),
                Err(_) => break,
            }
        }
        reader.join().unwrap();
        let ns = sys::clock() - start;
        let got = received.load(Ordering::Relaxed);
        t.check("channel stream", got == COUNT, &alloc::format!("({} messages of 256 bytes a second, cpu 0 -> 1)",
            COUNT * 1_000_000_000 / ns.max(1)));
        sys::close(p).unwrap();
        sys::close(q).unwrap();
    }

    // Round trips to a thread on another CPU.
    if cpus > 1 {
        let (ok, each) = bench::round_trips();
        // The median: a mean would be dominated by the odd time slice lost to another thread on the CPU.
        let ns = each[each.len() / 2];
        t.check("round trips", ok, &alloc::format!("(cpu 0 <-> cpu 1: median {}.{} us)", ns / 1000, ns % 1000 / 100));
        let pct = |l: &alloc::vec::Vec<u64>| alloc::format!("min {} p50 {} p99 {} max {} ns", l[0], l[l.len() / 2], l[l.len() * 99 / 100], l[l.len() - 1]);
        for (blocking, pause) in [(true, true), (false, true), (true, false)] {
            let (there, back, rt) = one_way(blocking, pause);
            t.check(
                &alloc::format!("latency {} {}", if blocking { "blocked" } else { "spinning" }, if pause { "paced" } else { "back to back" }),
                there.len() == 1000,
                &alloc::format!("(cpu 0 -> 1: {}; 1 -> 0: {}; round trip: {})", pct(&there), pct(&back), pct(&rt)),
            );
        }
    }

    // Extended state survives switches between threads on one CPU.
    let cpu = (cpus - 1) as u64;
    let fpu_done = sys::notify_create().unwrap();
    for k in 1..=2u64 {
        let d = sys::dup(fpu_done, rights::ALL).unwrap();
        thread::spawn(cpu, move || {
            let pattern = 0x1111_1111_1111_1111u64 * k;
            let mut ok = true;
            for _ in 0..200 {
                let out: u64;
                // SAFETY: xmm0 is caller-saved and this code uses no other SSE.
                #[cfg(target_arch = "x86_64")]
                unsafe {
                    core::arch::asm!("movq xmm0, {}", in(reg) pattern);
                    sys::yield_now();
                    core::arch::asm!("movq {}, xmm0", out(reg) out);
                }
                // Without SSE the state is the x87's: a 64-bit integer is exact in a register's mantissa.
                // SAFETY: the register pushed is popped again, and nothing between uses the x87 stack.
                #[cfg(target_arch = "x86")]
                unsafe {
                    let mut back = 0u64;
                    core::arch::asm!("fild qword ptr [{}]", in(reg) &pattern, options(nostack));
                    sys::yield_now();
                    core::arch::asm!("fistp qword ptr [{}]", in(reg) &mut back, options(nostack));
                    out = back;
                }
                // RISC-V D-extension: preserve a 64-bit bit pattern in ft0 across yield_now.
                #[cfg(any(target_arch = "riscv64", target_arch = "riscv32"))]
                unsafe {
                    let mut back = 0u64;
                    core::arch::asm!("fld ft0, 0({})", in(reg) &pattern, options(nostack));
                    sys::yield_now();
                    core::arch::asm!("fsd ft0, 0({})", in(reg) &mut back, options(nostack));
                    out = back;
                }
                #[cfg(target_arch = "aarch64")]
                unsafe {
                    core::arch::asm!("fmov d0, {}", in(reg) pattern);
                    sys::yield_now();
                    core::arch::asm!("fmov {}, d0", out(reg) out);
                }
                ok &= out == pattern;
            }
            sys::notify_signal(d, if ok { 1 << k } else { 1 << (k + 8) }).unwrap();
        })
        .unwrap();
    }
    let mut got = 0;
    while got & 0b110 != 0b110 && got >> 8 == 0 {
        got |= sys::notify_wait(fpu_done, sys::after_ms(5000)).unwrap_or(1 << 15);
    }
    t.check("extended state", got == 0b110, "");

    // Preemption: two threads that never block both run on one CPU.
    let counts = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let stop = sys::clock() + 300_000_000;
    let pre = sys::notify_create().unwrap();
    for k in 0..2 {
        let c = counts.clone();
        let d = sys::dup(pre, rights::ALL).unwrap();
        thread::spawn(cpu, move || {
            while sys::clock() < stop {
                c[k].fetch_add(1, Ordering::Relaxed);
            }
            sys::notify_signal(d, 1 << k).unwrap();
        })
        .unwrap();
    }
    let mut got = 0;
    while got != 0b11 {
        got |= sys::notify_wait(pre, sys::after_ms(5000)).unwrap_or(0b100);
        if got & 0b100 != 0 {
            break;
        }
    }
    let (c0, c1) = (counts[0].load(Ordering::Relaxed), counts[1].load(Ordering::Relaxed));
    t.check("preemption", got == 0b11 && c0 > 0 && c1 > 0, &alloc::format!("({c0} and {c1} loops)"));

    // Children: exit codes, and faults that end only the child.
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    let children: &[(&str, i64)] = &[
        ("exit42", 42),
        ("page-fault", -1014),
        ("port-denied", -1013),
        ("read-only", -1014),
        ("serial", 0),
        ("log-wait", 0),
    ];
    #[cfg(not(any(target_arch = "x86_64", target_arch = "x86")))]
    let children: &[(&str, i64)] = &[
        ("exit42", 42),
        ("page-fault", -1),
        ("illegal-insn", -1),
        ("read-only", -1),
    ];
    for &(mode, want) in children {
        let mut bb = Builder::default().value("mode", mode);
        if mode == "serial" || mode == "log-wait" {
            bb = bb.handle("resource/com1", sys::dup(b.handle("resource/com1").unwrap(), rights::ALL).unwrap());
        }
        let img = sys::dup(me, rights::ALL).unwrap();
        let code = bootstrap::spawn(img, mode, bb, u64::MAX).and_then(|p| sys::process_wait(p, sys::after_ms(10_000)));
        t.check(&alloc::format!("child {mode}"), code == Ok(want), &alloc::format!("(exit {code:?})"));
    }

    // A 32-bit machine's memory is small enough to size by what the tests reached: the census logs how deep the
    // kernel stacks of all the threads above went (kernel/src/census.rs).
    #[cfg(target_pointer_width = "32")]
    if let Some(system) = b.handle("resource/system") {
        let _ = sys::system_memory_census(system);
    }
    println!("{} passed, {} failed", t.passed, t.failed);
    if t.failed == 0 { 0 } else { 1 }
}

/// Whether a native diagnostic record contains exactly `line`.
fn log_has(system: Handle, line: &str) -> bool {
    let mut cursor = 0u64;
    let mut buffer = alloc::vec![0u8; 16 << 10];
    while let Ok(record) = sys::log_read_record(system, &mut cursor, &mut buffer) {
        if record.text == line.as_bytes() {
            return true;
        }
    }
    false
}

fn backing_bytes() -> u64 {
    sys::account_info(Handle(0)).unwrap()[0]
}

/// Where an executable's header keeps what the malformed-image tests set, in this machine's ELF class, and the
/// machine number its loader takes.
#[cfg(target_pointer_width = "64")]
mod elf_image {
    pub const CLASS: u8 = 2;
    pub const WORD: usize = 8;
    pub const HEADER: u64 = 64;
    pub const PROGRAM_HEADER: u16 = 56;
    pub const PHOFF: usize = 32;
    pub const PHENTSIZE: usize = 54;
    pub const PHNUM: usize = 56;
    pub const P_TYPE: usize = 64;
    pub const P_OFFSET: usize = 72;
    pub const P_VADDR: usize = 80;
    pub const P_FILESZ: usize = 96;
    pub const P_MEMSZ: usize = 104;
    /// A segment size no image or address space holds.
    pub const OVERSIZED: u64 = 1 << 36;
    #[cfg(target_arch = "x86_64")]
    pub const MACHINE: u16 = 0x3e;
    #[cfg(target_arch = "aarch64")]
    pub const MACHINE: u16 = 0xb7;
    #[cfg(target_arch = "riscv64")]
    pub const MACHINE: u16 = 0xf3;
}
#[cfg(target_pointer_width = "32")]
mod elf_image {
    pub const CLASS: u8 = 1;
    pub const WORD: usize = 4;
    pub const HEADER: u64 = 52;
    pub const PROGRAM_HEADER: u16 = 32;
    pub const PHOFF: usize = 28;
    pub const PHENTSIZE: usize = 42;
    pub const PHNUM: usize = 44;
    pub const P_TYPE: usize = 52;
    pub const P_OFFSET: usize = 56;
    pub const P_VADDR: usize = 60;
    pub const P_FILESZ: usize = 68;
    pub const P_MEMSZ: usize = 72;
    pub const OVERSIZED: u64 = 1 << 31;
    #[cfg(target_arch = "x86")]
    pub const MACHINE: u16 = 3;
    #[cfg(target_arch = "riscv32")]
    pub const MACHINE: u16 = 0xf3;
}
