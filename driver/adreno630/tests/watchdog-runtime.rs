//! Actual runtime admission/provider flow on synthetic MMIO and reset ACKs.
//! No SMC or physical watchdog is executed; hardware qualification is external.
extern crate alloc;
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_watchdog.rs"]
mod qcom_watchdog;
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_watchdog_runtime.rs"]
mod runtime;
use runtime as qcom_watchdog_runtime;
#[path = "../../../dross/kernel/src/platform/aarch64/qcom_ufs_guard.rs"]
mod qcom_ufs_guard;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[repr(align(4096))]
struct Words(UnsafeCell<[u32; 6]>);
unsafe impl Sync for Words {}
static WORDS: Words = Words(UnsafeCell::new([0; 6]));
static CLOCK: AtomicU64 = AtomicU64::new(0);
static START: AtomicU64 = AtomicU64::new(0);
static MAPS: AtomicUsize = AtomicUsize::new(0);
static RESETS: AtomicUsize = AtomicUsize::new(0);
static PREPARED: AtomicUsize = AtomicUsize::new(0);
static INSTALLS: AtomicUsize = AtomicUsize::new(0);
#[macro_export]
macro_rules! println{($($t:tt)*)=>{std::println!($($t)*)};}
mod time {
    pub fn now_ns() -> u64 {
        if std::env::var("DROSS_WDT_MODEL_CASE").as_deref() == Ok("stopped-time") {
            return 0;
        }
        let now = super::CLOCK.fetch_add(1_000_000, super::Ordering::SeqCst) + 1_000_000;
        unsafe {
            let w = &mut *super::WORDS.0.get();
            if w[1] != 0 {
                w[1] = 0;
                super::START.store(now, super::Ordering::SeqCst);
                super::RESETS.fetch_add(1, super::Ordering::SeqCst);
            }
            if w[2] == 1 {
                if std::env::var("DROSS_WDT_MODEL_CASE").as_deref() == Ok("bad-arm-readback") {
                    w[4] = 0;
                }
                w[3] = if std::env::var("DROSS_WDT_MODEL_CASE").as_deref() == Ok("stopped-counter") {
                    0
                } else {
                    (((now - super::START.load(super::Ordering::SeqCst)) * 32765 / 1_000_000_000) as u32) << 1
                };
            }
        }
        now
    }
}
mod mem {
    pub fn map_mmio(base: u64, bytes: u64) -> u64 {
        assert_eq!((base, bytes), (0x17980000, 4096));
        super::MAPS.fetch_add(1, super::Ordering::SeqCst);
        super::WORDS.0.get() as u64
    }
}
mod qcom_recovery {
    pub struct ResetPlatform(());
    pub struct ResetPrepared(());
    impl ResetPlatform {
        pub fn admit(f: &fdt::Fdt<'_>) -> Option<Self> {
            f.find_node("/reset").map(|_| Self(()))
        }
    }
    pub fn prepare_reset_admitted(_: &ResetPlatform) -> Result<ResetPrepared, &'static str> {
        super::PREPARED.fetch_add(1, super::Ordering::SeqCst);
        if std::env::var("DROSS_WDT_MODEL_CASE").as_deref() == Ok("reset-rejected") {
            return Err("model reset preparation rejected");
        }
        Ok(ResetPrepared(()))
    }
}
mod qcom_power {
    pub const UFS: u64 = 1;
    pub const GPU: u64 = 2;
    pub const MSS: u64 = 3;
    pub const TOUCH: u64 = 4;
    pub const TOUCH_COLD: u64 = 5;
    pub const ADSP: u64 = 6;
    pub const USB: u64 = 7;
    pub const BT: u64 = 8;
    pub unsafe trait OperationGuard: Send {
        fn deadline(&self) -> u64;
        fn verify_deadline(&self, now: u64, deadline: u64) -> Result<(), dross_abi::Error>;
        fn complete_after_healthy_publication(&mut self) -> Result<(), dross_abi::Error>;
    }
    pub static PROVIDER: std::sync::Mutex<Option<fn(u64) -> Result<Box<dyn OperationGuard>, dross_abi::Error>>> =
        std::sync::Mutex::new(None);
    pub unsafe fn install_operation_guard_provider(
        p: fn(u64) -> Result<Box<dyn OperationGuard>, dross_abi::Error>,
    ) -> Result<(), dross_abi::Error> {
        *PROVIDER.lock().unwrap() = Some(p);
        super::INSTALLS.fetch_add(1, super::Ordering::SeqCst);
        Ok(())
    }
}
mod qcom_pas {
    pub unsafe trait QualifiedWatchdogRecovery: Send {
        fn verify_deadline(&self, n: u64, d: u64) -> Result<(), dross_abi::Error>;
        fn complete_after_definitive_auth(&mut self) -> Result<(), dross_abi::Error>;
    }
    pub struct Qualification;
    impl Qualification {
        pub fn from_owners(_: Box<dyn core::any::Any + Send>, _: Box<dyn QualifiedWatchdogRecovery>) -> Self {
            Self
        }
    }
    pub unsafe fn install_qualified_provider(
        _: fn() -> Result<Qualification, dross_abi::Error>,
    ) -> Result<(), dross_abi::Error> {
        super::INSTALLS.fetch_add(1, super::Ordering::SeqCst);
        if std::env::var("DROSS_WDT_MODEL_CASE").as_deref() == Ok("registration-rejected") {
            return Err(dross_abi::Error::Busy);
        }
        Ok(())
    }
}
mod qcom_gpu_power {
    pub fn pas_power_proof() -> Result<Box<dyn core::any::Any + Send>, dross_abi::Error> {
        Err(dross_abi::Error::NotSupported)
    }
}
fn tree(flag: Option<&[u8]>, gpu: bool, wdt: bool, reset: bool) -> Vec<u8> {
    fn word(b: &mut Vec<u8>, n: u32) {
        b.extend_from_slice(&n.to_be_bytes());
    }
    fn align(b: &mut Vec<u8>) {
        while b.len() % 4 != 0 {
            b.push(0);
        }
    }
    fn node(b: &mut Vec<u8>, name: &str) {
        word(b, 1);
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        align(b);
    }
    let mut names = Vec::new();
    let mut b = Vec::new();
    let mut prop = |b: &mut Vec<u8>, name: &str, value: &[u8]| {
        let at = names.len();
        names.extend_from_slice(name.as_bytes());
        names.push(0);
        word(b, 3);
        word(b, value.len() as u32);
        word(b, at as u32);
        b.extend_from_slice(value);
        align(b);
    };
    node(&mut b, "");
    prop(&mut b, "compatible", b"qcom,sdm845\0");
    prop(&mut b, "#address-cells", &2u32.to_be_bytes());
    prop(&mut b, "#size-cells", &2u32.to_be_bytes());
    node(&mut b, "chosen");
    if let Some(v) = flag {
        // An image for normal use asks for the guard without the hardware, and not for a probe.
        let case = std::env::var("DROSS_WDT_MODEL_CASE");
        if case.as_deref() != Ok("deadline-guard") {
            prop(&mut b, "dross,native-probe-watchdog", v);
        }
        if matches!(case.as_deref(), Ok("deadline-guard" | "both-modes")) {
            prop(&mut b, "dross,deadline-guard", v);
        }
    }
    word(&mut b, 2);
    if gpu {
        node(&mut b, "gpu");
        prop(&mut b, "compatible", b"qcom,kgsl-3d0\0");
        prop(&mut b, "qcom,chipid", &0x06030001u32.to_be_bytes());
        word(&mut b, 2);
    }
    if wdt {
        node(&mut b, "watchdog");
        prop(&mut b, "compatible", b"qcom,msm-watchdog\0");
        let reg = [0u32, 0x17980000, 0, 4096].map(u32::to_be_bytes).concat();
        prop(&mut b, "reg", &reg);
        prop(
            &mut b,
            "interrupts",
            &[0u8; 24].iter().copied().enumerate().map(|(i, v)| if i == 19 { 1 } else { v }).collect::<Vec<_>>(),
        );
        word(&mut b, 2);
    }
    if reset {
        node(&mut b, "reset");
        word(&mut b, 2);
    }
    word(&mut b, 2);
    word(&mut b, 9);
    let mut out = Vec::new();
    for value in [
        0xd00dfeed,
        56 + (b.len() + names.len()) as u32,
        56,
        56 + b.len() as u32,
        40,
        17,
        16,
        0,
        names.len() as u32,
        b.len() as u32,
    ] {
        word(&mut out, value);
    }
    out.extend_from_slice(&[0; 16]);
    out.extend(b);
    out.extend(names);
    out
}
#[test]
fn actual_registration_is_absent_without_full_admission_and_healthy_completion_keeps_wdt_armed() {
    if std::env::var_os("DROSS_WDT_MODEL_CASE").is_none() {
        let binary = std::env::current_exe().unwrap();
        for case in [
            "healthy",
            "reset-rejected",
            "inherited-active",
            "double-programmer",
            "registration-rejected",
            "bad-arm-readback",
            "stopped-counter",
            "stopped-time",
            "deadline-guard",
            "both-modes",
        ] {
            let result = std::process::Command::new(&binary)
                .args([
                    "--exact",
                    "actual_registration_is_absent_without_full_admission_and_healthy_completion_keeps_wdt_armed",
                ])
                .env("DROSS_WDT_MODEL_CASE", case)
                .output()
                .unwrap();
            assert!(result.status.success(), "{case}: {}", String::from_utf8_lossy(&result.stdout));
        }
        return;
    }
    for (flag, g, w, r, ok) in [
        (None, true, true, true, true),
        (Some(&b"x"[..]), true, true, true, false),
        (Some(&b""[..]), false, true, true, false),
        (Some(&b""[..]), true, false, true, false),
        (Some(&b""[..]), true, true, false, false),
    ] {
        let b = tree(flag, g, w, r);
        let f = fdt::Fdt::new(&b).unwrap();
        let result = runtime::arm_if_requested(&f);
        if ok {
            assert_eq!(result, Ok(false));
        } else {
            assert!(result.is_err());
        }
    }
    assert_eq!(MAPS.load(Ordering::SeqCst), 0);
    assert_eq!(INSTALLS.load(Ordering::SeqCst), 0);
    assert!(runtime::borrow_mss().is_err());
    assert!(runtime::borrow_adsp_lifecycle().is_err());
    assert!(runtime::borrow_ufs_handoff().is_err());
    assert!(runtime::borrow_wlfw_discovery().is_err());
    let b = tree(Some(b""), true, true, true);
    let f = fdt::Fdt::new(&b).unwrap();
    let case = std::env::var("DROSS_WDT_MODEL_CASE").unwrap();
    let _claim =
        if case == "double-programmer" { Some(qcom_watchdog::ProgrammingClaim::acquire().unwrap()) } else { None };
    if case == "inherited-active" {
        unsafe {
            (*WORDS.0.get())[2] = 1;
        }
    }
    let armed = runtime::arm_if_requested(&f);
    if case == "deadline-guard" {
        // Normal use: the same admission, reset preparation and providers, and a guard that works, with the
        // hardware watchdog read once and never written.
        assert_eq!(armed, Ok(true));
        assert_eq!(PREPARED.load(Ordering::SeqCst), 1);
        assert_eq!(INSTALLS.load(Ordering::SeqCst), 2);
        assert_eq!(RESETS.load(Ordering::SeqCst), 0);
        unsafe {
            assert_eq!(*WORDS.0.get(), [0; 6]);
        }
        assert!(runtime::kernel_mmio_owned(0x17980004, 4));
        let provider = qcom_power::PROVIDER.lock().unwrap().unwrap();
        // Touch, then minutes of polls with no cable and no session: each has its one-second deadline, and the
        // timer interrupt's renewal is all that stands behind them.
        let mut cold_power = provider(qcom_power::TOUCH_COLD).unwrap();
        let now = time::now_ns();
        assert!(cold_power.deadline() > now && cold_power.deadline() <= now + 5_000_000_000);
        cold_power.complete_after_healthy_publication().unwrap();
        drop(cold_power);
        for operation in [dross_abi::touch::DISCOVER, dross_abi::touch::CONFIGURE] {
            runtime::borrow_touch_session(operation).unwrap().complete_after_healthy_operation().unwrap();
        }
        for step in 0..300_000u32 {
            // The model's clock moves 1 ms a reading: five minutes.
            runtime::kernel_feed(time::now_ns());
            if step % 12 == 0 {
                let mut poll = runtime::borrow_touch_session(dross_abi::touch::POLL).unwrap();
                let now = time::now_ns();
                assert!(poll.deadline() > now && poll.deadline() <= now + 1_000_000_000);
                poll.complete_after_healthy_operation().unwrap();
            }
            if step % 100 == 50 {
                // The key worker's step, the modem's and USB's: admitted with no session asked for.
                runtime::borrow_key_wait().unwrap().complete_after_healthy_operation().unwrap();
                runtime::borrow_modem_service().unwrap().complete_after_healthy_operation().unwrap();
                runtime::borrow_usb_session().unwrap().complete_after_healthy_operation().unwrap();
            }
        }
        assert!(time::now_ns() > 300_000_000_000);
        // No once-per-boot rule of the guard's own: the storage snapshot, the modem start, the ADSP start and
        // firmware discovery, long after boot and with no session in the image, each admitted again (their owners
        // refuse a second start of the hardware itself). Discovery keeps its 6 to 10 s window.
        for _ in 0..2 {
            runtime::borrow_rmtfs_snapshot().unwrap().complete_after_healthy_operation().unwrap();
            runtime::kernel_feed(time::now_ns());
            runtime::borrow_mss().unwrap().complete_after_healthy_operation().unwrap();
            runtime::kernel_feed(time::now_ns());
            runtime::borrow_adsp_lifecycle().unwrap().complete_after_healthy_operation().unwrap();
            runtime::kernel_feed(time::now_ns());
        }
        // The WLAN start window needs a discovery first.
        assert!(runtime::borrow_wlan_start().is_err());
        let mut discovery = runtime::borrow_wlfw_discovery().unwrap();
        let now = time::now_ns();
        assert!(discovery.deadline() >= now + 5_900_000_000 && discovery.deadline() <= now + 10_000_000_000);
        // The renewal goes on under an operation in flight, and serve steps follow it without end.
        for _ in 0..3_000 {
            runtime::kernel_feed(time::now_ns());
        }
        discovery.complete_after_healthy_operation().unwrap();
        runtime::kernel_feed(time::now_ns());
        runtime::borrow_wlfw_discovery().unwrap().complete_after_healthy_operation().unwrap();
        runtime::kernel_feed(time::now_ns());
        // The WLAN start keeps its rule: once, before it touches anything.
        runtime::borrow_wlan_start().unwrap().complete_after_healthy_operation().unwrap();
        runtime::kernel_feed(time::now_ns());
        assert!(runtime::borrow_wlan_start().is_err());
        for _ in 0..2_000 {
            runtime::kernel_feed(time::now_ns());
            runtime::borrow_modem_service().unwrap().complete_after_healthy_operation().unwrap();
        }
        unsafe {
            assert_eq!(*WORDS.0.get(), [0; 6]);
        }
        assert_eq!(RESETS.load(Ordering::SeqCst), 0);
        return;
    }
    if case != "healthy" {
        assert!(armed.is_err(), "{case}: {armed:?}");
        assert!(runtime::borrow_mss().is_err());
        assert!(runtime::borrow_adsp_lifecycle().is_err());
        assert!(runtime::borrow_ufs_handoff().is_err());
        assert!(runtime::borrow_wlfw_discovery().is_err());
        if ["registration-rejected", "bad-arm-readback", "stopped-counter", "stopped-time"].contains(&case.as_str()) {
            unsafe {
                assert_eq!((*WORDS.0.get())[2], 1);
            }
            assert!(runtime::kernel_mmio_owned(0x17980004, 4));
        }
        if case == "double-programmer" {
            assert_eq!(MAPS.load(Ordering::SeqCst), 0);
        }
        if case == "reset-rejected" {
            assert_eq!(RESETS.load(Ordering::SeqCst), 0);
            assert_eq!(INSTALLS.load(Ordering::SeqCst), 0);
        }
        return;
    }
    assert_eq!(armed, Ok(true));
    assert_eq!(PREPARED.load(Ordering::SeqCst), 1);
    assert_eq!(INSTALLS.load(Ordering::SeqCst), 2);
    assert_eq!(RESETS.load(Ordering::SeqCst), 1);
    assert!(runtime::arm_if_requested(&f).is_err());
    assert_eq!(PREPARED.load(Ordering::SeqCst), 1);
    assert!(qcom_watchdog::ProgrammingClaim::acquire().is_err());
    let provider = qcom_power::PROVIDER.lock().unwrap().unwrap();
    let mut guard = provider(1).unwrap();
    assert!(runtime::borrow_mss().is_err());
    guard.complete_after_healthy_publication().unwrap();
    drop(guard);
    let mut ufs = qcom_ufs_guard::borrow_ufs_handoff().unwrap();
    let now = time::now_ns();
    assert!(ufs.deadline() > now && ufs.deadline() <= now + 2_000_000_000);
    ufs.verify_deadline(now, ufs.deadline()).unwrap();
    assert!(runtime::borrow_wlfw_discovery().is_err());
    ufs.complete_after_healthy_operation().unwrap();
    drop(ufs);
    assert!(provider(9).is_err(), "no profile 9");
    let mut bt_power = provider(qcom_power::BT).unwrap();
    bt_power.complete_after_healthy_publication().unwrap();
    drop(bt_power);
    let mut touch_power = provider(qcom_power::TOUCH).unwrap();
    assert!(provider(qcom_power::GPU).is_err());
    assert!(runtime::borrow_wlfw_discovery().is_err());
    touch_power.complete_after_healthy_publication().unwrap();
    drop(touch_power);
    let mut cold_power = provider(qcom_power::TOUCH_COLD).unwrap();
    let now = time::now_ns();
    let deadline = cold_power.deadline();
    assert!(deadline > now && deadline <= now + 5_000_000_000);
    cold_power.verify_deadline(now, deadline).unwrap();
    assert!(provider(qcom_power::TOUCH).is_err());
    cold_power.complete_after_healthy_publication().unwrap();
    drop(cold_power);
    let mut adsp_power=provider(qcom_power::ADSP).unwrap();
    let now=time::now_ns();let deadline=adsp_power.deadline();
    assert!(deadline>now&&deadline<=now+5_000_000_000);
    adsp_power.verify_deadline(now,deadline).unwrap();
    assert!(provider(qcom_power::MSS).is_err());
    adsp_power.complete_after_healthy_publication().unwrap();drop(adsp_power);
    let mut mss_power = provider(qcom_power::MSS).unwrap();
    assert!(runtime::borrow_mss().is_err());
    mss_power.complete_after_healthy_publication().unwrap();
    drop(mss_power);
    assert_eq!(RESETS.load(Ordering::SeqCst), 1);
    let mut mss = runtime::borrow_mss().unwrap();
    let n = time::now_ns();
    mss.verify_deadline(n, n + 1_000_000_000).unwrap();
    mss.complete_after_healthy_operation().unwrap();
    drop(mss);
    let mut link = runtime::borrow_wlfw_discovery().unwrap();
    let now = time::now_ns();
    // The window takes what the watchdog has left, at least 6 s and at most 10 s.
    assert!(link.deadline() >= now + 6_000_000_000 - 100_000_000 && link.deadline() <= now + 10_000_000_000);
    link.verify_deadline(now, link.deadline()).unwrap();
    link.complete_after_healthy_operation().unwrap();
    drop(link);
    assert!(runtime::borrow_wlfw_discovery().is_err());
    // A healthy WLFW completion is the one pet, for the one WLAN start window.
    assert_eq!(RESETS.load(Ordering::SeqCst), 2);
    let mut wlan = runtime::borrow_wlan_start().unwrap();
    let now = time::now_ns();
    assert!(wlan.deadline() > now + 3_000_000_000 && wlan.deadline() <= now + 10_000_000_000);
    wlan.verify_deadline(now, wlan.deadline()).unwrap();
    wlan.complete_after_healthy_operation().unwrap();
    drop(wlan);
    assert!(runtime::borrow_wlan_start().is_err());
    assert_eq!(RESETS.load(Ordering::SeqCst), 2);
    unsafe {
        assert_eq!((*WORDS.0.get())[2], 1);
        (*WORDS.0.get())[4] = 0;
    }
    assert!(provider(2).is_err());
    assert!(runtime::borrow_mss().is_err());
    unsafe {
        assert_eq!((*WORDS.0.get())[2], 1);
    }
}
