#!/usr/bin/env python3
"""Compile the real qcom_watchdog/qcom_watchdog_runtime and run its unit tests on the host.

Only qcom_recovery, crate::mem/time/println are stubbed; no device access.
"""
import json, subprocess, sys
from pathlib import Path
# Usage: check-wlfw-window.py REPO OUT_DIR (OUT_DIR under target/).
repo, out = Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve()
board = repo / 'dross/kernel/src/platform/aarch64'
out.mkdir(parents=True, exist_ok=True)
(out / 'Cargo.toml').write_text(
    '[package]\nname="wdt-model"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[lib]\npath="lib.rs"\n'
    '[dependencies]\nspin="0.10"\nfdt="0.1.5"\ndross-abi={path=%s}\n' % json.dumps(str(repo / 'dross/abi')))
(out / 'lib.rs').write_text('''#![allow(dead_code, unused_imports)]
extern crate alloc;
pub mod time { pub fn now_ns() -> u64 { 0 } }
pub mod mem { pub fn map_mmio(_: u64, _: u64) -> u64 { 0 } }
#[macro_export] macro_rules! println { ($($t:tt)*) => {{ let _ = format_args!($($t)*); }} }
pub mod platform {
    pub mod qcom_recovery {
        pub(crate) struct ResetPlatform(());
        impl ResetPlatform { pub(crate) fn admit(_: &fdt::Fdt<'_>) -> Option<Self> { None } }
        pub(crate) struct ResetPrepared(());
        pub(crate) fn prepare_reset_admitted(_: &ResetPlatform) -> Result<ResetPrepared, &'static str> { Err("stub") }
    }
    pub mod qcom_power {
        use dross_abi::Error;
        // The kernel's profile numbers, as qcom_power.rs defines them.
        pub(crate) const UFS: u64 = 1; pub(crate) const GPU: u64 = 2; pub(crate) const MSS: u64 = 3;
        pub(crate) const TOUCH: u64 = 4; pub(crate) const TOUCH_COLD: u64 = 5; pub(crate) const ADSP: u64 = 6;
        pub(crate) const USB: u64 = 7; pub(crate) const BT: u64 = 8;
        pub(crate) unsafe trait OperationGuard { fn deadline(&self) -> u64; fn verify_deadline(&self, n: u64, d: u64) -> Result<(), Error>; fn complete_after_healthy_publication(&mut self) -> Result<(), Error>; }
        pub(crate) unsafe fn install_operation_guard_provider(_: fn(u64) -> Result<alloc::boxed::Box<dyn OperationGuard>, Error>) -> Result<(), Error> { Ok(()) }
    }
    pub mod qcom_gpu_power { pub(crate) struct Proof; pub(crate) fn pas_power_proof() -> Result<Proof, dross_abi::Error> { Err(dross_abi::Error::NotSupported) } }
    pub mod qcom_pas {
        use dross_abi::Error;
        pub(crate) unsafe trait QualifiedWatchdogRecovery { fn verify_deadline(&self, n: u64, d: u64) -> Result<(), Error>; fn complete_after_definitive_auth(&mut self) -> Result<(), Error>; }
        pub(crate) struct Qualification;
        impl Qualification { pub(crate) fn from_owners(_: super::qcom_gpu_power::Proof, _: alloc::boxed::Box<dyn QualifiedWatchdogRecovery>) -> Self { Self } }
        pub(crate) unsafe fn install_qualified_provider(_: fn() -> Result<Qualification, Error>) -> Result<(), Error> { Ok(()) }
    }
    #[path = %s] pub mod qcom_watchdog;
    #[path = %s] pub mod qcom_watchdog_runtime;
}
''' % (json.dumps(str(board / 'qcom_watchdog.rs')), json.dumps(str(board / 'qcom_watchdog_runtime.rs'))))
r = subprocess.run(['cargo', 'test', '--offline', '--manifest-path', str(out / 'Cargo.toml'),
                    '--target-dir', str(out / 'target')], text=True, capture_output=True)
print(r.stdout[-4000:], r.stderr[-6000:])
# The kernel's other phone host check: every syscall that hands out a handle has its output slot.
slots = subprocess.run([sys.executable, str(repo / 'dross/kernel/tools/check-handle-outputs.py'), '--self-test',
                        str(repo / 'dross/kernel/src')], text=True, capture_output=True)
print(slots.stdout, slots.stderr)
sys.exit(r.returncode or slots.returncode)
