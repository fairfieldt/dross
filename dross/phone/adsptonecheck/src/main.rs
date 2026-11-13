//! UFS power and its Apps SMMU domain (the ADSP's SMMU bank sits beside it),
//! then ADSP power, PAS1 init, load, auth, ready and APR GET_STATE, then one
//! 5 s, -12 dBFS speaker diagnostic tone (pads and amplifier status read
//! before, during and after; one audio-verdict line) with the amplifier off
//! afterwards.
#![no_std]
#![no_main]
use dross_rt::{Error, Handle, bootstrap::Bootstrap, sys};
dross_rt::main!(run);
fn log(args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;
    struct Text {
        bytes: [u8; 768],
        len: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let n = s.floor_char_boundary(self.bytes.len() - self.len);
            self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }
    let mut text = Text { bytes: [0; 768], len: 0 };
    let _ = text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("ADSP tone diagnostic"));
}
/// Before the ADSP runs nothing is mid-operation, but the armed watchdog is
/// still the one recovery: wait for it rather than exit with owners held.
fn park(stage: &str, error: Error) -> ! {
    log(format_args!("phone-adsp-tonecheck: FAIL at {stage}: {error:?}; waiting for the watchdog reset"));
    sys::log_written();
    loop {
        sys::yield_now();
    }
}
fn required(boot: &Bootstrap, name: &str) -> Handle {
    boot.handle(name).unwrap_or_else(|| park(name, Error::BadHandle))
}
fn run(handle: Handle) -> i32 {
    let boot = Bootstrap::read(handle).unwrap_or_else(|e| park("bootstrap", e));
    // Every input before the first hardware call.
    let ufs_power = required(&boot, "resource/qcom-ufs-power");
    let ufs_dma = required(&boot, "resource/qcom-ufs-dma");
    let group = boot.value_u64("qcom-ufs-dma-group").unwrap_or_else(|| park("qcom-ufs-dma-group", Error::InvalidArgs));
    let power = required(&boot, "resource/qcom-adsp-power");
    let authority = required(&boot, "resource/qcom-adsp-prepare");
    let start = required(&boot, "resource/qcom-adsp-start");
    let metadata = required(&boot, "mdt");
    let loads = required(&boot, "loads");
    // The Apps/UFS domain proves the Apps SMMU aperture and power for the
    // private ADSP bank; UFS itself is stopped and never used.
    let _ufs = sys::platform_power_acquire(ufs_power).unwrap_or_else(|e| park("UFS power", e));
    let _domain = sys::raw(dross_rt::abi::sys::DMA_DOMAIN_CREATE, [ufs_dma.0 as u64, group, 0, 0, 0, 0])
        .unwrap_or_else(|e| park("Apps SMMU UFS domain", e));
    let lease = sys::platform_power_acquire(power).unwrap_or_else(|e| park("power", e));
    let initialized = sys::adsp_prepare(authority, lease, metadata).unwrap_or_else(|e| park("init image", e));
    let running = sys::adsp_start(start, initialized, loads).unwrap_or_else(|e| park("load/auth/ready", e));
    let state = sys::adsp_core_state(running).unwrap_or_else(|e| park("APR core state", e));
    log(format_args!("phone-adsp-tonecheck: ADSP ready, APR GET_STATE state={state:#x}; tone next"));
    // The kernel turns the amplifier off on every path before returning, so a
    // failed tone ends with a normal reboot, not the watchdog.
    match sys::adsp_speaker_tone(running) {
        Ok(_) => {
            log(format_args!("phone-adsp-tonecheck: PASS tone played; amplifier off; ADSP left running for the reboot"));
            0
        }
        Err(e) => {
            log(format_args!("phone-adsp-tonecheck: FAIL tone: {e:?}; see the qcom-tone lines; rebooting"));
            1
        }
    }
}
