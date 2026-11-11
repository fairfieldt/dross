//! Exercise the actual C interpreter through the Rust host ABI, using fake
//! physical memory and fixed registers. No machine IO or host MMIO is accessed.
extern crate std;
use super::*;
use alloc::{boxed::Box, vec, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};
use core::{cell::UnsafeCell, ptr};

struct FakeHost {
    tables: Vec<(u64, Box<[UnsafeCell<u8>]>)>,
    io: spin::Mutex<Box<[u8]>>,
    clock: AtomicU64,
    buttons: AtomicU64,
    sci: spin::Mutex<Option<(InterruptHandler, usize)>>,
    writes: spin::Mutex<Vec<(u16, u8, u32)>>,
    deny_rtc_enable: core::sync::atomic::AtomicBool,
    rtc_armed_at: AtomicU64,
    rtc_fault: core::sync::atomic::AtomicBool,
    deadline: AtomicU64,
    ignore_wake_gpe: core::sync::atomic::AtomicBool,
}
// A single Runtime owns this fake physical memory, including writable FACS.
unsafe impl Sync for FakeHost {}
fn checksum(table: &mut [u8], at: usize) {
    table[at] = 0;
    table[at] = 0u8.wrapping_sub(table.iter().fold(0u8, |sum, &v| sum.wrapping_add(v)));
}
fn sdt(signature: &[u8; 4], size: usize) -> Vec<u8> {
    let mut out = vec![0; size];
    out[..4].copy_from_slice(signature);
    out[4..8].copy_from_slice(&(size as u32).to_le_bytes());
    out[8] = 2;
    out[10..16].copy_from_slice(b"DROSS ");
    out[16..24].copy_from_slice(b"HOSTTEST");
    out
}
fn fake_host() -> &'static FakeHost {
    let dsdt = include_bytes!("../tests/data/control.aml").to_vec();
    let mut facs = vec![0; 64];
    facs[..4].copy_from_slice(b"FACS");
    facs[4..8].copy_from_slice(&64u32.to_le_bytes());
    facs[12..16].copy_from_slice(&0x1234u32.to_le_bytes());
    facs[24..32].copy_from_slice(&0xabcdefu64.to_le_bytes());
    facs[32] = 1;
    facs[36..40].copy_from_slice(&0x11u32.to_le_bytes());
    let mut fadt = sdt(b"FACP", 276);
    fadt[8] = 6;
    fadt[46..48].copy_from_slice(&9u16.to_le_bytes());
    fadt[56..60].copy_from_slice(&0x400u32.to_le_bytes());
    fadt[60..64].copy_from_slice(&0x410u32.to_le_bytes());
    fadt[68..72].copy_from_slice(&0x414u32.to_le_bytes());
    fadt[80..84].copy_from_slice(&0x420u32.to_le_bytes());
    fadt[92] = 4;
    fadt[106] = 0x0d;
    fadt[64..68].copy_from_slice(&0x404u32.to_le_bytes());
    fadt[88] = 4;
    fadt[89] = 2;
    fadt[132..140].copy_from_slice(&0x5000u64.to_le_bytes());
    fadt[140..148].copy_from_slice(&0x4000u64.to_le_bytes());
    checksum(&mut fadt, 9);
    let mut xsdt = sdt(b"XSDT", 44);
    xsdt[36..44].copy_from_slice(&0x3000u64.to_le_bytes());
    checksum(&mut xsdt, 9);
    let mut rsdp = vec![0; 36];
    rsdp[..8].copy_from_slice(b"RSD PTR ");
    rsdp[15] = 2;
    rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
    rsdp[24..32].copy_from_slice(&0x2000u64.to_le_bytes());
    checksum(&mut rsdp[..20], 8);
    checksum(&mut rsdp, 32);
    let tables = vec![
        (0x1000, rsdp.into_boxed_slice()),
        (0x2000, xsdt.into_boxed_slice()),
        (0x3000, fadt.into_boxed_slice()),
        (0x4000, dsdt.into_boxed_slice()),
        (0x5000, facs.into_boxed_slice()),
    ];
    let tables = tables
        .into_iter()
        .map(|(base, bytes)| {
            (
                base,
                bytes
                    .iter()
                    .copied()
                    .map(UnsafeCell::new)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            )
        })
        .collect();
    let mut io = vec![0; 65536].into_boxed_slice();
    io[0x500] = 0xa5;
    io[0x404] = 1; // SCI_EN
    io[0x414] = 3; // distinct preserved PM1b bits
    Box::leak(Box::new(FakeHost {
        tables,
        io: spin::Mutex::new(io),
        clock: AtomicU64::new(0),
        buttons: AtomicU64::new(0),
        sci: spin::Mutex::new(None),
        writes: spin::Mutex::new(Vec::new()),
        deny_rtc_enable: core::sync::atomic::AtomicBool::new(false),
        rtc_armed_at: AtomicU64::new(0),
        rtc_fault: core::sync::atomic::AtomicBool::new(false),
        deadline: AtomicU64::new(0),
        ignore_wake_gpe: core::sync::atomic::AtomicBool::new(false),
    }))
}
unsafe impl Host for FakeHost {
    fn flush_cpu_cache(&self) {} // Fake hardware test never enters sleep.
    fn rsdp(&self) -> u64 {
        0x1000
    }
    fn map(&self, address: u64, length: usize) -> *mut c_void {
        for (base, bytes) in &self.tables {
            if address >= *base
                && address
                    .checked_add(length as u64)
                    .is_some_and(|end| end <= *base + bytes.len() as u64)
            {
                return unsafe {
                    UnsafeCell::raw_get(bytes.as_ptr().add((address - *base) as usize)).cast()
                };
            }
        }
        ptr::null_mut()
    }
    unsafe fn unmap(&self, _address: *mut c_void, _length: usize) {}
    fn log(&self, level: u32, message: &str) {
        std::eprintln!("uACPI[{level}]: {message}");
    }
    fn io_read(&self, port: u16, width: u8) -> Result<u32> {
        let io = self.io.lock();
        let at = port as usize;
        let mut out = [0; 4];
        if width as usize > 4 || at + width as usize > 65536 {
            return Err(INVALID_ARGUMENT);
        }
        out[..width as usize].copy_from_slice(&io[at..at + width as usize]);
        Ok(u32::from_le_bytes(out))
    }
    fn io_write(&self, port: u16, width: u8, value: u32) -> Result<()> {
        let at = port as usize;
        if width as usize > 4 || at + width as usize > 65536 {
            return Err(INVALID_ARGUMENT);
        }
        self.writes.lock().push((port, width, value));
        if self.ignore_wake_gpe.load(Ordering::Acquire) && port == 0x422 && value == 4 {
            return Ok(());
        }
        if self.deny_rtc_enable.load(Ordering::Acquire)
            && (port == 0x402 || port == 0x412)
            && value & 0x400 != 0
        {
            return Err(DENIED);
        }
        let mut io = self.io.lock();
        if ((at >= 0x410 && at + width as usize <= 0x412)
            || (at >= 0x420 && at + width as usize <= 0x422))
            || at >= 0x400 && at + width as usize <= 0x402
        {
            for (offset, byte) in value.to_le_bytes()[..width as usize].iter().enumerate() {
                io[at + offset] &= !*byte;
            }
        } else {
            io[at..at + width as usize].copy_from_slice(&value.to_le_bytes()[..width as usize]);
        }
        Ok(())
    }
    fn pci_read(&self, _address: PciAddress, _offset: usize, _width: u8) -> Result<u32> {
        Err(NOT_FOUND)
    }
    fn pci_write(
        &self,
        _address: PciAddress,
        _offset: usize,
        _width: u8,
        _value: u32,
    ) -> Result<()> {
        Err(NOT_FOUND)
    }
    fn ec_read(&self, _address: u8) -> Result<u8> {
        Err(UNIMPLEMENTED)
    }
    fn ec_write(&self, _address: u8, _value: u8) -> Result<()> {
        Err(UNIMPLEMENTED)
    }
    fn ec_query(&self) -> Result<Option<u8>> {
        Ok(None)
    }
    fn now_ns(&self) -> u64 {
        self.clock.fetch_add(1000, Ordering::Relaxed)
    }
    fn stall_us(&self, us: u8) {
        self.clock.fetch_add(us as u64 * 1000, Ordering::Relaxed);
    }
    fn sleep_ms(&self, ms: u64) {
        self.clock.fetch_add(ms * 1_000_000, Ordering::Relaxed);
    }
    fn relax(&self) {
        self.clock.fetch_add(1_000_000, Ordering::Relaxed);
    }
    fn thread_id(&self) -> usize {
        1
    }
    fn irq_save(&self) -> usize {
        0
    }
    fn irq_restore(&self, _state: usize) {}
    fn install_irq(
        &self,
        _irq: u32,
        handler: InterruptHandler,
        context: *mut c_void,
    ) -> Result<*mut c_void> {
        *self.sci.lock() = Some((handler, context as usize));
        Ok(1usize as *mut c_void)
    }
    unsafe fn uninstall_irq(&self, _handler: InterruptHandler, _handle: *mut c_void) -> Result<()> {
        *self.sci.lock() = None;
        Ok(())
    }
    fn wait_for_irqs(&self) -> Result<()> {
        Ok(())
    }
    fn power_button(&self) {
        self.buttons.fetch_add(1, Ordering::AcqRel);
    }
    fn cancellation_error(&self) -> Option<Status> {
        let deadline = self.deadline.load(Ordering::Acquire);
        (deadline != 0 && self.clock.load(Ordering::Acquire) >= deadline).then_some(TIMEOUT)
    }
}
#[test]
fn interpreter_loads_real_aml_and_evaluates_sleep_package() {
    let _test = crate::TEST_QUEUE_LOCK.lock();
    let host = fake_host();
    let mut runtime = Runtime::new(host, false).expect("interpreter initialization");
    runtime.load_namespace().expect("load real AML interpreter");
    assert_eq!(runtime.sleep_types(3), Ok((3, 3)));
    assert_eq!(runtime.integer(c"\\TF00"), Ok(0xa5));
    assert_eq!(runtime.sleep_types(5), Err(NOT_FOUND));
    assert_eq!(runtime.sleep_types(6), Err(INVALID_ARGUMENT));
    runtime
        .initialize_namespace()
        .expect("initialize namespace");
    assert!(runtime.namespace_initialized());
    assert_eq!(runtime.drain_work(), 0);
    runtime
        .install_power_button()
        .expect("fixed and PNP power button handlers");
    unsafe extern "C" {
        fn uacpi_execute_simple(parent: *mut c_void, path: *const c_char) -> Status;
    }
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\PRSS".as_ptr()),
            OK
        );
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        0,
        "Notify must be deferred"
    );
    runtime.drain_work();
    assert_eq!(host.buttons.load(Ordering::Acquire), 1);
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\WAKE".as_ptr()),
            OK
        );
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\BATS".as_ptr()),
            OK
        );
    }
    runtime.drain_work();
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        1,
        "wake and battery notifications are not presses"
    );
    host.io.lock()[0x401] = 1; // PM1_STS.PWRBTN_STS, while handler enabled PM1_EN.
    let (handler, context) = host.sci.lock().expect("SCI installed");
    unsafe {
        assert_eq!(handler(context as *mut c_void), 1);
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        2,
        "fixed event must be delivered too"
    );
    unsafe {
        handler(context as *mut c_void);
    }
    assert_eq!(
        host.buttons.load(Ordering::Acquire),
        2,
        "fixed status must be acknowledged"
    );
    exercise_private_preparation(&mut runtime, host);
}

struct FakeRtc {
    host: &'static FakeHost,
    regs: [u8; 128],
    selected: u8,
    writes: Vec<(u8, u8)>,
}
impl FakeRtc {
    fn new(host: &'static FakeHost) -> Self {
        let mut regs = [0; 128];
        regs[0] = 0x55;
        regs[2] = 0x59;
        regs[4] = 0x23;
        regs[1] = 0x11;
        regs[3] = 0x22;
        regs[5] = 3;
        regs[0xb] = 2;
        regs[0xd] = 0x80;
        Self {
            host,
            regs,
            selected: 0,
            writes: Vec::new(),
        }
    }
}
impl deck_power::rtc::RtcIo for FakeRtc {
    fn nmi_masked(&mut self) -> bool {
        false
    }
    fn select(&mut self, index: u8) {
        assert_eq!(index & 0x80, 0);
        self.selected = index;
    }
    fn read_data(&mut self) -> u8 {
        if self.selected == 1
            && self.regs[0xb] & 0x20 != 0
            && self.host.rtc_fault.swap(false, Ordering::AcqRel)
        {
            return 0xfe;
        }
        self.regs[self.selected as usize]
    }
    fn write_data(&mut self, value: u8) {
        assert!(matches!(self.selected, 1 | 3 | 5 | 0xb | 0xd));
        if self.selected == 0xb && value & 0x20 != 0 {
            self.host
                .rtc_armed_at
                .store(self.host.writes.lock().len() as u64, Ordering::Release);
        }
        self.writes.push((self.selected, value));
        self.regs[self.selected as usize] = value;
    }
    fn now_us(&mut self) -> u64 {
        self.host.now_ns() / 1000
    }
    fn relax(&mut self) {
        self.host.relax();
    }
}
struct FakeEnvironment {
    host: &'static FakeHost,
    rtc: deck_power::rtc::Rtc<FakeRtc>,
    alarm: Option<deck_power::rtc::ArmedAlarm>,
    paused: bool,
}
impl control::Environment for FakeEnvironment {
    fn begin(&mut self) {
        self.host
            .deadline
            .store(self.host.now_ns() + 5_000_000_000, Ordering::Release);
    }
    fn end(&mut self) {
        self.host.deadline.store(0, Ordering::Release);
    }
    fn pause_sci(&mut self) {
        self.paused = true;
    }
    fn resume_sci(&mut self) {
        self.paused = false;
    }
    fn arm_recovery(&mut self) -> Result<u64> {
        let alarm = self.rtc.arm_relative(20).map_err(|_| DENIED)?;
        let deadline = alarm.earliest_fire_us * 1000;
        self.alarm = Some(alarm);
        Ok(deadline)
    }
    fn cancel_recovery(&mut self) -> Result<()> {
        self.rtc.recover().map_err(|_| DENIED)?;
        self.alarm = None;
        Ok(())
    }
    fn now_ns(&mut self) -> u64 {
        self.host.now_ns()
    }
}
fn exercise_private_preparation(runtime: &mut Runtime, host: &'static FakeHost) {
    use control::{FirmwareBackend, Machine, Op, Request, State};
    unsafe extern "C" {
        fn uacpi_setup_gpe_for_wake(device: *mut c_void, index: u16, wake: *mut c_void) -> Status;
        fn uacpi_enable_gpe_for_wake(device: *mut c_void, index: u16) -> Status;
        fn uacpi_finalize_gpe_initialization() -> Status;
        fn uacpi_execute_simple(parent: *mut c_void, path: *const c_char) -> Status;
    }
    unsafe {
        assert_eq!(
            uacpi_setup_gpe_for_wake(ptr::null_mut(), 2, ptr::null_mut()),
            OK
        );
        assert_eq!(uacpi_enable_gpe_for_wake(ptr::null_mut(), 2), OK);
        assert_eq!(uacpi_finalize_gpe_initialization(), OK);
    }
    assert_eq!(host.io.lock()[0x422], 2, "only runtime GPE1 enabled");
    // Individual banks must be retained, never reconstructed from their OR.
    host.io.lock()[0x402] = 0x81;
    host.io.lock()[0x403] = 1;
    host.io.lock()[0x412] = 0x20;
    host.io.lock()[0x413] = 2;
    let enables = (
        host.io_read(0x402, 2).unwrap(),
        host.io_read(0x412, 2).unwrap(),
    );
    let original_facs =
        unsafe { core::slice::from_raw_parts(host.map(0x5000, 64).cast::<u8>(), 64) }.to_vec();
    let mut env = FakeEnvironment {
        host,
        rtc: deck_power::rtc::Rtc::new(FakeRtc::new(host), 50_000, 0xd, 0),
        alarm: None,
        paused: false,
    };
    let mut machine = Machine::new();
    let mut seq = 0;
    let mut request =
        |op, machine: &mut Machine, runtime: &mut Runtime, env: &mut FakeEnvironment| {
            seq += 1;
            machine.request(
                Request { op, seq },
                &mut FirmwareBackend {
                    runtime,
                    environment: env,
                    wake_vector: 0x90000,
                },
            )
        };
    let prep = request(Op::PrepareS3, &mut machine, runtime, &mut env);
    assert_eq!(prep.status, OK);
    assert_eq!(prep.state, State::Prepared);
    assert!(env.paused);
    assert_eq!(runtime.integer(c"\\PCNT"), Ok(1));
    assert_eq!(runtime.integer(c"\\PVAL"), Ok(3));
    assert_eq!(runtime.integer(c"\\SVAL"), Ok(3));
    let facs = host.map(0x5000, 64).cast::<u8>();
    unsafe {
        assert_eq!(facs.add(12).cast::<u32>().read_unaligned(), 0x90000);
        assert_eq!(facs.add(24).cast::<u64>().read_unaligned(), 0);
        assert_eq!(facs.add(36).cast::<u32>().read_unaligned(), 0x10);
    }
    let writes_before = host.writes.lock().len();
    assert_eq!(
        machine.request(
            prep.request,
            &mut FirmwareBackend {
                runtime,
                environment: &mut env,
                wake_vector: 0x90000
            }
        ),
        prep
    );
    assert_eq!(host.writes.lock().len(), writes_before);
    assert_eq!(runtime.integer(c"\\PCNT"), Ok(1));
    let arm = request(Op::ArmRecovery, &mut machine, runtime, &mut env);
    assert_eq!(arm.status, OK);
    assert_eq!(arm.state, State::Armed);
    assert_eq!(arm.values.pm1a, 0x2c01);
    assert_eq!(arm.values.pm1b, 0x2c03);
    assert!(arm.values.earliest_fire_ns > host.now_ns() + 18_000_000_000);
    assert_eq!(host.io.lock()[0x422], 4, "only wake GPE2 enabled");
    assert_eq!(host.io_read(0x402, 2), Ok(enables.0 | 0x400));
    assert_eq!(host.io_read(0x412, 2), Ok(enables.1 | 0x400));
    // After arming the RTC, the shim may only enable/read the fixed RTC masks.
    // No GPE clearing, SLP_TYP writing or AML remains after that boundary.
    assert!(
        host.writes.lock()[writes_before..]
            .iter()
            .all(|&(p, _, v)| p != 0x404 && p != 0x414 || v & 0x2000 == 0)
    );
    let rtc_boundary = host.rtc_armed_at.load(Ordering::Acquire) as usize;
    assert!(
        host.writes.lock()[rtc_boundary..]
            .iter()
            .all(|&(p, _, _)| p == 0x402 || p == 0x412)
    );
    let wake = request(Op::WakeComplete, &mut machine, runtime, &mut env);
    assert_eq!(wake.status, OK);
    assert_eq!(wake.state, State::Running);
    assert!(!env.paused);
    assert_eq!(runtime.integer(c"\\WCNT"), Ok(1));
    assert_eq!(runtime.integer(c"\\WVAL"), Ok(3));
    assert_eq!(runtime.integer(c"\\SVAL"), Ok(1));
    assert_eq!(host.io.lock()[0x422], 2);
    assert_eq!(host.io_read(0x402, 2), Ok(enables.0));
    assert_eq!(host.io_read(0x412, 2), Ok(enables.1));
    assert_eq!(
        unsafe { core::slice::from_raw_parts(facs, 64) },
        &original_facs
    );
    assert_eq!(host.io_read(0x404, 2), Ok(1));
    assert_eq!(host.io_read(0x414, 2), Ok(3));
    assert_eq!(
        request(Op::PrepareS3, &mut machine, runtime, &mut env).status,
        OK
    );
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).status,
        OK
    );
    assert_eq!(runtime.integer(c"\\WCNT"), Ok(2));

    // Real AML _WAK failure is propagated; repeated Abort reuses the snapshot
    // and does not advertise Running until the method and hardware verify.
    assert_eq!(
        request(Op::PrepareS3, &mut machine, runtime, &mut env).status,
        OK
    );
    assert_eq!(
        request(Op::ArmRecovery, &mut machine, runtime, &mut env).status,
        OK
    );
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\FAI2".as_ptr()),
            OK
        );
    }
    let failed = request(Op::WakeComplete, &mut machine, runtime, &mut env);
    assert_ne!(failed.status, OK);
    assert_eq!(failed.state, State::Failed);
    assert!(env.paused);
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\CLRF".as_ptr()),
            OK
        );
    }
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).state,
        State::Running
    );
    assert_eq!(host.io_read(0x402, 2), Ok(enables.0));

    // Fail the only fixed-register writes allowed after successful RTC arm.
    assert_eq!(
        request(Op::PrepareS3, &mut machine, runtime, &mut env).status,
        OK
    );
    host.deny_rtc_enable.store(true, Ordering::Release);
    let failed = request(Op::ArmRecovery, &mut machine, runtime, &mut env);
    assert_eq!(failed.status, DENIED);
    assert_eq!(failed.state, State::Failed);
    assert!(env.alarm.is_none());
    host.deny_rtc_enable.store(false, Ordering::Release);
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).state,
        State::Running
    );
    // A controller may ignore a successful write. Readback of GPE wake masks
    // must reject that before the RTC is armed, then Abort restores runtime.
    assert_eq!(
        request(Op::PrepareS3, &mut machine, runtime, &mut env).status,
        OK
    );
    host.ignore_wake_gpe.store(true, Ordering::Release);
    let failed = request(Op::ArmRecovery, &mut machine, runtime, &mut env);
    assert_eq!(failed.status, DENIED);
    assert_eq!(failed.state, State::Failed);
    assert!(env.alarm.is_none());
    host.ignore_wake_gpe.store(false, Ordering::Release);
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).state,
        State::Running
    );
    // A failed RTC program rolls the original alarm back and never reaches
    // PM1 RTC enable. Its missing token is still handled by the environment.
    assert_eq!(
        request(Op::PrepareS3, &mut machine, runtime, &mut env).status,
        OK
    );
    host.rtc_fault.store(true, Ordering::Release);
    let failed = request(Op::ArmRecovery, &mut machine, runtime, &mut env);
    assert_eq!(failed.status, DENIED);
    assert_eq!(failed.state, State::Failed);
    assert_eq!(host.io_read(0x402, 2), Ok(enables.0));
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).state,
        State::Running
    );
    // Strict _PTS and _SST errors both retain FACS/PM1 snapshots for Abort.
    for method in [c"\\FAI1", c"\\FAI3"] {
        unsafe {
            assert_eq!(uacpi_execute_simple(ptr::null_mut(), method.as_ptr()), OK);
        }
        let failed = request(Op::PrepareS3, &mut machine, runtime, &mut env);
        assert_ne!(failed.status, OK);
        assert_eq!(failed.state, State::Failed);
        assert!(env.paused);
        unsafe {
            assert_eq!(
                uacpi_execute_simple(ptr::null_mut(), c"\\CLRF".as_ptr()),
                OK
            );
        }
        assert_eq!(
            request(Op::Abort, &mut machine, runtime, &mut env).state,
            State::Running
        );
        assert_eq!(
            unsafe { core::slice::from_raw_parts(facs, 64) },
            &original_facs
        );
    }
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\FAI4".as_ptr()),
            OK
        );
    }
    let failed = request(Op::PrepareS3, &mut machine, runtime, &mut env);
    assert_eq!(failed.status, TIMEOUT);
    assert_eq!(failed.state, State::Failed);
    assert!(env.paused);
    unsafe {
        assert_eq!(
            uacpi_execute_simple(ptr::null_mut(), c"\\CLRF".as_ptr()),
            OK
        );
    }
    assert_eq!(
        request(Op::Abort, &mut machine, runtime, &mut env).state,
        State::Running
    );
    let rtc = env.rtc.into_inner();
    assert_eq!(
        (
            rtc.regs[1],
            rtc.regs[3],
            rtc.regs[5],
            rtc.regs[0xb],
            rtc.regs[0xd]
        ),
        (0x11, 0x22, 3, 2, 0x80)
    );
    assert!(
        rtc.writes
            .iter()
            .all(|&(p, _)| matches!(p, 1 | 3 | 5 | 0xb | 0xd))
    );
    assert!(
        host.writes
            .lock()
            .iter()
            .all(|&(p, _, v)| p != 0x404 && p != 0x414 || v & 0x2000 == 0),
        "SLP_EN must never be written"
    );
}
