// SPDX-License-Identifier: GPL-2.0-only
//! Vibration motor check (plan buttons-vibration-led.md stage 6). Mode `vibra`: three short pulses (50 ms, 100 ms,
//! 100 ms), each started, timed and stopped here with `qcom_spmi::controls::vibra_pulse` over the vibration grant
//! (the kernel checks every register against the grant's profile), with the busy bit, module enable and play bit read
//! afterwards. The whole run is a few seconds, well inside the 15 s boot watchdog. Exits 0.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Error, Handle, abi::pmic, bootstrap::Bootstrap, sys};
use qcom_spmi::controls;
dross_rt::main!(run);

fn line(args: core::fmt::Arguments<'_>) {
    struct Text {
        bytes: [u8; 160],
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
    let mut text = Text { bytes: [0; 160], len: 0 };
    let _ = text.write_fmt(args);
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("indicator: text"));
}
macro_rules! out { ($($a:tt)*) => { line(format_args!($($a)*)) }; }

/// Boot clock in milliseconds, to show how much of the 15 s bark the run used.
fn boot_ms() -> u64 {
    sys::clock() / 1_000_000
}
fn sleep_ms(n: Handle, ms: u64) {
    let _ = sys::notify_wait(n, sys::after_ms(ms));
}
/// A PMI8998 (slave 3) register by its 16-bit address; the read call takes the flat `slave << 16 | address`.
fn rd(h: Handle, address: u64, n: u64) -> Option<u64> {
    sys::pmic(h, pmic::READ, 3 << 16 | address, n).ok()
}

fn vibra(boot: &Bootstrap, control: Handle, n: Handle) -> bool {
    let Some(hap) = boot.handle("resource/qcom-pmic-haptics-read") else {
        out!("vibra: no haptics read grant");
        return false;
    };
    let mut ok = true;
    // (sample byte, milliseconds): amplitude 10 of 31 for the first two, stock 20 of 31 for the last.
    for (sample, ms) in [(0x14u64, 50u64), (0x14, 100), (0x28, 100)] {
        let t = boot_ms();
        match controls::vibra_pulse(&mut qcom_pmic::Control(control), sample as u8, ms as u32, |ms| sleep_ms(n, ms as u64)) {
            Ok((started, r)) => {
                let (status, enable, play) = (r.status, r.enable, r.play);
                let clean = status & 0x0a == 0 && enable == 0 && play == 0;
                out!("pulse {ms} ms amp {sample:#04x} t={t}: status {status:02x} enable {enable:02x} play {play:02x} {}", if clean { "ok" } else { "NOT CLEAN" });
                out!("  after start: status {:02x} enable {:02x} play {:02x}", started.status, started.enable, started.play);
                ok &= clean;
            }
            Err(e) => {
                out!("ERR pulse {ms} ms amp {sample:#04x} {e:?}");
                ok = false;
            }
        }
        sleep_ms(n, 600);
    }
    let status = rd(hap, 0xc00a, 3);
    let enable = rd(hap, 0xc046, 1);
    out!("vibra: after status/period {:x?} enable {:?}", status, enable);
    ok && enable == Some(0) && status.map(|s| s & 0x0a) == Some(0)
}

fn run(handle: Handle) -> i32 {
    let started = boot_ms();
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            out!("indicator: bootstrap {e:?}");
            sys::log_written();
            return 0;
        }
    };
    let mode = boot.value("mode").unwrap_or("vibra");
    let Ok(n) = sys::notify_create() else {
        out!("indicator: no timer");
        sys::log_written();
        return 0;
    };
    let Some(control) = boot.handle("resource/qcom-vibra-control") else {
        out!("indicator: no resource/qcom-vibra-control");
        sys::log_written();
        return 0;
    };
    out!("indicator: {mode} start t={started}");
    let ok = vibra(&boot, control, n);
    let _ = Error::BadHandle;
    out!("indicator: DONE {} {mode} t={}", if ok { "PASS" } else { "FAIL" }, boot_ms());
    sys::log_written();
    0
}
