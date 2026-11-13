// SPDX-License-Identifier: GPL-2.0-only
//! Polled keys and alert slider (plan buttons-vibration-led.md stage 3). Reads only: PMIC reads of the power key
//! (PON 0x0810), PM8998 GPIO5/6 levels and four TLMM pin pages through read-only mappings; no PMIC or pin write.
//! Mode `unattended`: one bounded wait with no press. Mode `attended`: a person presses volume down, volume up
//! and power (each under 2 s), then moves the slider to top, middle and bottom. Each wait steps the kernel's
//! KeyWait guard, which is the only thing allowed to feed the watchdog, and ends at its own deadline.
//! Always exits 0 so the image reboots to Android.
#![no_std]
#![no_main]
use core::fmt::Write;
use dross_rt::{Handle, abi::{pmic, vm}, bootstrap::Bootstrap, sys};
use qcom_buttons::{Edge, Key, Keys, Position, Raw, decode_slider};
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
    sys::log(core::str::from_utf8(&text.bytes[..text.len]).unwrap_or("buttons: text"));
}
macro_rules! out { ($($a:tt)*) => { line(format_args!($($a)*)) }; }

const PINS: [u64; 4] = [24, 52, 124, 126];
const KEY_WAIT_MS: u32 = 6000;
const RELEASE_MS: u32 = 2000;
const SLIDER_WAIT_MS: u32 = 6000;
const POLL_MS: u64 = 10;
const STEP_EVERY_MS: u32 = 100;

struct Hw {
    pon: Handle,
    keys: Handle,
    pages: [u64; 4],
    failed: bool,
    start_ms: u64,
}
impl Hw {
    fn now_ms(&self) -> u32 {
        ((sys::clock() / 1_000_000).wrapping_sub(self.start_ms)) as u32
    }
    fn rd(&mut self, h: Handle, flat: u64) -> u8 {
        match sys::pmic(h, pmic::READ, flat, 1) {
            Ok(v) => v as u8,
            Err(e) => {
                if !self.failed {
                    out!("ERR read {flat:05x} {e:?}");
                }
                self.failed = true;
                0xff
            }
        }
    }
    fn raw(&mut self) -> (Raw, u8) {
        let (pon, keys) = (self.pon, self.keys);
        let status = self.rd(pon, 0x0810);
        let down = self.rd(keys, 0xc410);
        let up = self.rd(keys, 0xc510);
        (Raw { pon_status: status, gpio_vol_down: down, gpio_vol_up: up }, status)
    }
    /// Levels of TLMM 126, 52, 24 (true = high).
    fn slider(&self) -> (bool, bool, bool) {
        let level = |i: usize| unsafe { core::ptr::read_volatile((self.pages[i] + 4) as *const u32) } & 1 != 0;
        (level(3), level(1), level(0))
    }
    fn pause(&self) {
        // Bounded 10 ms pause: yield until the clock passes it.
        let end = sys::after_ms(POLL_MS);
        while sys::clock() < end {
            sys::yield_now();
        }
    }
    /// One guarded KeyWait step; false means the kernel refused it, so the wait must end.
    fn step(&mut self) -> bool {
        match sys::pmic(self.pon, pmic::KEY_WAIT_STEP, 0, 0) {
            Ok(_) => true,
            Err(e) => {
                out!("ERR keystep {e:?}");
                self.failed = true;
                false
            }
        }
    }
    fn pon_config(&mut self) -> [u8; 16] {
        let mut c = [0u8; 16];
        let pon = self.pon;
        for (i, off) in (0x40u64..0x4c).chain([0x5a, 0x5b, 0x70, 0x74]).enumerate() {
            c[i] = self.rd(pon, 0x0800 + off);
        }
        c
    }
}

struct Run {
    keys: Keys,
    /// Debounced presses and releases seen while waiting for something else.
    stray: u32,
    resin: [bool; 3],
    first_continue_ms: Option<u32>,
}

fn run(handle: Handle) -> i32 {
    let boot = match Bootstrap::read(handle) {
        Ok(b) => b,
        Err(e) => {
            out!("buttons: bootstrap {e:?}");
            sys::log_written();
            return 0;
        }
    };
    let attended = boot.value("mode") == Some("attended");
    let (Some(pon), Some(keys)) = (boot.handle("resource/qcom-pmic-pon-read"), boot.handle("resource/qcom-pmic-keys-read")) else {
        out!("buttons: no PMIC grants");
        sys::log_written();
        return 0;
    };
    let mut pages = [0u64; 4];
    for (i, pin) in PINS.into_iter().enumerate() {
        let mut name = [0u8; 40];
        let mut n = 0;
        for part in ["hardware/qcom-tlmm-gpio"] {
            name[n..n + part.len()].copy_from_slice(part.as_bytes());
            n += part.len();
        }
        let digits = [(pin / 100) as u8, (pin / 10 % 10) as u8, (pin % 10) as u8];
        for (k, d) in digits.into_iter().enumerate() {
            if k == 0 && pin < 100 || k == 1 && pin < 10 {
                continue;
            }
            name[n] = b'0' + d;
            n += 1;
        }
        match boot.handle(core::str::from_utf8(&name[..n]).unwrap_or("")).map(|h| sys::vm_map(h, 0, 4096, 0, vm::READ)) {
            Some(Ok(at)) => pages[i] = at,
            _ => {
                out!("buttons: gpio{pin} page unavailable");
                sys::log_written();
                return 0;
            }
        }
    }
    let mut hw = Hw { pon, keys, pages, failed: false, start_ms: sys::clock() / 1_000_000 };
    let before = hw.pon_config();
    let (first, _) = hw.raw();
    let mut run = Run { keys: Keys::new(first, 0), stray: 0, resin: [false; 3], first_continue_ms: None };
    let (s126, s52, s24) = hw.slider();
    out!("buttons: {} start slider 126={} 52={} 24={}: {}", if attended { "attended" } else { "unattended" },
        s126 as u8, s52 as u8, s24 as u8, decode_slider(s126, s52, s24).map(Position::name).unwrap_or("fault"));
    let mut slider_ok = 0u32;
    let mut waits_ok = 0u32;
    if attended {
        for key in [Key::VolumeDown, Key::VolumeUp, Key::Power] {
            out!("Press {}", prompt(key));
            if wait_key(&mut hw, &mut run, key, KEY_WAIT_MS) {
                waits_ok += 1;
            }
            out!("Release");
            wait_release(&mut hw, &mut run, RELEASE_MS);
        }
        for want in [Position::Silent, Position::Vibrate, Position::Ring] {
            out!("Move slider {}", want.name());
            if wait_slider(&mut hw, &mut run, want, SLIDER_WAIT_MS) {
                slider_ok += 1;
            }
        }
        out!("Release all buttons");
        wait_release(&mut hw, &mut run, RELEASE_MS);
    } else {
        // No person: the wait must reach its own deadline with no event.
        let t0 = hw.now_ms();
        let hit = wait_key(&mut hw, &mut run, Key::VolumeDown, 3000);
        out!("wait: {} after {} ms", if hit { "unexpected press" } else { "no press, ended at deadline" }, hw.now_ms() - t0);
        if !hit {
            waits_ok += 1;
        }
    }
    let after = hw.pon_config();
    let r = &run.keys;
    out!("keys: power {}/{} volup {}/{} voldown {}/{}", r.presses[0], r.releases[0], r.presses[1], r.releases[1], r.presses[2], r.releases[2]);
    if attended {
        out!("slider: {slider_ok}/3");
        match run.first_continue_ms {
            Some(ms) => out!("wait: continued in {ms} ms"),
            None => out!("wait: no press seen"),
        }
        out!("resin: power {} volup {} voldown {}", run.resin[0] as u8, run.resin[1] as u8, run.resin[2] as u8);
    }
    out!("pon config {}", if before == after { "unchanged" } else { "CHANGED" });
    if before != after {
        out!("pon before {before:02x?}");
        out!("pon after  {after:02x?}");
    }
    let pass = !hw.failed && before == after && if attended {
        slider_ok == 3 && waits_ok == 3 && run.keys.presses == [1, 1, 1] && run.keys.releases == [1, 1, 1] && run.stray == 0
    } else {
        waits_ok == 1 && run.keys.presses == [0, 0, 0]
    };
    out!("buttons: DONE {} stray {}", if pass { "PASS" } else { "FAIL" }, run.stray);
    sys::log_written();
    0
}

fn prompt(key: Key) -> &'static str {
    match key {
        Key::VolumeDown => "volume down",
        Key::VolumeUp => "volume up",
        Key::Power => "power",
    }
}

/// Poll every 10 ms until `want` is pressed (debounced) or `limit_ms` passes. A press of another key counts as stray.
fn wait_key(hw: &mut Hw, run: &mut Run, want: Key, limit_ms: u32) -> bool {
    let began = hw.now_ms();
    let mut since_step = STEP_EVERY_MS;
    let mut first_raw: Option<u32> = None;
    while hw.now_ms().wrapping_sub(began) < limit_ms {
        let now = hw.now_ms();
        if since_step >= STEP_EVERY_MS {
            since_step = 0;
            if !hw.step() {
                return false;
            }
        }
        let (raw, status) = hw.raw();
        if raw.pressed(want) && first_raw.is_none() {
            first_raw = Some(now);
        }
        for k in Key::ALL {
            if raw.pressed(k) && status & 2 != 0 {
                run.resin[k.index()] = true;
            }
        }
        let mut got = false;
        for ev in run.keys.poll(raw, now).into_iter().flatten() {
            if ev.key == want && ev.edge == Edge::Press {
                got = true;
            } else if ev.edge == Edge::Press {
                run.stray += 1;
                out!("stray press {}", ev.key.name());
            }
        }
        if got {
            if run.first_continue_ms.is_none() {
                run.first_continue_ms = Some(hw.now_ms().wrapping_sub(first_raw.unwrap_or(now)));
            }
            out!("{} pressed", want.name());
            return true;
        }
        hw.pause();
        since_step += POLL_MS as u32 + 1;
    }
    out!("timeout: {}", want.name());
    false
}

fn wait_release(hw: &mut Hw, run: &mut Run, limit_ms: u32) {
    let began = hw.now_ms();
    let mut since_step = STEP_EVERY_MS;
    while hw.now_ms().wrapping_sub(began) < limit_ms {
        let now = hw.now_ms();
        if since_step >= STEP_EVERY_MS {
            since_step = 0;
            if !hw.step() {
                return;
            }
        }
        let (raw, _) = hw.raw();
        for ev in run.keys.poll(raw, now).into_iter().flatten() {
            if ev.edge == Edge::Press {
                run.stray += 1;
                out!("stray press {}", ev.key.name());
            }
        }
        if !run.keys.any_pressed() {
            return;
        }
        hw.pause();
        since_step += POLL_MS as u32 + 1;
    }
    out!("timeout: release");
}

fn wait_slider(hw: &mut Hw, run: &mut Run, want: Position, limit_ms: u32) -> bool {
    let began = hw.now_ms();
    let mut since_step = STEP_EVERY_MS;
    while hw.now_ms().wrapping_sub(began) < limit_ms {
        let now = hw.now_ms();
        if since_step >= STEP_EVERY_MS {
            since_step = 0;
            if !hw.step() {
                return false;
            }
        }
        let (raw, _) = hw.raw();
        for ev in run.keys.poll(raw, now).into_iter().flatten() {
            if ev.edge == Edge::Press {
                run.stray += 1;
                out!("stray press {}", ev.key.name());
            }
        }
        let (a, b, c) = hw.slider();
        if decode_slider(a, b, c) == Ok(want) {
            out!("slider {}", want.name());
            return true;
        }
        hw.pause();
        since_step += POLL_MS as u32 + 1;
    }
    out!("timeout: slider {}", want.name());
    false
}
