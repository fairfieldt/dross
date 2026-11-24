#![no_std]
#![no_main]
extern crate alloc;
use core::sync::atomic::{AtomicU32, Ordering};
use dross_rt::{Error, Handle, sys, thread};
#[path = "../../selftest/src/sched_tests.rs"]
mod sched_tests;
dross_rt::main!(main);
#[cfg(target_arch = "riscv64")]
core::arch::global_asm!(
    r#"
.global rv_fp_probe
rv_fp_probe:
    addi sp, sp, -16
    sd s0, 0(sp)
    mv s0, a0
    fmv.d.x ft0, a0
    fmv.d.x ft11, a0
    frcsr t2
    li t0, 0x60
    fscsr t0
    mv t3, tp
    li tp, 0xdeadbeef
    li t1, 100
1:
    li a7, 0x40000004
    ecall
    addi t1, t1, -1
    bnez t1, 1b
    fmv.x.d a0, ft0
    xor a0, a0, s0
    fmv.x.d a1, ft11
    xor a1, a1, s0
    or a0, a0, a1
    frcsr t0
    xori t0, t0, 0x60
    or a0, a0, t0
    li t0, 0xdeadbeef
    xor t0, t0, tp
    or a0, a0, t0
    mv tp, t3
    fscsr t2
    ld s0, 0(sp)
    addi sp, sp, 16
    ret
"#
);
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    r#"
.global rv_fp_probe
rv_fp_probe:
    mov x9, x0
    fmov d0, x0
    fmov d31, x0
    mrs x10, fpcr
    mov x11, #0x400000
    msr fpcr, x11
    mrs x12, tpidr_el0
    movz x13, #0xbeef
    movk x13, #0xdead, lsl #16
    msr tpidr_el0, x13
    mov x14, #100
1:
    movz x8, #0x4000, lsl #16
    orr x8, x8, #4
    svc #0
    subs x14, x14, #1
    b.ne 1b
    fmov x0, d0
    eor x0, x0, x9
    fmov x1, d31
    eor x1, x1, x9
    orr x0, x0, x1
    mrs x1, fpcr
    eor x1, x1, #0x400000
    orr x0, x0, x1
    mrs x1, tpidr_el0
    eor x1, x1, x13
    orr x0, x0, x1
    msr tpidr_el0, x12
    msr fpcr, x10
    ret
"#
);
unsafe extern "C" {
    fn rv_fp_probe(seed: u64) -> u64;
}
fn context_probe(seed: u64) {
    assert_eq!(unsafe { rv_fp_probe(seed) }, 0);
}

// A process's last references go just after its exit is published, on the CPU it last ran on.
fn empty_account(account: Handle) {
    let deadline = sys::after_ms(2000);
    while sys::account_info(account).unwrap()[0] != 0 && sys::clock() < deadline {
        sys::yield_now();
    }
    assert_eq!(sys::account_info(account).unwrap()[0], 0);
}

fn settled_memory(system: Handle, timer: Handle) -> sys::SystemMemoryInfo {
    // Match the churn test's quiescence rule: account zero can precede the last cross-CPU heap/stack retirement.
    let deadline = sys::after_ms(2000);
    let mut previous = sys::system_memory_info(system).unwrap();
    let mut stable = 0;
    while sys::clock() < deadline {
        assert_eq!(sys::notify_wait(timer, sys::after_ms(10)), Err(Error::TimedOut));
        sys::channel_collect(system).unwrap();
        let now = sys::system_memory_info(system).unwrap();
        if now == previous && !now.reclaim_pending { stable += 1; } else { stable = 0; }
        if stable == 3 { return now; }
        previous = now;
    }
    panic!("global memory did not settle: {previous:?}");
}

static DONE: AtomicU32 = AtomicU32::new(0);
// A PL011: receive interrupt mask, then data. Reading the data clears its interrupt.
#[cfg(target_arch = "aarch64")]
fn uart_receive_interrupt(mapped: u64, _sifive: bool, on: bool) {
    dross_abi::io::write32(mapped + 0x38, if on { 1 << 4 } else { 0 });
    dross_abi::io::device_fence();
}
#[cfg(target_arch = "aarch64")]
fn uart_read(mapped: u64, _sifive: bool) -> Option<u8> {
    (dross_abi::io::read32(mapped + 0x18) & (1 << 4) == 0).then(|| dross_abi::io::read32(mapped) as u8)
}
#[cfg(not(target_arch = "aarch64"))]
fn uart_receive_interrupt(mapped: u64, sifive: bool, on: bool) {
    unsafe {
        if sifive {
            if on {
                ((mapped + 12) as *mut u32).write_volatile(1);
            }
            ((mapped + 16) as *mut u32).write_volatile(if on { 2 } else { 0 });
        } else {
            ((mapped + 1) as *mut u8).write_volatile(on as u8);
        }
    }
    dross_abi::io::device_fence();
}
#[cfg(not(target_arch = "aarch64"))]
fn uart_read(mapped: u64, sifive: bool) -> Option<u8> {
    unsafe {
        if sifive {
            let value = ((mapped + 4) as *const u32).read_volatile();
            (value & 0x8000_0000 == 0).then_some(value as u8)
        } else if ((mapped + 5) as *const u8).read_volatile() & 1 == 0 {
            None
        } else {
            let value = (mapped as *const u8).read_volatile();
            ((mapped + 2) as *const u8).read_volatile();
            Some(value)
        }
    }
}
fn main(boot: Handle) -> i32 {
    let mut bytes = [0u8; 32];
    let mut handles = [Handle(0); 8];
    let (n, nh) = sys::channel_read(boot, &mut bytes, &mut handles, sys::after_ms(3000)).unwrap();
    if n == 1 {
        if bytes[0] == b'F' {
            // User load fault must terminate this child, not the kernel.
            unsafe {
                core::ptr::read_volatile(0x3000 as *const u64);
            }
            panic!("fault did not terminate child");
        }
        let memory = handles[0];
        assert_eq!(nh, 1);
        let at = sys::vm_map(
            memory,
            0,
            4096,
            0,
            dross_abi::vm::READ | dross_abi::vm::WRITE,
        )
        .unwrap();
        unsafe {
            assert_eq!((at as *const u64).read_volatile(), 0x12345678);
            (at as *mut u64).write_volatile(0xabcdef);
        }
        sys::vm_unmap(at, 4096).unwrap();
        sys::close(memory).unwrap();
        // Goes with this process, though the channel's other end stays open.
        let notify = sys::notify_create().unwrap();
        sys::channel_bind(boot, notify, 1).unwrap();
        sys::channel_write(boot, b"reply", &[]).unwrap();
        return 42;
    }
    assert_eq!(nh, 4);
    #[cfg(target_arch = "aarch64")]
    {
        for retired in [145, 146] {
            assert_eq!(sys::raw(retired, [0; 6]), Err(dross_abi::Error::BadSyscall));
        }
        assert_eq!(sys::qcom_key_wait(handles[2]), Err(dross_abi::Error::WrongType));
        sys::log("rv-smoke: retired PMIC calls and scoped KeyWait refused");
    }

    let physical = handles[2];
    let irq_resource = handles[3];
    let image = handles[0];
    let system = handles[1];
    // RANDOM is a native boundary too. Missing boot entropy must not be
    // replaced by a clock, while a seeded stream must advance between calls.
    let mut first=[0xa5;32];
    match sys::random(&mut first) {
        Err(Error::ShouldWait)=>{
            assert_eq!(first,[0xa5;32]);
            sys::log("rv-smoke: unseeded RANDOM returns ShouldWait passed");
        },
        Ok(())=>{
            let mut second=[0xa5;32];sys::random(&mut second).unwrap();
            assert_ne!(first,[0;32]);assert_ne!(second,[0;32]);
            assert_ne!(first,[0xa5;32]);assert_ne!(second,[0xa5;32]);assert_ne!(first,second);
            sys::log("rv-smoke: seeded RANDOM distinct nontrivial buffers passed");
        },
        Err(error)=>panic!("native RANDOM: {error:?}"),
    }
    // The kernel bounds each RANDOM syscall; the SDK deliberately chunks
    // larger buffers. Check both contracts rather than treating the wrapper
    // as a single syscall (results/apple-m2/20261110-preflight/joint-servo-topology-0f9/).
    let mut oversized=[0xa5;dross_abi::MSG_BYTES+1];
    assert_eq!(sys::raw(dross_abi::sys::RANDOM,
        [oversized.as_mut_ptr() as u64, oversized.len() as u64, 0, 0, 0, 0]),
        Err(Error::InvalidArgs));
    assert!(oversized.iter().all(|&b|b==0xa5));
    let mut chunked=[0xa5;dross_abi::MSG_BYTES+32];
    sys::random(&mut chunked).unwrap();
    assert!(chunked[..dross_abi::MSG_BYTES].iter().any(|&b|b!=0xa5));
    assert!(chunked[dross_abi::MSG_BYTES..].iter().any(|&b|b!=0xa5));
    sys::log("rv-smoke: chunked RANDOM spans multiple bounded syscalls passed");
    sys::log("rv-smoke: native RANDOM boundary and oversized output passed");
    sys::log("rv-smoke: native process and bootstrap passed");
    // A timeout exercises hardware timer interrupts and blocking wakeup.
    let notification = sys::notify_create().unwrap();
    let before = sys::clock();
    assert_eq!(
        sys::notify_wait(notification, sys::after_ms(20)),
        Err(Error::TimedOut)
    );
    assert!(sys::clock() >= before + 20_000_000);
    sys::close(notification).unwrap();
    let timer = sys::timer_create().unwrap();
    let queue = sys::event_queue_create(8).unwrap();
    sys::object_subscribe(queue, timer, dross_abi::event::EXPIRED, 99).unwrap();
    sys::timer_arm(timer, sys::after_ms(10)).unwrap();
    let event = sys::event_queue_wait(queue, sys::after_ms(1000)).unwrap();
    assert_eq!(event.key, 99);
    sys::close(timer).unwrap();
    sys::close(queue).unwrap();
    sys::log("rv-smoke: timer deadlines and event queue passed");
    for cpu in 0..sys::cpu_count() {
        let t = thread::spawn(cpu as u64, move || {
            context_probe(0x12340000 + cpu as u64);
            DONE.fetch_add(1, Ordering::SeqCst);
        })
        .unwrap();
        sys::thread_wait(t, sys::after_ms(3000)).unwrap();
        sys::close(t).unwrap();
    }
    assert_eq!(DONE.load(Ordering::SeqCst), sys::cpu_count());
    let a = thread::spawn(0, || context_probe(0xaaaaaaaa)).unwrap();
    let b = thread::spawn(0, || context_probe(0x55555555)).unwrap();
    sys::thread_wait(a, sys::after_ms(3000)).unwrap();
    sys::thread_wait(b, sys::after_ms(3000)).unwrap();
    sys::close(a).unwrap();
    sys::close(b).unwrap();
    sys::log("rv-smoke: FP, FCSR and untrusted TP preservation passed");
    sys::log("rv-smoke: threads and cross-core wakeups passed");
    let cpu = (sys::cpu_count() - 1) as u64;
    let joined = sched_tests::join_wake(cpu);
    let killed = sched_tests::kill_preempted(cpu);
    let new = if cpu > 0 { sched_tests::kill_new(cpu, 0) } else { 0 };
    sys::log(&alloc::format!(
        "rv-smoke: sched: cpu {cpu}: spinner loops before the join wake {joined}, after the kill {killed}; new-thread kill worst {} us",
        if new == u64::MAX { new } else { new / 1000 }
    ));
    assert!(joined == 0 && killed == 0 && new != u64::MAX);
    sys::log("rv-smoke: same-CPU wake and kill latency passed");
    assert!(sched_tests::affinity_timer());
    sys::log("rv-smoke: CPU affinity and timed-wait migration passed");
    let account = sys::account_create(system, 32 << 20).unwrap();
    let limited = sys::account_create(system, 1024).unwrap();
    assert_eq!(
        sys::spawn_in(limited, image, "over-budget", None, 0),
        Err(Error::NoMemory)
    );
    assert_eq!(sys::account_info(limited).unwrap()[0], 0);
    sys::close(limited).unwrap();
    let timer = sys::notify_create().unwrap();
    let mut baseline = None;
    // Warm the exact workload before measuring sixteen more repetitions, as in the bounded churn suite.
    for iteration in 0..24 {
        let memory = sys::mem_create(4096, 0).unwrap();
        let at = sys::vm_map(memory, 0, 4096, 0, 3).unwrap();
        unsafe {
            (at as *mut u64).write_volatile(0x12345678);
        }
        let (mine, theirs) = sys::channel_create().unwrap();
        // Sending moves the duplicate; original keeps the shared backing alive.
        let duplicate = sys::dup(memory, dross_abi::rights::ALL).unwrap();
        sys::channel_write(mine, b"C", &[duplicate]).unwrap();
        let p = sys::spawn_in(account, image, "ipc-child", Some(theirs), u64::MAX).unwrap();
        let mut reply = [0; 8];
        assert_eq!(
            sys::channel_read(mine, &mut reply, &mut [], sys::after_ms(3000))
                .unwrap()
                .0,
            5
        );
        assert_eq!(&reply[..5], b"reply");
        assert_eq!(sys::process_wait(p, sys::after_ms(3000)).unwrap(), 42);
        assert_eq!(unsafe { (at as *const u64).read_volatile() }, 0xabcdef);
        sys::close(p).unwrap();
        sys::vm_unmap(at, 4096).unwrap();
        sys::close(memory).unwrap();
        empty_account(account);
        sys::close(mine).unwrap();
        let memory = settled_memory(system, timer);
        if iteration == 7 {
            baseline = Some(memory);
        } else if iteration > 7 {
            assert_eq!(Some(memory), baseline);
        }
    }
    sys::close(timer).unwrap();
    sys::log("rv-smoke: process IPC, handle transfer and account reclamation passed");
    let (mine, theirs) = sys::channel_create().unwrap();
    sys::channel_write(mine, b"F", &[]).unwrap();
    let p = sys::spawn_in(account, image, "fault-child", Some(theirs), u64::MAX).unwrap();
    assert_eq!(sys::process_wait(p, sys::after_ms(3000)).unwrap(), -1);
    sys::close(p).unwrap();
    sys::close(mine).unwrap();
    empty_account(account);
    sys::close(account).unwrap();
    sys::log("rv-smoke: user fault containment and reclamation passed");
    let base = u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let source = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let sifive = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) != 0;
    if base == 0 {
        sys::log("rv-smoke: no UART to receive from: skipped");
        sys::log("rv-smoke: PASS");
        return sys::system_exit(system, 0);
    }
    let memory = sys::mem_physical(physical, base & !4095, 4096).unwrap();
    assert_eq!(
        sys::vm_map(
            memory,
            0,
            4096,
            0,
            dross_abi::vm::READ | dross_abi::vm::EXECUTE
        ),
        Err(Error::AccessDenied)
    );
    let mapped = sys::vm_map(memory, 0, 4096, 0, 3).unwrap() + base % 4096;
    let notification = sys::notify_create().unwrap();
    assert!(sys::irq_bind(irq_resource, source + 1, notification, 1, 0).is_err());
    let irq = sys::irq_bind(irq_resource, source, notification, 1, 0).unwrap();
    uart_receive_interrupt(mapped, sifive, true);
    sys::log("rv-smoke: UART RX ready");
    for _ in 0..2 {
        // A wakeup needn't mean data: QEMU's 16550 can leave the PLIC a second interrupt for a byte
        // already read (results/rv64-virt-uart-20261106). The deadline still needs the byte itself.
        let end = sys::after_ms(10000);
        let byte = loop {
            assert_eq!(sys::notify_wait(notification, end).unwrap(), 1);
            let byte = uart_read(mapped, sifive);
            // Disable RX IRQ while draining, then re-enable source and controller.
            dross_abi::io::device_fence();
            sys::irq_ack(irq).unwrap();
            if let Some(byte) = byte {
                break byte;
            }
            sys::log("rv-smoke: UART interrupt without data");
        };
        assert_eq!(byte, b'Z');
        sys::log("rv-smoke: UART RX received");
    }
    uart_receive_interrupt(mapped, sifive, false);
    sys::close(irq).unwrap();
    sys::close(notification).unwrap();
    sys::vm_unmap(mapped & !4095, 4096).unwrap();
    sys::log("rv-smoke: wired IRQ authority, ACK and UART RX passed");
    #[cfg(target_arch = "riscv64")]
    {
        let mapped = sys::vm_map(memory, 0, 4096, 0, 3).unwrap() + base % 4096;
        plic_churn(irq_resource, source, mapped, sifive);
        sys::vm_unmap(mapped & !4095, 4096).unwrap();
    }
    sys::close(memory).unwrap();
    sys::log("rv-smoke: PASS");
    sys::system_exit(system, 0)
}

/// Binds the UART's source to each hart in turn and closes it while the UART's transmit interrupt rises (the
/// idle transmitter asserts it as soon as it is enabled), so claims race closes and rebinds on other harts. The
/// line must still deliver afterwards: a claim completed while its source was disabled would leave it dead.
/// The interrupt is lowered and raised again each time, since a level that never drops gives QEMU's PLIC
/// nothing new to pend after a completion.
#[cfg(target_arch = "riscv64")]
fn plic_churn(irq_resource: Handle, source: u32, mapped: u64, sifive: bool) {
    let notification = sys::notify_create().unwrap();
    let mut harts = 0;
    while let Ok(irq) = sys::irq_bind(irq_resource, source, notification, 1, harts) {
        sys::close(irq).unwrap();
        harts += 1;
    }
    assert!(harts > 0);
    plic_deliveries(irq_resource, source, mapped, sifive, harts, "before churn");
    for i in 0..3000u32 {
        let irq = sys::irq_bind(irq_resource, source, notification, 1, i % harts).unwrap();
        uart_transmit_interrupt(mapped, sifive, true);
        if i % 3 == 0 {
            sys::irq_ack(irq).unwrap();
        }
        sys::close(irq).unwrap();
        uart_transmit_interrupt(mapped, sifive, false);
    }
    sys::close(notification).unwrap();
    plic_deliveries(irq_resource, source, mapped, sifive, harts, "after churn");
    sys::log("rv-smoke: PLIC bind/close churn on a live interrupt passed");
}

/// Each hart in turn gets the source and must be told when the transmit interrupt rises.
#[cfg(target_arch = "riscv64")]
fn plic_deliveries(irq_resource: Handle, source: u32, mapped: u64, sifive: bool, harts: u32, when: &str) {
    let notification = sys::notify_create().unwrap();
    for hart in 0..harts {
        let irq = sys::irq_bind(irq_resource, source, notification, 1, hart).unwrap();
        uart_transmit_interrupt(mapped, sifive, true);
        let got = sys::notify_wait(notification, sys::after_ms(2000));
        uart_transmit_interrupt(mapped, sifive, false);
        sys::close(irq).unwrap();
        if got != Ok(1) {
            sys::log(&alloc::format!("rv-smoke: PLIC hart {hart} got {got:?} {when}"));
            panic!("PLIC source dead {when}");
        }
    }
    sys::close(notification).unwrap();
}

#[cfg(target_arch = "riscv64")]
fn uart_transmit_interrupt(mapped: u64, sifive: bool, on: bool) {
    unsafe {
        if sifive {
            // txcnt 1: the transmit watermark is pending whenever the FIFO is empty.
            let txctrl = (mapped + 8) as *mut u32;
            txctrl.write_volatile(txctrl.read_volatile() & !(7 << 16) | (on as u32) << 16);
            ((mapped + 16) as *mut u32).write_volatile(on as u32);
        } else {
            ((mapped + 1) as *mut u8).write_volatile((on as u8) << 1);
        }
    }
    dross_abi::io::device_fence();
}
