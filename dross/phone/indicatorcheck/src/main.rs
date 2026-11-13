// SPDX-License-Identifier: GPL-2.0-only
//! Notification LED and vibration motor check (plan buttons-vibration-led.md stages 5 and 6).
//! Mode `led`: red, green and blue in turn at 25 % duty, a 1 Hz blink, then off with a read-back. Mode `vibra`:
//! three short pulses (50 ms, 100 ms, 100 ms), each started, timed and stopped inside the kernel call, with the
//! busy bit, module enable and play bit read afterwards. All writes are the kernel's named operations, each read
//! back there. No wait here may outlast the 15 s boot watchdog, so the sequences are a few seconds. Exits 0.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Error, Handle, abi::{pmic, pmic::control as ctl}, bootstrap::Bootstrap, sys};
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

fn led(boot: &Bootstrap, control: Handle, n: Handle) -> bool {
    let (Some(lpg), Some(tri)) = (boot.handle("resource/qcom-pmic-lpg-read"), boot.handle("resource/qcom-pmic-triled-read")) else {
        out!("led: no read grants");
        return false;
    };
    let mut ok = true;
    let mut set = |ch: u64, duty: u64, what: &str| match sys::pmic_control(control, ctl::LED_SET, ch, duty) {
        Ok(r) => out!("led {what} duty {duty}: ctl {:02x} triled {:02x}", r & 0xff, (r >> 8) & 0xff),
        Err(e) => {
            out!("ERR led {what} duty {duty} {e:?}");
            ok = false;
        }
    };
    // Duty 128 of 512 is the most the kernel accepts. Channels: 0 blue, 1 green, 2 red.
    for (ch, name) in [(2u64, "red"), (1, "green"), (0, "blue")] {
        out!("led {name} t={}", boot_ms());
        set(ch, 128, name);
        sleep_ms(n, 1500);
        set(ch, 0, name);
        sleep_ms(n, 300);
    }
    out!("led blink t={}", boot_ms());
    for _ in 0..2 {
        set(1, 128, "blink");
        sleep_ms(n, 500);
        set(1, 0, "blink");
        sleep_ms(n, 500);
    }
    let off = sys::pmic_control(control, ctl::LED_ALL_OFF, 0, 0);
    if off.is_err() {
        out!("ERR led off {off:?}");
        ok = false;
    }
    // Read back: TRILED enable clear and each channel's control register in its output-off state.
    let en = rd(tri, 0xd046, 1);
    let c3 = rd(lpg, 0xb346, 1);
    let c4 = rd(lpg, 0xb446, 1);
    let c5 = rd(lpg, 0xb546, 1);
    let readback = en.map(|v| v & 0xe0) == Some(0) && [c3, c4, c5].iter().all(|c| c.map(|v| v & 0xc0) == Some(0));
    let src = rd(tri, 0xd045, 1);
    out!("led: source select after {:?} (found 3 on the phone)", src);
    out!("led: off readback {} (triled {:?} ctl {:?} {:?} {:?})", if readback { "ok" } else { "FAILED" }, en, c3, c4, c5);
    ok && readback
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
        match sys::pmic_control(control, ctl::VIBRA_PULSE, sample, ms) {
            Ok(r) => {
                let (status, enable, play) = (r & 0xff, (r >> 8) & 0xff, (r >> 16) & 0xff);
                let clean = status & 0x0a == 0 && enable == 0 && play == 0;
                out!("pulse {ms} ms amp {sample:#04x} t={t}: status {status:02x} enable {enable:02x} play {play:02x} {}", if clean { "ok" } else { "NOT CLEAN" });
                out!("  after start: status {:02x} enable {:02x} play {:02x}", (r >> 24) & 0xff, (r >> 32) & 0xff, (r >> 40) & 0xff);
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
    let mode = boot.value("mode").unwrap_or("led");
    let Ok(n) = sys::notify_create() else {
        out!("indicator: no timer");
        sys::log_written();
        return 0;
    };
    let name = if mode == "vibra" { "resource/qcom-vibra-control" } else { "resource/qcom-led-control" };
    let Some(control) = boot.handle(name) else {
        out!("indicator: no {name}");
        sys::log_written();
        return 0;
    };
    out!("indicator: {mode} start t={started}");
    let ok = if mode == "vibra" { vibra(&boot, control, n) } else { led(&boot, control, n) };
    let _ = Error::BadHandle;
    out!("indicator: DONE {} {mode} t={}", if ok { "PASS" } else { "FAIL" }, boot_ms());
    sys::log_written();
    0
}
